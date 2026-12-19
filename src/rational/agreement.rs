// SPDX-License-Identifier: AGPL-3.0-or-later
//! Compare the public evaluator with the fixed-width operation under
//! permitting accounting. Ordering never relies on reduction, so the
//! proof includes every positive-denominator pair, even unreduced ones.
use super::Rational;
use crate::kani_integer_bridge::meter;
use crate::{
    native_rational_order, order_numbers, Integer, NativeRational, OrderedOperands,
    OrderingOperator, Outcome,
};
use core::mem::ManuallyDrop;

// The range facts follow from native_rational::verus_proofs::lemma_product_i64.
// Record each native multiplication. The public path must request exactly
// these arguments, in order. Independent answers even for coincident pairs
// overapproximate the deterministic product.
#[derive(Clone, Copy)]
struct Products {
    entries: [(i64, i64, i128); 3],
    recorded: usize,
    replayed: usize,
}
std::thread_local! {
    static PRODUCTS: Cell<Products> = const { Cell::new(Products {
        entries: [(0,0,0);3], recorded:0, replayed:0
    }) };
}

fn checked_product(x: i128, y: i128) -> Option<i128> {
    let a = i64::try_from(x).unwrap();
    let b = i64::try_from(y).unwrap();
    let mut calls = PRODUCTS.get();
    assert!(calls.replayed == 0);
    let z: i128 = kani::any();
    let max = if b > 0 {
        (1i128 << 126) - (1i128 << 63)
    } else {
        1i128 << 126
    };
    kani::assume(-max <= z && z <= max);
    kani::assume(a <= 0 || b <= 0 || z > 0);
    calls.entries[calls.recorded] = (a, b, z);
    calls.recorded += 1;
    PRODUCTS.set(calls);
    Some(z)
}

fn replay_product(a: i64, b: i64) -> i128 {
    let mut calls = PRODUCTS.get();
    assert!(calls.replayed < calls.recorded);
    let (x, y, z) = calls.entries[calls.replayed];
    assert!(x == a && y == b);
    calls.replayed += 1;
    PRODUCTS.set(calls);
    z
}

fn finish_products(n: usize) {
    let calls = PRODUCTS.get();
    assert!(calls.recorded == n && calls.replayed == n);
}

impl Rational {
    /// Proof input for callers that only forward or destructure a pair.
    /// Accepts unreduced values to overapproximate normalized results.
    /// Never use this to establish canonicality or membership.
    #[doc(hidden)]
    pub fn kani_positive_pair(n: i128, d: i128) -> Self {
        assert!(d > 0);
        Self {
            numerator: n.into(),
            denominator: d.into(),
        }
    }
}

fn operand() -> ManuallyDrop<Rational> {
    let n: i64 = kani::any();
    let d: i64 = kani::any();
    kani::assume(d > 0);
    ManuallyDrop::new(Rational {
        numerator: n.into(),
        denominator: d.into(),
    })
}

// Only the size of a permitted charge is elided. Neither cross-product
// nor its comparison is supplied by the accounting model.
fn skip_order_size<E>(
    _: &Rational,
    _: &Rational,
    _: &mut crate::value_funding::Funding<'_, E>,
) -> Result<Integer, crate::ValueFundingError<E>> {
    Ok(Integer::one())
}

#[kani::proof]
#[kani::stub(i128::checked_mul, checked_product)]
#[kani::stub(crate::native_integer::widened_i64_product, replay_product)]
#[kani::stub(
    crate::integer::Integer::compare_funded,
    crate::integer::Integer::inline_order
)]
#[kani::stub(crate::numeric::rational_ordering_bits_funded, skip_order_size)]
#[kani::stub(
    crate::integer::reserved::limb_block,
    crate::kani_integer_bridge::unexpected_limbs
)]
fn ordering() {
    let left = operand();
    let right = operand();
    let op = match kani::any::<u8>() {
        0 => OrderingOperator::Less,
        1 => OrderingOperator::LessOrEqual,
        2 => OrderingOperator::Greater,
        _ => OrderingOperator::GreaterOrEqual,
    };
    let native = ManuallyDrop::new(native_rational_order(
        op,
        &NativeRational::from_rational(&left).unwrap(),
        &NativeRational::from_rational(&right).unwrap(),
        &mut meter(),
    ));
    let public = ManuallyDrop::new(order_numbers(
        op,
        OrderedOperands::Rationals(&left, &right),
        &mut meter(),
        &crate::StorageBudget::new(crate::StorageClass::Workspace, 1 << 30),
    ));
    finish_products(2);
    let (Outcome::Completed(a), Ok(Outcome::Completed(b))) = (&*public, &*native) else {
        panic!("signed i64 parts with positive denominators must complete")
    };
    assert!(a == b);
    kani::cover!(*a);
    kani::cover!(!*a);
    kani::cover!(
        (left.numerator.native() == Some(i128::from(i64::MIN)))
            & (right.denominator.native() == Some(i128::from(i64::MAX)))
    );
}

use super::{RationalDomain, ZeroDenominator};
use crate::{evaluate_rational_arithmetic, IntegerInterval, RationalArithmetic, Refusal};
use core::cell::Cell;
extern crate std;

// The decision below is conditional on using the SAME reducer. The native
// fraction GCD implementation is not assumed equal to Rational::new_reserved.
#[derive(Clone, Copy)]
struct Reduction {
    raw: (i128, i128),
    reduced: (i128, i128),
}
std::thread_local! {
    static REDUCE: Cell<Option<Reduction>> = const { Cell::new(None) };
}

fn normalization<E>(
    n: &Integer,
    d: &Integer,
    _: &mut crate::value_funding::Funding<'_, E>,
) -> Result<Result<Rational, ZeroDenominator>, crate::ValueFundingError<E>> {
    let step = REDUCE.take().unwrap();
    assert!(n.native() == Some(step.raw.0));
    assert!(d.native() == Some(step.raw.1));
    Ok(Ok(Rational {
        numerator: step.reduced.0.into(),
        denominator: step.reduced.1.into(),
    }))
}

fn skip_arithmetic_size<E>(
    _: RationalArithmetic<'_>,
    _: &mut crate::value_funding::Funding<'_, E>,
) -> Result<Integer, crate::ValueFundingError<E>> {
    Ok(Integer::one())
}

#[kani::proof]
#[kani::stub(
    crate::integer::Integer::compare_funded,
    crate::integer::Integer::inline_order
)]
#[kani::stub(
    crate::integer::Integer::clone_large,
    crate::kani_integer_bridge::unexpected_large_copy
)]
#[kani::stub(crate::Rational::normalize_funded, normalization)]
fn finish() {
    let raw: (i128, i128) = kani::any();
    kani::assume(raw.1 != 0);
    // Overapproximate every possible normalized output. In particular these
    // parts may differ from the unreduced ones used to enter normalization.
    let (n, d): (i128, i128) = kani::any();
    kani::assume(d > 0);
    REDUCE.set(Some(Reduction {
        raw,
        reduced: (n, d),
    }));
    let [a, b, c, e]: [i128; 4] = kani::any();
    kani::assume(a <= b && c > 0 && c <= e);
    let target = ManuallyDrop::new(
        RationalDomain::new(
            IntegerInterval::new(a.into(), b.into()).unwrap(),
            IntegerInterval::new(c.into(), e.into()).unwrap(),
        )
        .unwrap(),
    );
    let bounded: bool = kani::any();
    let result = ManuallyDrop::new(
        crate::finish_rational_arithmetic_with_funding(
            raw.0,
            raw.1,
            bounded.then_some(&target),
            &mut meter(),
            &mut |_| Ok::<(), core::convert::Infallible>(()),
        )
        .unwrap(),
    );
    assert!(REDUCE.get().is_none());
    let inside = a <= n && n <= b && c <= d && d <= e;
    let agrees = match &*result {
        Outcome::Completed(v) => {
            (!bounded || inside)
                && v.numerator.native() == Some(n)
                && v.denominator.native() == Some(d)
        }
        Outcome::Stopped(crate::Stop::Semantic(crate::SemanticStop::Refused(
            Refusal::RationalOutOfDomain { target },
        ))) => {
            bounded
                && !inside
                && target.numerator.lower().native() == Some(a)
                && target.numerator.upper().native() == Some(b)
                && target.denominator.lower().native() == Some(c)
                && target.denominator.upper().native() == Some(e)
        }
        _ => false,
    };
    assert!(agrees);
    kani::cover!(!bounded);
    kani::cover!(bounded & inside);
    kani::cover!(bounded & !inside);
    kani::cover!((raw.1 < 0) & bounded & inside);
}

// Check the real public dispatch at its call to the shared finish. The
// finish proof above discharges domain membership for arbitrary bounds.
#[derive(Clone, Copy)]
struct ExpectedFinish {
    raw: (i128, i128),
    target: Option<*const RationalDomain>,
    meter: *const crate::Bounds,
    refuse: bool,
    answer: (i128, i128),
}
std::thread_local! {
    static FINISH: Cell<Option<ExpectedFinish>> = const { Cell::new(None) };
}

fn observe_finish<E>(
    n: &Integer,
    d: &Integer,
    domain: Option<&RationalDomain>,
    meter: &mut crate::Bounds,
    _: &mut crate::value_funding::Funding<'_, E>,
) -> Result<Rational, crate::scalar_funding::Failure<E>> {
    let call = FINISH.take().unwrap();
    assert!(n.native() == Some(call.raw.0) && d.native() == Some(call.raw.1));
    assert!(core::ptr::eq(meter, call.meter));
    assert!(domain.map(core::ptr::from_ref) == call.target);
    if call.refuse {
        return Err(crate::Stop::Semantic(crate::SemanticStop::Refused(
            Refusal::RationalOutOfDomain {
                target: alloc::boxed::Box::new(domain.unwrap().clone()),
            },
        ))
        .into());
    }
    Ok(Rational {
        numerator: call.answer.0.into(),
        denominator: call.answer.1.into(),
    })
}

fn arithmetic(op: RationalArithmetic<'_>, raw: (i128, i128)) {
    match op {
        RationalArithmetic::Divide(_, divisor) => {
            let c = divisor.numerator.native().unwrap();
            assert!((c < 0 && raw.1 < 0) || (c > 0 && raw.1 > 0));
        }
        _ => assert!(raw.1 > 0),
    }
    let (a, b, c, e): (i128, i128, i128, i128) = kani::any();
    kani::assume(a <= b && c > 0 && c <= e);
    let target = ManuallyDrop::new(
        RationalDomain::new(
            IntegerInterval::new(a.into(), b.into()).unwrap(),
            IntegerInterval::new(c.into(), e.into()).unwrap(),
        )
        .unwrap(),
    );
    let bounded: bool = kani::any();
    let domain = bounded.then_some(&*target);
    let refuse = bounded & kani::any::<bool>();
    let answer: (i128, i128) = kani::any();
    kani::assume(answer.1 > 0);
    let mut charges = ManuallyDrop::new(meter());
    FINISH.set(Some(ExpectedFinish {
        raw,
        target: domain.map(core::ptr::from_ref),
        meter: &*charges,
        refuse,
        answer,
    }));
    let actual = ManuallyDrop::new(evaluate_rational_arithmetic(
        op,
        domain,
        &mut charges,
        &crate::StorageBudget::new(crate::StorageClass::Workspace, 1 << 20),
    ));
    assert!(FINISH.get().is_none());
    let propagated = match &*actual {
        Outcome::Completed(v) => {
            !refuse
                && v.numerator.native() == Some(answer.0)
                && v.denominator.native() == Some(answer.1)
        }
        Outcome::Stopped(crate::Stop::Semantic(crate::SemanticStop::Refused(
            Refusal::RationalOutOfDomain { target: t },
        ))) => {
            refuse
                && t.numerator.lower().native() == Some(a)
                && t.numerator.upper().native() == Some(b)
                && t.denominator.lower().native() == Some(c)
                && t.denominator.upper().native() == Some(e)
        }
        _ => false,
    };
    assert!(propagated);
    kani::cover!(!bounded);
    kani::cover!(bounded & !refuse);
    kani::cover!(refuse);
}

macro_rules! arithmetic_bridge {
    ($name:ident, $kind:ident) => {
        arithmetic_bridge!($name, checked_product, {
            let left = operand();
            let right = operand();
            let op = RationalArithmetic::$kind(&left, &right);
            let raw = crate::native_rational::agreement_parts(op);
            arithmetic(op, raw);
            finish_products(if matches!(op, RationalArithmetic::Multiply(..)) {2} else {3});
        });
    };
    ($name:ident, $product:ident, $body:block) => {
        #[kani::proof]
        #[kani::stub(i128::checked_mul, $product)]
        #[kani::stub(crate::native_integer::widened_i64_product, replay_product)]
        #[kani::stub(
            crate::integer::Integer::compare_funded,
            crate::integer::Integer::inline_order
        )]
        #[kani::stub(crate::numeric::rational_arithmetic_bits_funded, skip_arithmetic_size)]
        #[kani::stub(
            crate::integer::reserved::limb_block,
            crate::kani_integer_bridge::unexpected_limbs
        )]
        #[kani::stub(
            crate::integer::Integer::clone_large,
            crate::kani_integer_bridge::unexpected_large_copy
        )]
        #[kani::stub(crate::numeric::finish_rational_funded, observe_finish)]
        fn $name() $body
    };
}

arithmetic_bridge!(add, Add);
arithmetic_bridge!(subtract, Subtract);
arithmetic_bridge!(multiply, Multiply);

fn machine_pair(r: &Rational) -> (i64, i64) {
    (
        r.numerator.native().unwrap().try_into().unwrap(),
        r.denominator.native().unwrap().try_into().unwrap(),
    )
}

// The second product in division may have a negative right factor.
// The other signs and magnitude bounds come from checked_product.
fn division_product(x: i128, y: i128) -> Option<i128> {
    let z = checked_product(x, y)?;
    kani::assume(x <= 0 || y >= 0 || z < 0);
    Some(z)
}

arithmetic_bridge!(negate, checked_product, {
    let left = operand();
    let pair = machine_pair(&left);
    let raw = crate::rational_negate_parts_i64(pair).unwrap();
    arithmetic(RationalArithmetic::Negate(&left), raw);
    finish_products(0);
    kani::cover!(pair.0 == i64::MIN);
});

arithmetic_bridge!(divide, division_product, {
    let left = operand();
    let right = operand();
    let pair = machine_pair(&right);
    kani::assume(pair.0 != 0);
    let answer =
        ManuallyDrop::new(crate::rational_divide_parts_i64(machine_pair(&left), pair).unwrap());
    let Outcome::Completed(raw) = &*answer else {
        panic!("nonzero quotient must form both parts")
    };
    arithmetic(RationalArithmetic::Divide(&left, &right), *raw);
    finish_products(2);
    kani::cover!(pair.0 == i64::MIN);
    kani::cover!(pair.0 > 0);
});

arithmetic_bridge!(divide_zero, division_product, {
    let left = operand();
    let right = operand();
    let pair = machine_pair(&right);
    kani::assume(pair.0 == 0);
    let machine =
        ManuallyDrop::new(crate::rational_divide_parts_i64(machine_pair(&left), pair).unwrap());
    let (a, b, c, d): (i128, i128, i128, i128) = kani::any();
    kani::assume(a <= b && c > 0 && c <= d);
    let target = ManuallyDrop::new(
        RationalDomain::new(
            IntegerInterval::new(a.into(), b.into()).unwrap(),
            IntegerInterval::new(c.into(), d.into()).unwrap(),
        )
        .unwrap(),
    );
    let bounded: bool = kani::any();
    let public = ManuallyDrop::new(evaluate_rational_arithmetic(
        RationalArithmetic::Divide(&left, &right),
        bounded.then_some(&target),
        &mut meter(),
        &crate::StorageBudget::new(crate::StorageClass::Workspace, 1 << 20),
    ));
    assert!(matches!(
        &*public,
        Outcome::Stopped(crate::Stop::Semantic(crate::SemanticStop::Undefined(
            crate::Undefined::DivisionByZero
        )))
    ));
    assert!(matches!(
        &*machine,
        Outcome::Stopped(crate::Stop::Semantic(crate::SemanticStop::Undefined(
            crate::Undefined::DivisionByZero
        )))
    ));
    finish_products(0);
    kani::cover!(bounded & (pair.1 == 1));
    kani::cover!(pair.1 > 1);
});
