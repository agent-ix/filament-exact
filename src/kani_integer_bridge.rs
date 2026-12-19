// SPDX-License-Identifier: AGPL-3.0-or-later
//! Public integer decisions under permitting accounting. Keep both the
//! mathematical result and the payload of any semantic refusal observable.
use crate::*;
use core::mem::ManuallyDrop;

impl Integer {
    fn inline_order<E>(
        &self,
        other: &Self,
        _: &mut crate::value_funding::Funding<'_, E>,
    ) -> Result<core::cmp::Ordering, crate::ValueFundingError<E>> {
        Ok(self.native().unwrap().cmp(&other.native().unwrap()))
    }
}

impl Charge {
    fn skip_size<E>(
        self,
        _: LimitKind,
        _: u64,
        _: &mut crate::value_funding::Funding<'_, E>,
    ) -> Result<Self, crate::ValueFundingError<E>> {
        Ok(self)
    }
}

fn skip_arithmetic(_: IntegerArithmetic<'_>) -> Charge {
    Charge::new(ChargePoint::IntegerArithmeticArithmetic)
}

impl Meter {
    fn permit_integer_charge<E>(
        &mut self,
        charge: Charge,
        _: &mut crate::value_funding::Funding<'_, E>,
    ) -> Result<(), crate::scalar_funding::Failure<E>> {
        let _charge = ManuallyDrop::new(charge);
        Ok(())
    }
}

pub(crate) fn meter() -> Meter {
    Meter::new(crate::ScalarLimits {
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
    })
}
fn unexpected_limbs(
    _: usize,
    _: &mut (impl crate::reservation::Reservation + ?Sized),
) -> Result<alloc::vec::Vec<u32>, crate::IntegerReserveError> {
    panic!("unexpected limb allocation")
}

fn unexpected_large_copy(
    _: num_bigint::Sign,
    _: &[u32],
    _: &mut impl FnMut(usize) -> Result<(), crate::integer::IntegerCopyError>,
) -> Result<Integer, crate::integer::IntegerCopyError> {
    panic!("unexpected large integer copy")
}

fn bounds() -> Option<NativeIntegerInterval> {
    let lo: i128 = kani::any();
    let hi: i128 = kani::any();
    kani::assume(lo <= hi);
    kani::any::<bool>().then_some(NativeIntegerInterval::new(lo, hi).unwrap())
}

fn check(
    public: Outcome<Integer>,
    native: Outcome<NativeInteger>,
    target: Option<NativeIntegerInterval>,
) {
    let public = ManuallyDrop::new(public);
    let native = ManuallyDrop::new(native);
    let agrees = match (&*public, &*native) {
        (Outcome::Completed(a), Outcome::Completed(b)) => a.native() == Some(b.value()),
        (
            Outcome::Refused(Refusal::IntegerOutOfDomain { target: a }),
            Outcome::Refused(Refusal::IntegerOutOfDomain { target: b }),
        ) => {
            target.is_some()
                && NativeIntegerInterval::try_from(a.as_ref()).ok() == target
                && NativeIntegerInterval::try_from(b.as_ref()).ok() == target
        }
        _ => false,
    };
    assert!(agrees, "public and native integer decisions agree");
    kani::cover!(target.is_none() && matches!(&*public, Outcome::Completed(_)));
    kani::cover!(target.is_some() && matches!(&*public, Outcome::Completed(_)));
    kani::cover!(matches!(&*public, Outcome::Refused(_)));
}

fn arithmetic(
    kind: IntegerArithmetic<'_>,
    op: NativeIntegerOperation,
    args: NativeIntegerOperands,
) {
    let target = bounds();
    let interval = ManuallyDrop::new(target.map(IntegerInterval::from_native_interval));
    let public = evaluate_integer_arithmetic(kind, interval.as_ref(), &mut meter());
    let plan = NativeIntegerPlan::new(op, target).unwrap();
    let admitted = plan.admit(args).unwrap().into_non_division().unwrap();
    check(
        public,
        evaluate_native_integer_non_division(admitted, &mut meter()),
        target,
    );
}

fn operand() -> (ManuallyDrop<Integer>, NativeInteger, NativeIntegerInterval) {
    let n = i128::from(kani::any::<i64>());
    (
        ManuallyDrop::new(Integer::from(n)),
        NativeInteger::new(n),
        NativeIntegerInterval::new(n, n).unwrap(),
    )
}

macro_rules! bridge {
    ($name:ident, $body:block $(, $path:path, $replacement:ident)?) => {
        #[kani::proof]
        #[kani::stub(crate::integer::Integer::compare_funded, crate::integer::Integer::inline_order)]

        #[kani::stub(crate::Charge::push_units_funded, crate::Charge::skip_size)]
        #[kani::stub(crate::numeric::integer_arithmetic_charge, skip_arithmetic)]
        #[kani::stub(crate::Meter::charge_funded, crate::Meter::permit_integer_charge)]
        #[kani::stub(crate::integer::reserved::limb_block, unexpected_limbs)]
        #[kani::stub(crate::integer::Integer::clone_large, unexpected_large_copy)]
        $(#[kani::stub($path, $replacement)])?
        fn $name() $body
    }
}

bridge!(add, {
    let (a, x, left) = operand();
    let (b, y, right) = operand();
    arithmetic(
        IntegerArithmetic::Add(&a, &b),
        NativeIntegerOperation::Add { left, right },
        NativeIntegerOperands::Binary { left: x, right: y },
    );
});
bridge!(subtract, {
    let (a, x, left) = operand();
    let (b, y, right) = operand();
    arithmetic(
        IntegerArithmetic::Subtract(&a, &b),
        NativeIntegerOperation::Subtract { left, right },
        NativeIntegerOperands::Binary { left: x, right: y },
    );
});
bridge!(negate, {
    let (a, x, operand) = operand();
    arithmetic(
        IntegerArithmetic::Negate(&a),
        NativeIntegerOperation::Negate { operand },
        NativeIntegerOperands::Unary { operand: x },
    );
});
bridge!(ordering, {
    let (a, x, _) = operand();
    let (b, y, _) = operand();
    let op = match kani::any::<u8>() {
        0 => OrderingOperator::Less,
        1 => OrderingOperator::LessOrEqual,
        2 => OrderingOperator::Greater,
        _ => OrderingOperator::GreaterOrEqual,
    };
    let public = ManuallyDrop::new(order_numbers(
        op,
        OrderedOperands::Integers(&a, &b),
        &mut meter(),
        &crate::StorageBudget::new(crate::StorageClass::Workspace, 1 << 30),
    ));
    let native = ManuallyDrop::new(evaluate_native_integer_ordering(op, x, y, &mut meter()));
    assert!(matches!((&*public,&*native),(Outcome::Completed(l), Outcome::Completed(r)) if l == r));
    kani::cover!(x.value() == y.value());
    kani::cover!(x.value() < y.value());
    kani::cover!(x.value() > y.value());
});

// Discharge the comparison contract independently over the whole inline
// domain, including both endpoints of every possible native target.
#[kani::proof]
fn inline_compare() {
    let a: i128 = kani::any();
    let b: i128 = kani::any();
    let left = ManuallyDrop::new(inline(a));
    let right = ManuallyDrop::new(inline(b));
    let order = crate::value_funding::permitting(|funding| left.compare_funded(&right, funding));
    assert!(order == a.cmp(&b));
    kani::cover!(a == i128::MIN && b == i128::MAX);
    kani::cover!(a == b);
    kani::cover!(a > b);
}

fn inline(n: i128) -> Integer {
    match i64::try_from(n) {
        Ok(small) if kani::any() => Integer::from(small),
        _ => Integer::from(n),
    }
}

// Each harness is single-threaded. The first call chooses a value, the second
// must repeat the same arguments and gets exactly the same value.
extern crate std;
use core::cell::Cell;

#[derive(Clone, Copy)]
struct Call {
    args: (i128, i128),
    result: (i128, i128),
    repeated: bool,
}

std::thread_local! {
    static FIRST: Cell<Option<Call>> = const { Cell::new(None) };
}

fn shared(args: (i128, i128)) -> (i128, i128) {
    let call = match FIRST.get() {
        None => Call {
            args,
            result: kani::any(),
            repeated: false,
        },
        Some(first) => {
            assert!(!first.repeated && first.args == args);
            Call {
                repeated: true,
                ..first
            }
        }
    };
    FIRST.set(Some(call));
    call.result
}

fn product(a: i64, b: i64) -> i128 {
    shared((i128::from(a), i128::from(b))).0
}

bridge!(
    multiply,
    {
        let (a, x, _) = operand();
        let (b, y, _) = operand();
        let target = bounds();
        let interval = ManuallyDrop::new(target.map(IntegerInterval::from_native_interval));
        let public = evaluate_integer_arithmetic(
            IntegerArithmetic::Multiply(&a, &b),
            interval.as_ref(),
            &mut meter(),
        );
        let native = evaluate_native_integer_multiply_i64(x, y, target, &mut meter());
        let call = FIRST.get().unwrap();
        assert!(call.repeated && call.args == (x.value(), y.value()));
        // Outside the row's image there is no native evaluation. Codegen must
        // leave the operation on Exact even if the public result fits i128.
        if i64::try_from(call.result.0).is_ok() {
            check(public, native.unwrap(), target);
        } else {
            let _public = ManuallyDrop::new(public);
            let native = ManuallyDrop::new(native);
            assert!(matches!(
                &*native,
                Err(NativeIntegerAdmissionError::CapacityExceeded {
                    operation: NativeIntegerOperationKind::Multiply
                })
            ));
            kani::cover!(true);
        }
    },
    crate::native_integer::widened_i64_product,
    product
);

// The three facts used below are postconditions of lemma_truncating in
// native_integer/verus_proofs.rs. The shared result is otherwise arbitrary.
fn pair(a: i128, b: i128) -> (Option<i128>, i128) {
    assert!(b != 0 && !(a == i128::MIN && b == -1));
    let (q, r) = shared((a, b));
    kani::assume(r == 0 || (q > i128::MIN && q < i128::MAX));
    kani::assume(r == 0 || (r < 0) == (a < 0));
    kani::assume(r.unsigned_abs() < b.unsigned_abs());
    (Some(q), r)
}

fn division(member: Option<DivisionMember>) {
    let profile = match kani::any::<u8>() {
        0 => DivisionProfile::Truncating,
        1 => DivisionProfile::Floor,
        _ => DivisionProfile::Euclidean,
    };
    let (a, x, _) = operand();
    let (b, y, _) = operand();
    let target = bounds();
    let domain = ManuallyDrop::new(match target {
        None => IntegerDomain::Mathematical,
        Some(interval) => IntegerDomain::Bounded(IntegerInterval::from_native_interval(interval)),
    });
    let public = ManuallyDrop::new(match member {
        Some(m) => divide(
            profile,
            m,
            &a,
            &b,
            &domain,
            &mut meter(),
            &crate::StorageBudget::new(crate::StorageClass::Workspace, 1 << 30),
        ),
        None => modulo(
            &a,
            &b,
            &domain,
            &mut meter(),
            &crate::StorageBudget::new(crate::StorageClass::Workspace, 1 << 30),
        ),
    });
    let native = ManuallyDrop::new(match member {
        Some(m) => evaluate_native_integer_division(profile, m, x, y, target, &mut meter()),
        None => evaluate_native_integer_modulo(x, y, target, &mut meter()),
    });
    if y.value() == 0 {
        assert!(FIRST.get().is_none());
        assert!(matches!(
            &*public,
            Outcome::Undefined(Undefined::DivisionByZero)
        ));
        assert!(matches!(
            &*native,
            Outcome::Undefined(Undefined::DivisionByZero)
        ));
        kani::cover!(x.value() == i128::from(i64::MIN));
        return;
    }
    let call = FIRST.get().unwrap();
    assert!(call.repeated && call.args == (x.value(), y.value()));
    let same_target = |a: &IntegerInterval, b: &IntegerInterval| {
        target.is_some()
            && NativeIntegerInterval::try_from(a).ok() == target
            && NativeIntegerInterval::try_from(b).ok() == target
    };
    let agrees = match (&*public, &*native) {
        (Outcome::Completed(l), Outcome::Completed(r)) => l.native() == Some(r.value()),
        (
            Outcome::Refused(Refusal::DivisionOutOfDomain {
                domain: l,
                member: m,
            }),
            Outcome::Refused(Refusal::DivisionOutOfDomain {
                domain: r,
                member: n,
            }),
        ) => Some(*m) == member && m == n && same_target(l, r),
        (
            Outcome::Refused(Refusal::ModuloOutOfDomain { domain: l }),
            Outcome::Refused(Refusal::ModuloOutOfDomain { domain: r }),
        ) => member.is_none() && same_target(l, r),
        _ => false,
    };
    assert!(agrees, "public and native division decisions agree");
    kani::cover!(target.is_none() && matches!(&*public, Outcome::Completed(_)));
    kani::cover!(target.is_some() && matches!(&*public, Outcome::Completed(_)));
    kani::cover!(matches!(&*public, Outcome::Refused(_)));
    kani::cover!(x.value() < 0 && y.value() > 0 && call.result.1 != 0);
    kani::cover!(y.value() < 0 && call.result.1 != 0);
}
impl Meter {
    fn permit_division_charge<E>(
        &mut self,
        _: crate::accounting::UnitsCharge,
        _: &mut crate::value_funding::Funding<'_, E>,
    ) -> Result<(), crate::scalar_funding::Failure<E>> {
        Ok(())
    }
}

fn unexpected_limb_comparison(
    _: &[u32],
    _: &[u32],
    _: &mut (impl crate::reservation::Reservation + ?Sized),
) -> Result<core::cmp::Ordering, crate::IntegerReserveError> {
    panic!("unexpected limb arithmetic")
}

macro_rules! division_bridge {
    ($name:ident, $body:block) => {
        #[kani::proof]
        #[kani::stub(crate::integer::Integer::compare_funded, crate::integer::Integer::inline_order)]
        #[kani::stub(crate::Meter::charge_units_funded, crate::Meter::permit_division_charge)]
        #[kani::stub(crate::integer::reserved::limb_block, unexpected_limbs)]
        #[kani::stub(crate::integer::reserved::compare_magnitudes_reserved, unexpected_limb_comparison)]
        #[kani::stub(crate::integer::Integer::clone_large, unexpected_large_copy)]
        #[kani::stub(crate::native_integer::__fsl_truncating_pair, pair)]
        fn $name() $body
    }
}
division_bridge!(quotient, { division(Some(DivisionMember::Quotient)) });
division_bridge!(remainder, { division(Some(DivisionMember::Remainder)) });
division_bridge!(modulus, { division(None) });

// FSL's Plan schedule consumes the funded public result. Exclude only the
// two accounting stages. Still require the real plan to visit one root pair.
fn permit_plan_form<E>(
    _: &Integer,
    _: &Integer,
    _: &mut Meter,
    _: &mut crate::value_funding::Funding<'_, E>,
) -> Result<(), crate::scalar_funding::Failure<E>> {
    Ok(())
}

fn permit_pair_charges<E>(
    _: &Integer,
    _: &mut Meter,
    _: &mut crate::value_funding::Funding<'_, E>,
) -> Result<(), crate::scalar_funding::Failure<E>> {
    Ok(())
}

fn scalar_equality(left: Value, right: Value, native: Outcome<bool>) -> bool {
    let left = ManuallyDrop::new(left);
    let right = ManuallyDrop::new(right);
    let native = ManuallyDrop::new(native);
    let planned = ManuallyDrop::new(planned_equality_with_plan_with_funding(
        &left,
        &right,
        &mut meter(),
        &mut |_| Ok::<(), core::convert::Infallible>(()),
    ));
    let (Ok(Outcome::Completed(result)), Outcome::Completed(equal)) = (&*planned, &*native) else {
        panic!("admitted scalar equality must complete")
    };
    assert!(result.plan().pair_events().native() == Some(1));
    assert!(result.equal() == *equal);
    *equal
}

#[kani::proof]
#[kani::stub(crate::equality::charge_plan_form_funded, permit_plan_form)]
#[kani::stub(crate::equality::charge_pairs_funded, permit_pair_charges)]
#[kani::stub(
    crate::integer::Integer::compare_funded,
    crate::integer::Integer::inline_order
)]
fn integer_equality() {
    let x = i128::from(kani::any::<i64>());
    let y = i128::from(kani::any::<i64>());
    let left = inline(x);
    let right = inline(y);
    // Witnessed and literal integers can also take FSL's direct Eq branch.
    let direct = left == right;
    let native = evaluate_native_integer_equality(
        NativeInteger::new(x),
        NativeInteger::new(y),
        &mut meter(),
    );
    let equal = scalar_equality(Value::Integer(left), Value::Integer(right), native);
    assert!(direct == equal && equal == (x == y));
    kani::cover!(equal);
    kani::cover!(!equal);
    kani::cover!(x == i128::from(i64::MIN) && y == i128::from(i64::MAX));
}

#[kani::proof]
#[kani::stub(crate::equality::charge_plan_form_funded, permit_plan_form)]
#[kani::stub(crate::equality::charge_pairs_funded, permit_pair_charges)]
fn boolean_equality() {
    let x = kani::any::<bool>();
    let y = kani::any::<bool>();
    let native = evaluate_native_boolean_equality(x, y, &mut meter());
    let equal = scalar_equality(Value::Boolean(x), Value::Boolean(y), native);
    assert!(equal == (x == y));
    kani::cover!(equal);
    kani::cover!(!equal);
}
