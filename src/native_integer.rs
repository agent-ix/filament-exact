// SPDX-License-Identifier: AGPL-3.0-or-later
//! Admitted native integer operations. Capacity is checked at ingress; the
//! successful retained values and plans contain only native integers.

use alloc::boxed::Box;
#[cfg(verus_keep_ghost)]
use vstd::prelude::{int, SpecMul, SpecNeg, SpecOrd};

use crate::bounds::{Bounds, LimitKind, SizeChecks};
use crate::division::{self, DivisionMember, DivisionProfile};
use crate::integer::{Integer, IntegerInterval};
use crate::numeric::OrderingOperator;
use crate::outcome::{CheckedInvariantCause, Outcome, Refusal, Stop, Undefined};
use ix_trace_rs::implements;

/// A cache-free native integer. A value alone grants no arithmetic capability.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct NativeInteger(i128);

impl NativeInteger {
    /// Retain every signed i128 payload exactly.
    pub const fn new(value: i128) -> Self {
        Self(value)
    }
    /// Observe the exact signed payload.
    pub const fn value(self) -> i128 {
        self.0
    }
    /// Explicitly cross into the general arbitrary-precision representation.
    pub fn to_integer(self) -> Integer {
        Integer::from(self.0)
    }
    fn bits(self) -> u64 {
        u64::from((128 - self.0.unsigned_abs().leading_zeros()).max(1))
    }
}

/// A nonempty inclusive interval with native endpoints.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct NativeIntegerInterval {
    lower: i128,
    upper: i128,
}

impl NativeIntegerInterval {
    /// Check endpoint order without allocating a general integer.
    pub fn new(lower: i128, upper: i128) -> Result<Self, NativeIntegerAdmissionError> {
        if lower > upper {
            return Err(NativeIntegerAdmissionError::ReversedInterval { lower, upper });
        }
        Ok(Self { lower, upper })
    }
    /// Inclusive lower endpoint.
    pub const fn lower(self) -> i128 {
        self.lower
    }
    /// Inclusive upper endpoint.
    pub const fn upper(self) -> i128 {
        self.upper
    }
    /// Whether the exact native payload belongs to this interval.
    pub fn contains(self, value: NativeInteger) -> bool {
        self.lower <= value.0 && value.0 <= self.upper
    }
    fn to_integer_interval(self) -> IntegerInterval {
        IntegerInterval::from_native_interval(self)
    }
}

impl TryFrom<&IntegerInterval> for NativeIntegerInterval {
    type Error = NativeIntegerAdmissionError;
    /// Explicit general-value ingress, outside native plan construction.
    fn try_from(interval: &IntegerInterval) -> Result<Self, Self::Error> {
        let lower = interval.lower().native().ok_or(
            NativeIntegerAdmissionError::EndpointNotRepresentable {
                endpoint: NativeIntegerEndpoint::Lower,
            },
        )?;
        let upper = interval.upper().native().ok_or(
            NativeIntegerAdmissionError::EndpointNotRepresentable {
                endpoint: NativeIntegerEndpoint::Upper,
            },
        )?;
        Self::new(lower, upper)
    }
}

/// The endpoint that failed explicit general interval ingress.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NativeIntegerEndpoint {
    /// Lower endpoint.
    Lower,
    /// Upper endpoint.
    Upper,
}

/// The closed set of supported native arithmetic operations.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NativeIntegerOperationKind {
    /// Addition.
    Add,
    /// Subtraction.
    Subtract,
    /// Multiplication.
    Multiply,
    /// Unary negation.
    Negate,
    /// `div` or `rem` under a division profile.
    Divide,
    /// The Euclidean `mod` remainder.
    Modulo,
}

/// Native admission failure; none of these is an evaluator domain refusal.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum NativeIntegerAdmissionError {
    /// The native interval is empty.
    #[error("reversed native interval [{lower}, {upper}]")]
    ReversedInterval {
        /// Requested lower endpoint.
        lower: i128,
        /// Requested upper endpoint.
        upper: i128,
    },
    /// Explicit general ingress encountered an endpoint outside i128.
    #[error("native interval endpoint {endpoint:?} is not representable")]
    EndpointNotRepresentable {
        /// The nonrepresentable endpoint.
        endpoint: NativeIntegerEndpoint,
    },
    /// The operand domain or complete image exceeds the operation's capacity.
    #[error("native capacity exceeded for {operation:?}")]
    CapacityExceeded {
        /// The rejected operation.
        operation: NativeIntegerOperationKind,
    },
    /// Operands had a different arity from the plan.
    #[error("native operand shape does not match {operation:?}")]
    OperandShapeMismatch {
        /// The plan's operation.
        operation: NativeIntegerOperationKind,
    },
    /// An actual operand was not a member of its certified interval.
    #[error("native operand {operand:?} is outside its interval")]
    OperandOutsideInterval {
        /// The failing operand position.
        operand: NativeIntegerOperandPosition,
        /// Exact failing payload.
        value: i128,
        /// Its required interval.
        interval: NativeIntegerInterval,
    },
}

/// The position of a rejected native operand.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NativeIntegerOperandPosition {
    /// Binary left operand or unary operand.
    Left,
    /// Binary right operand.
    Right,
}

/// Closed-arity input domains for one native arithmetic operation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NativeIntegerOperation {
    /// Add the two domains.
    Add {
        /// Left domain.
        left: NativeIntegerInterval,
        /// Right domain.
        right: NativeIntegerInterval,
    },
    /// Subtract the right domain from the left.
    Subtract {
        /// Left domain.
        left: NativeIntegerInterval,
        /// Right domain.
        right: NativeIntegerInterval,
    },
    /// Multiply signed32 operand domains, retaining the signed64 image in i128.
    Multiply {
        /// Left domain.
        left: NativeIntegerInterval,
        /// Right domain.
        right: NativeIntegerInterval,
    },
    /// Negate the domain, reversing its endpoints.
    Negate {
        /// Operand domain.
        operand: NativeIntegerInterval,
    },
    /// The quotient or remainder of the dividend by the divisor under `profile`.
    Divide {
        /// The law that picks the quotient and remainder pair.
        profile: DivisionProfile,
        /// Which of the pair the operation exposes.
        member: DivisionMember,
        /// Dividend domain.
        dividend: NativeIntegerInterval,
        /// Divisor domain; zero is an evaluation outcome, not an admission failure.
        divisor: NativeIntegerInterval,
    },
    /// The Euclidean remainder, whatever law `div` and `rem` use.
    Modulo {
        /// Dividend domain.
        dividend: NativeIntegerInterval,
        /// Divisor domain; zero is an evaluation outcome, not an admission failure.
        divisor: NativeIntegerInterval,
    },
}

/// The largest endpoint magnitude of `interval`, exact for `i128::MIN`.
fn magnitude(interval: NativeIntegerInterval) -> u128 {
    interval
        .lower
        .unsigned_abs()
        .max(interval.upper.unsigned_abs())
}

/// `max(B, 1) - 1` for the largest divisor magnitude `B`: the largest
/// remainder magnitude, at most `i128::MAX`.
fn remainder_reach(divisor: NativeIntegerInterval) -> i128 {
    clamp_positive(magnitude(divisor).max(1) - 1)
}

/// `m` as a native upper bound, clamped to `i128::MAX`.
fn clamp_positive(m: u128) -> i128 {
    i128::try_from(m).unwrap_or(i128::MAX)
}

/// `-m` as a native lower bound, clamped to `i128::MIN`.
fn clamp_negative(m: u128) -> i128 {
    i128::try_from(m).map_or(i128::MIN, |m| -m)
}

impl NativeIntegerOperation {
    fn kind(self) -> NativeIntegerOperationKind {
        match self {
            Self::Add { .. } => NativeIntegerOperationKind::Add,
            Self::Subtract { .. } => NativeIntegerOperationKind::Subtract,
            Self::Multiply { .. } => NativeIntegerOperationKind::Multiply,
            Self::Negate { .. } => NativeIntegerOperationKind::Negate,
            Self::Divide { .. } => NativeIntegerOperationKind::Divide,
            Self::Modulo { .. } => NativeIntegerOperationKind::Modulo,
        }
    }
    fn capacity(self) -> Option<NativeIntegerInterval> {
        let (lower, upper) = match self {
            Self::Add { left, right } => (
                left.lower.checked_add(right.lower)?,
                left.upper.checked_add(right.upper)?,
            ),
            Self::Subtract { left, right } => (
                left.lower.checked_sub(right.upper)?,
                left.upper.checked_sub(right.lower)?,
            ),
            Self::Multiply { left, right } => {
                let a = bounded_product(left.lower, right.lower)?;
                let b = bounded_product(left.lower, right.upper)?;
                let c = bounded_product(left.upper, right.lower)?;
                let d = bounded_product(left.upper, right.upper)?;
                (a.min(b).min(c).min(d), a.max(b).max(c).max(d))
            }
            Self::Negate { operand } => {
                (operand.upper.checked_neg()?, operand.lower.checked_neg()?)
            }
            Self::Divide {
                member: DivisionMember::Quotient,
                dividend,
                divisor,
                ..
            } => {
                // `i128::MIN / -1` is the one quotient outside the carrier.
                if dividend.lower == i128::MIN && divisor.lower <= -1 && divisor.upper >= -1 {
                    return None;
                }
                let m = magnitude(dividend);
                (clamp_negative(m), clamp_positive(m))
            }
            Self::Divide {
                member: DivisionMember::Remainder,
                divisor,
                ..
            } => {
                let reach = remainder_reach(divisor);
                (-reach, reach)
            }
            Self::Modulo { divisor, .. } => (0, remainder_reach(divisor)),
        };
        Some(NativeIntegerInterval { lower, upper })
    }
}

/// A validated operation and its separately retained semantic result domain.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct NativeIntegerPlan {
    operation: NativeIntegerOperation,
    capacity: NativeIntegerInterval,
    result_domain: Option<NativeIntegerInterval>,
}

impl NativeIntegerPlan {
    /// Derive the complete interval image; no caller certificate is trusted.
    pub fn new(
        operation: NativeIntegerOperation,
        result_domain: Option<NativeIntegerInterval>,
    ) -> Result<Self, NativeIntegerAdmissionError> {
        let capacity =
            operation
                .capacity()
                .ok_or(NativeIntegerAdmissionError::CapacityExceeded {
                    operation: operation.kind(),
                })?;
        Ok(Self {
            operation,
            capacity,
            result_domain,
        })
    }
    /// The derived capacity image, independent of the semantic result domain.
    pub const fn capacity(self) -> NativeIntegerInterval {
        self.capacity
    }
    /// Check the exact payloads against this plan before any evaluator admission.
    pub fn admit(
        self,
        operands: NativeIntegerOperands,
    ) -> Result<AdmittedNativeIntegerOperation, NativeIntegerAdmissionError> {
        let check = |value: NativeInteger, interval: NativeIntegerInterval, operand| {
            if interval.contains(value) {
                Ok(())
            } else {
                Err(NativeIntegerAdmissionError::OperandOutsideInterval {
                    operand,
                    value: value.0,
                    interval,
                })
            }
        };
        match (self.operation, operands) {
            (
                NativeIntegerOperation::Add { left, right }
                | NativeIntegerOperation::Subtract { left, right }
                | NativeIntegerOperation::Multiply { left, right }
                | NativeIntegerOperation::Divide {
                    dividend: left,
                    divisor: right,
                    ..
                }
                | NativeIntegerOperation::Modulo {
                    dividend: left,
                    divisor: right,
                },
                NativeIntegerOperands::Binary { left: a, right: b },
            ) => {
                check(a, left, NativeIntegerOperandPosition::Left)?;
                check(b, right, NativeIntegerOperandPosition::Right)?;
            }
            (
                NativeIntegerOperation::Negate { operand },
                NativeIntegerOperands::Unary { operand: value },
            ) => check(value, operand, NativeIntegerOperandPosition::Left)?,
            _ => {
                return Err(NativeIntegerAdmissionError::OperandShapeMismatch {
                    operation: self.operation.kind(),
                })
            }
        }
        Ok(AdmittedNativeIntegerOperation {
            plan: self,
            operands,
        })
    }
}

/// Closed-arity payloads supplied to a checked plan.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NativeIntegerOperands {
    /// Two native operands.
    Binary {
        /// Left value.
        left: NativeInteger,
        /// Right value.
        right: NativeInteger,
    },
    /// One native operand.
    Unary {
        /// Value to negate.
        operand: NativeInteger,
    },
}

/// An opaque operation retaining the exact checked plan and admitted payloads.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AdmittedNativeIntegerOperation {
    plan: NativeIntegerPlan,
    operands: NativeIntegerOperands,
}

impl AdmittedNativeIntegerOperation {
    /// Select the checked arithmetic route for addition, subtraction,
    /// multiplication or negation. Division and modulo have a separate
    /// admission is_modulo and do not produce this capability.
    #[implements("FR-384-AC-1")]
    pub const fn into_non_division(self) -> Option<AdmittedNativeIntegerNonDivision> {
        match self.plan.operation {
            NativeIntegerOperation::Add { .. }
            | NativeIntegerOperation::Subtract { .. }
            | NativeIntegerOperation::Multiply { .. }
            | NativeIntegerOperation::Negate { .. } => Some(AdmittedNativeIntegerNonDivision(self)),
            NativeIntegerOperation::Divide { .. } | NativeIntegerOperation::Modulo { .. } => None,
        }
    }

    // This exact production computation is also the subject of the full-capacity
    // refinement obligation; it never constructs a general Integer.
    fn calculate(self) -> Option<NativeInteger> {
        let value = match (self.plan.operation, self.operands) {
            (NativeIntegerOperation::Add { .. }, NativeIntegerOperands::Binary { left, right }) => {
                left.0.checked_add(right.0)
            }
            (
                NativeIntegerOperation::Subtract { .. },
                NativeIntegerOperands::Binary { left, right },
            ) => left.0.checked_sub(right.0),
            (
                NativeIntegerOperation::Multiply { .. },
                NativeIntegerOperands::Binary { left, right },
            ) => bounded_product(left.0, right.0),
            (NativeIntegerOperation::Negate { .. }, NativeIntegerOperands::Unary { operand }) => {
                operand.0.checked_neg()
            }
            _ => None,
        }?;
        Some(NativeInteger(value))
    }
}

/// An admitted native operation with the ordinary arithmetic admission is_modulo.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AdmittedNativeIntegerNonDivision(AdmittedNativeIntegerOperation);

/// Evaluate an admitted nondivision operation with checked operand and result dimensions.
#[implements("FR-384-AC-3")]
pub fn evaluate_native_integer_non_division(
    operation: AdmittedNativeIntegerNonDivision,
    bounds: &Bounds,
    storage: &crate::StorageBudget,
) -> Outcome<NativeInteger> {
    Outcome::from_stop(native_non_division(operation.0, bounds, storage))
}

/// Evaluate an admitted native integer operation using bounded failure precedence.
pub fn evaluate_native_integer_arithmetic(
    operation: AdmittedNativeIntegerOperation,
    bounds: &Bounds,
    storage: &crate::StorageBudget,
) -> Outcome<NativeInteger> {
    Outcome::from_stop(native_arithmetic(operation, bounds, storage))
}

fn native_arithmetic(
    operation: AdmittedNativeIntegerOperation,
    bounds: &Bounds,
    storage: &crate::StorageBudget,
) -> Result<NativeInteger, Stop> {
    if let Some(division) = plan_division(operation, bounds, storage) {
        return division;
    }
    native_non_division(operation, bounds, storage)
}

fn native_non_division(
    operation: AdmittedNativeIntegerOperation,
    bounds: &Bounds,
    storage: &crate::StorageBudget,
) -> Result<NativeInteger, Stop> {
    admit_arithmetic_prefix(operation.plan.operation.kind(), operation.operands, bounds)?;
    finish_arithmetic(
        operation.calculate(),
        operation.plan.capacity,
        operation.plan.result_domain,
        bounds,
        storage,
    )
}

/// The division and modulus operations of an admitted plan, evaluated by the
/// plan-free body with the plan's result domain; `None` for every other
/// operation. A completed member always lies in the derived capacity
/// (FR-409 Behavior 4 and 5); the breach arm is the checked invariant.
fn plan_division(
    operation: AdmittedNativeIntegerOperation,
    bounds: &Bounds,
    storage: &crate::StorageBudget,
) -> Option<Result<NativeInteger, Stop>> {
    let NativeIntegerOperands::Binary { left, right } = operation.operands else {
        return None;
    };
    let (is_modulo, profile, member) = match operation.plan.operation {
        NativeIntegerOperation::Divide {
            profile, member, ..
        } => (false, profile, member),
        NativeIntegerOperation::Modulo { .. } => {
            (true, DivisionProfile::Euclidean, DivisionMember::Remainder)
        }
        _ => return None,
    };
    Some(
        native_division(
            is_modulo,
            profile,
            member,
            left,
            right,
            operation.plan.result_domain,
            bounds,
            storage,
        )
        .and_then(|value| {
            if operation.plan.capacity.contains(value) {
                Ok(value)
            } else {
                Err(Stop::Semantic(crate::SemanticStop::Refused(
                    Refusal::CheckedInvariant {
                        cause: CheckedInvariantCause::NativeIntegerCapacityBreach,
                    },
                )))
            }
        }),
    )
}

/// Admit the operand magnitudes and occurrence before native arithmetic.
fn admit_arithmetic_prefix(
    kind: NativeIntegerOperationKind,
    operands: NativeIntegerOperands,
    bounds: &Bounds,
) -> Result<(), Stop> {
    let bits = match operands {
        NativeIntegerOperands::Binary { left, right } => left.bits().max(right.bits()),
        NativeIntegerOperands::Unary { operand } => operand.bits(),
    };
    bounds.admit(SizeChecks::two(
        (LimitKind::IntegerBits, bits),
        (LimitKind::ValueOccurrences, 1),
    ))?;
    if kind == NativeIntegerOperationKind::Multiply {
        if let NativeIntegerOperands::Binary { left, right } = operands {
            if left.0 != 0 && right.0 != 0 {
                bounds.check_needed(
                    LimitKind::IntegerBits,
                    crate::Needed::AtLeast(left.bits() + right.bits() - 1),
                )?;
            }
        }
    }
    Ok(())
}

fn admit_arithmetic_retain(bounds: &Bounds) -> Result<(), Stop> {
    bounds.poll()?;
    Ok(())
}

/// Check physical capacity, mathematical membership and result magnitude.
fn finish_arithmetic(
    calculated: Option<NativeInteger>,
    capacity: NativeIntegerInterval,
    result_domain: Option<NativeIntegerInterval>,
    bounds: &Bounds,
    storage: &crate::StorageBudget,
) -> Result<NativeInteger, Stop> {
    let result = calculated
        .filter(|value| capacity.contains(*value))
        .ok_or(Stop::Semantic(crate::SemanticStop::Refused(
            Refusal::CheckedInvariant {
                cause: CheckedInvariantCause::NativeIntegerCapacityBreach,
            },
        )))?;
    bounds.check(LimitKind::IntegerBits, result.bits())?;
    if let Some(domain) = result_domain.filter(|domain| !domain.contains(result)) {
        return Err(Stop::Semantic(crate::SemanticStop::Refused(
            Refusal::IntegerOutOfDomain {
                target: crate::StorageBox::admitted(domain.to_integer_interval(), bounds, storage)?,
            },
        )));
    }
    admit_arithmetic_retain(bounds)?;
    Ok(result)
}

const I64_RANGE: NativeIntegerInterval = NativeIntegerInterval {
    lower: i64::MIN as i128,
    upper: i64::MAX as i128,
};

/// Multiply two native operands whose exact product is a signed 64-bit value.
///
/// This is the i64-wide counterpart of the signed32 `Multiply` plan
/// (FR-384): both operands must be signed 64-bit and the exact product must
/// fit signed 64-bit, which holds for every pair within
/// `[-3037000499, 3037000499]` and fails for `3037000500` squared. A pair
/// outside that capacity is a typed admission failure returned before any
/// arithmetic, never a wrapped or saturated product. Failure precedence and
/// result admission match those of
/// [`evaluate_native_integer_arithmetic`] and
/// [`crate::evaluate_integer_arithmetic`] for `Multiply`.
pub fn evaluate_native_integer_multiply_i64(
    left: NativeInteger,
    right: NativeInteger,
    result_domain: Option<NativeIntegerInterval>,
    bounds: &Bounds,
    storage: &crate::StorageBudget,
) -> Result<Outcome<NativeInteger>, NativeIntegerAdmissionError> {
    evaluate_native_integer_multiply_i64_with(
        left,
        right,
        result_domain,
        bounds,
        storage,
        widened_i64_product,
    )
}

pub(crate) fn evaluate_native_integer_multiply_i64_with(
    left: NativeInteger,
    right: NativeInteger,
    result_domain: Option<NativeIntegerInterval>,
    bounds: &Bounds,
    storage: &crate::StorageBudget,
    multiply: impl FnOnce(i64, i64) -> i128,
) -> Result<Outcome<NativeInteger>, NativeIntegerAdmissionError> {
    let check = |value: NativeInteger, operand| {
        if I64_RANGE.contains(value) {
            Ok(())
        } else {
            Err(NativeIntegerAdmissionError::OperandOutsideInterval {
                operand,
                value: value.0,
                interval: I64_RANGE,
            })
        }
    };
    check(left, NativeIntegerOperandPosition::Left)?;
    check(right, NativeIntegerOperandPosition::Right)?;
    let product = wide_product(left, right, multiply).ok_or(
        NativeIntegerAdmissionError::CapacityExceeded {
            operation: NativeIntegerOperationKind::Multiply,
        },
    )?;
    Ok(Outcome::from_stop(
        admit_arithmetic_prefix(
            NativeIntegerOperationKind::Multiply,
            NativeIntegerOperands::Binary { left, right },
            bounds,
        )
        .and_then(|()| finish_arithmetic(Some(product), I64_RANGE, result_domain, bounds, storage)),
    ))
}

#[implements("FR-397-AC-8")]
fn wide_product(
    left: NativeInteger,
    right: NativeInteger,
    multiply: impl FnOnce(i64, i64) -> i128,
) -> Option<NativeInteger> {
    let left = i64::try_from(left.0).ok()?;
    let right = i64::try_from(right.0).ok()?;
    let product = multiply(left, right);
    retain_i64_product(product).map(NativeInteger)
}

#[implements("FR-397-AC-8")]
#[cfg_attr(verus_keep_ghost, vstd::prelude::verus_spec(retained =>
    ensures retained == if i64::MIN as i128 <= product && product <= i64::MAX as i128 {
        Some(product)
    } else {
        None
    }
))]
fn retain_i64_product(product: i128) -> Option<i128> {
    if (i64::MIN as i128 <= product) && (product <= i64::MAX as i128) {
        Some(product)
    } else {
        None
    }
}

// The emitted and executed functions share the same Rust body.
macro_rules! shared_wide_product {
    (fn $name:ident($left:ident, $right:ident) $body:block) => {
        #[implements("FR-397-AC-8")]
        #[cfg_attr(verus_keep_ghost, vstd::prelude::verus_spec(product =>
                    ensures
                        product as int == ($left as int) * ($right as int),
                        -85070591730234615865843651857942052864int
                            <= product as int
                            <= 85070591730234615865843651857942052864int,
                                ))]
        pub(crate) fn $name($left: i64, $right: i64) -> i128 {
            #[cfg(verus_keep_ghost)]
            vstd::prelude::proof! {
                verus_proofs::lemma_wide_i64_product($left, $right);
            }
            $body
        }

        /// The Rust definition of the same signed product for a standalone generated crate.
        pub const WIDENED_I64_PRODUCT_SOURCE: &str =
    stringify!(fn $name($left: i64, $right: i64) -> i128 $body);
    };
}

shared_wide_product! {
    fn widened_i64_product(left, right) {
        (left as i128) * (right as i128)
    }
}

// Emit precisely the same Rust item in a standalone clause and in Exact.
// Keep proof attributes and the surrounding module out of the emitted source.
macro_rules! shared_primitive {
    ($spec:meta, fn $name:ident($a:ident, $b:ident) $body:block) => {
        #[doc(hidden)]
        #[cfg_attr(verus_keep_ghost, $spec)]
        pub fn $name($a: i128, $b: i128) -> (Option<i128>, i128) {
            #[cfg(verus_keep_ghost)]
            vstd::prelude::proof! { verus_proofs::lemma_truncating($a, $b); }
            $body
        }

        #[doc(hidden)]
        pub const TRUNCATING_PAIR_SOURCE: &str = stringify!(
            fn $name($a: i128, $b: i128) -> (Option<i128>, i128) $body
        );
    };
}

shared_primitive!(
    vstd::prelude::verus_spec(r =>
        requires divisor != 0,
        ensures
            (r.0 is None <==> dividend == i128::MIN && divisor == -1),
            (r.0 matches Some(q) ==> q == vstd::arithmetic::div_mod::rust_div(dividend as int, divisor as int)),
            r.1 == vstd::arithmetic::div_mod::rust_rem(dividend as int, divisor as int),
            (r.0 matches Some(q) ==> (r.1 != 0 ==> i128::MIN < q < i128::MAX))
    ),
    fn __fsl_truncating_pair(dividend, divisor) {
        let quotient = dividend.checked_div(divisor);
        (quotient, dividend.wrapping_rem(divisor))
    }
);

/// Exact `(quotient, remainder)` of native `dividend / divisor` under `profile`,
/// `divisor` nonzero. Only the quotient can leave i128 (`i128::MIN / -1`), so
/// it is `None` there; the remainder always fits.
#[cfg_attr(verus_keep_ghost, vstd::prelude::verus_spec(r => requires divisor != 0, ensures verus_proofs::div_rem_post(profile, dividend, divisor, r)))]
fn native_div_rem(profile: DivisionProfile, dividend: i128, divisor: i128) -> (Option<i128>, i128) {
    #[cfg(verus_keep_ghost)]
    vstd::prelude::proof! { verus_proofs::lemma_truncating(dividend, divisor); }
    let (quotient, remainder) = __fsl_truncating_pair(dividend, divisor);
    if profile == DivisionProfile::Truncating || remainder == 0 {
        return (quotient, remainder);
    }
    // Floor: a nonzero remainder of the opposite sign to the divisor moves
    // one step; the addition of opposite signs cannot overflow.
    let (floor_q, floor_r) = if (remainder < 0) != (divisor < 0) {
        (
            match quotient {
                Some(q) => q.checked_sub(1),
                None => None,
            },
            remainder.wrapping_add(divisor),
        )
    } else {
        (quotient, remainder)
    };
    if profile == DivisionProfile::Floor || floor_r >= 0 {
        return (floor_q, floor_r);
    }
    // Euclidean: only a negative divisor leaves a negative floor remainder.
    (
        match floor_q {
            Some(q) => q.checked_add(1),
            None => None,
        },
        floor_r.wrapping_sub(divisor),
    )
}

fn native_division_bits(dividend: NativeInteger, divisor: NativeInteger) -> u64 {
    dividend.bits().max(divisor.bits())
}

/// Evaluate the selected native division member with operand, zero-divisor and result admission.
pub fn evaluate_native_integer_division(
    profile: DivisionProfile,
    member: DivisionMember,
    dividend: NativeInteger,
    divisor: NativeInteger,
    domain: Option<NativeIntegerInterval>,
    bounds: &Bounds,
    storage: &crate::StorageBudget,
) -> Outcome<NativeInteger> {
    Outcome::from_stop(native_division(
        false, profile, member, dividend, divisor, domain, bounds, storage,
    ))
}

/// Evaluate `mod` on native operands: always the Euclidean remainder,
/// with the same operand/result admission and failure precedence as [`crate::modulo`].
pub fn evaluate_native_integer_modulo(
    dividend: NativeInteger,
    divisor: NativeInteger,
    domain: Option<NativeIntegerInterval>,
    bounds: &Bounds,
    storage: &crate::StorageBudget,
) -> Outcome<NativeInteger> {
    Outcome::from_stop(native_division(
        true,
        DivisionProfile::Euclidean,
        DivisionMember::Remainder,
        dividend,
        divisor,
        domain,
        bounds,
        storage,
    ))
}

fn native_division(
    is_modulo: bool,
    profile: DivisionProfile,
    member: DivisionMember,
    dividend: NativeInteger,
    divisor: NativeInteger,
    domain: Option<NativeIntegerInterval>,
    bounds: &Bounds,
    storage: &crate::StorageBudget,
) -> Result<NativeInteger, Stop> {
    let bits = native_division_bits(dividend, divisor);
    division::admit_operands(bits, bounds)?;
    if divisor.0 == 0 {
        return Err(Stop::Semantic(crate::SemanticStop::Undefined(
            Undefined::DivisionByZero,
        )));
    }
    let (quotient, remainder) = native_div_rem(profile, dividend.0, divisor.0);
    let exposed = match member {
        DivisionMember::Quotient => quotient,
        DivisionMember::Remainder => Some(remainder),
    };
    let result = match (exposed, domain) {
        (Some(value), None) => NativeInteger(value),
        (Some(value), Some(domain)) if domain.contains(NativeInteger(value)) => {
            NativeInteger(value)
        }
        (None, None) => {
            return Err(Stop::Semantic(crate::SemanticStop::Refused(
                Refusal::CheckedInvariant {
                    cause: CheckedInvariantCause::NativeIntegerCapacityBreach,
                },
            )))
        }
        // A bounded domain excludes the member, including the quotient
        // outside i128, which no native interval contains.
        (_, Some(domain)) => {
            let domain =
                crate::StorageBox::admitted(domain.to_integer_interval(), bounds, storage)?;
            return Err(Stop::Semantic(crate::SemanticStop::Refused(
                match is_modulo {
                    false => Refusal::DivisionOutOfDomain { domain, member },
                    true => Refusal::ModuloOutOfDomain { domain },
                },
            )));
        }
    };
    bounds.check(LimitKind::IntegerBits, result.bits())?;
    Ok(result)
}

/// Decide native integer equality after checking both operands.
pub fn evaluate_native_integer_equality(
    left: NativeInteger,
    right: NativeInteger,
    bounds: &Bounds,
) -> Outcome<bool> {
    Outcome::from_stop((|| {
        bounds.poll()?;
        bounds.check(LimitKind::ValueOccurrences, 1)?;
        bounds.check(LimitKind::IntegerBits, left.bits())?;
        bounds.check(LimitKind::IntegerBits, right.bits())?;
        Ok(left == right)
    })())
}

/// Decide native Boolean equality after checking its one occurrence.
pub fn evaluate_native_boolean_equality(left: bool, right: bool, bounds: &Bounds) -> Outcome<bool> {
    Outcome::from_stop(
        bounds
            .admit(SizeChecks::one(LimitKind::ValueOccurrences, 1))
            .map(|()| left == right),
    )
}

fn admit_ordering_operands(
    left: NativeInteger,
    right: NativeInteger,
    bounds: &Bounds,
) -> Result<(), Stop> {
    let bits = left.bits().max(right.bits());
    bounds.admit(SizeChecks::two(
        (LimitKind::IntegerBits, bits),
        (LimitKind::ValueOccurrences, 1),
    ))?;
    bounds.poll()
}

/// Order native values under the ordinary integer ordering failure precedence.
pub fn evaluate_native_integer_ordering(
    operator: OrderingOperator,
    left: NativeInteger,
    right: NativeInteger,
    bounds: &Bounds,
) -> Outcome<bool> {
    Outcome::from_stop(
        admit_ordering_operands(left, right, bounds)
            .map(|()| operator.holds(left.0.cmp(&right.0)))
            .map_err(Stop::from),
    )
}

#[cfg(kani)]
mod division_proofs;
#[cfg(kani)]
mod kani_proofs;

#[cfg(any(test, kani))]
mod reference;
#[cfg(verus_keep_ghost)]
pub(crate) mod verus_proofs;
#[cfg(test)]
mod wide_multiply_tests;

fn bounded_product(left: i128, right: i128) -> Option<i128> {
    let left = i32::try_from(left).ok()?;
    let right = i32::try_from(right).ok()?;
    Some(i128::from(i64::from(left) * i64::from(right)))
}
