// SPDX-License-Identifier: AGPL-3.0-or-later
//! `filament.value.ieee754-2019-default/v1`: binary32/binary64 bit-pattern
//! values, the five IEEE rounding directions plus strict `exact`,
//! deterministic NaN propagation, operation-local exception flags, the
//! three distinct comparison intrinsics and explicit conversions.
//!
//! Every value is an exact bit pattern. Arithmetic decodes finite operands
//! into exact dyadic integers, forms the exact real intermediate with
//! arbitrary precision integers (a truncated integer square root plus a
//! sticky bit for `sqrt`) and rounds exactly once. No host floating-point
//! value or operation exists anywhere on this path.
//!
//! Package admission of an IEEE profile and backend capability negotiation both
//! decide something ahead of and independent of evaluation (which profile a
//! checked package retains; whether a backend can execute an item at all), so
//! neither is a kernel operation and neither is here. [`evaluate_ieee`],
//! [`compare_ieee`], [`convert_ieee_width`], [`ieee_to_exact`] and
//! [`exact_to_ieee`] take no profile parameter.

use arrayvec::ArrayVec;
use core::cmp::Ordering;
use ix_trace_rs::implements;

use crate::accounting::{Charge, ChargePoint, LimitKind, Meter, UnitsCharge};
use crate::accounting_v2::{
    AdmissionResult, Cursor, EventDescriptor, GrantRequest, PreflightOutcome, PreflightStop,
    SizeIncrement,
};
use crate::comparison::{IllTyped, IllTypedCause};
use crate::decimal::{Decimal, RoundingMode};
use crate::integer::{Integer, NonZeroInteger};
use crate::outcome::{Outcome, Refusal, Stop, Undefined};
use crate::rational::{Rational, RationalDomain};
use crate::value_funding::Funding;

#[cfg(verus_keep_ghost)]
#[allow(unused_imports)]
use vstd::prelude::*;

/// The IEEE profile definition identity.
pub const IEEE_DEFINITION: &str = "filament.value.ieee754-2019-default/v1";

/// A caller-cursor IEEE operation stopped before producing its result.
#[doc(hidden)]
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum IeeeV2Error {
    /// Pre-route cancellation or semantic-size checks stopped execution.
    Preflight(PreflightStop),
    /// Result-retention admission or cancellation stopped execution.
    Admission(AdmissionResult),
    /// Caller cancellation was observed while the bounded exact kernel ran.
    CancellationObserved,
    /// The exact fixed-width kernel or physical allocator failed.
    Kernel(crate::ValueFundingError<()>),
}

/// A declared `Float32[mode]`/`Float64[mode]` type: the interchange width and
/// the rounding spelling that is part of the type (QSpec FR-322 pins
/// `rounding` for `float32`/`float64` by operand type). A bare
/// `Float32`/`Float64` is strict [`RoundingMode::Exact`].
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct FloatType {
    width: IeeeWidth,
    rounding: RoundingMode,
}

impl FloatType {
    /// `width` under `rounding`.
    pub fn new(width: IeeeWidth, rounding: RoundingMode) -> Self {
        Self { width, rounding }
    }

    /// The bare `Float32`/`Float64` spelling: strict `exact`.
    pub fn exact(width: IeeeWidth) -> Self {
        Self::new(width, RoundingMode::Exact)
    }

    /// The interchange width.
    pub fn width(self) -> IeeeWidth {
        self.width
    }

    /// The rounding mode operations on this type use.
    pub fn rounding(self) -> RoundingMode {
        self.rounding
    }
}

/// An IEEE 754-2019 binary interchange width.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum IeeeWidth {
    /// `binary32` (`float32`).
    Binary32,
    /// `binary64` (`float64`).
    Binary64,
}

impl IeeeWidth {
    /// Both widths.
    pub const ALL: [Self; 2] = [Self::Binary32, Self::Binary64];

    /// Total bit width.
    pub fn bits(self) -> u32 {
        match self {
            Self::Binary32 => 32,
            Self::Binary64 => 64,
        }
    }

    /// Normative spelling.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Binary32 => "binary32",
            Self::Binary64 => "binary64",
        }
    }

    fn format(self) -> Format {
        match self {
            Self::Binary32 => Format {
                exponent_bits: 8,
                fraction_bits: 23,
            },
            Self::Binary64 => Format {
                exponent_bits: 11,
                fraction_bits: 52,
            },
        }
    }
}

/// An IEEE value: an exact bit pattern of one width. Every pattern, including
/// every NaN sign and payload, is representable.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct IeeeValue {
    width: IeeeWidth,
    bits: u64,
}

impl IeeeValue {
    /// A binary32 value from its exact bits.
    pub fn binary32(bits: u32) -> Self {
        Self {
            width: IeeeWidth::Binary32,
            bits: u64::from(bits),
        }
    }

    /// A binary64 value from its exact bits.
    pub fn binary64(bits: u64) -> Self {
        Self {
            width: IeeeWidth::Binary64,
            bits,
        }
    }

    /// The width.
    pub fn width(self) -> IeeeWidth {
        self.width
    }

    /// The exact bits, zero-extended to `u64` for binary32.
    pub fn bits(self) -> u64 {
        self.bits
    }

    /// IEEE numeric equality without a meter charge, for an already formed
    /// structural equality pair. Different widths are never comparable.
    pub(crate) fn numeric_equal(self, other: Self) -> bool {
        if self.width != other.width {
            return false;
        }
        match (decode(self), decode(other)) {
            (Class::Nan { .. }, _) | (_, Class::Nan { .. }) => false,
            (Class::Zero { .. }, Class::Zero { .. }) => true,
            (Class::Infinite { .. } | Class::Zero { .. } | Class::Finite(_), _) => {
                self.bits == other.bits
            }
        }
    }

    /// Whether the value is any NaN.
    pub fn is_nan(self) -> bool {
        matches!(decode(self), Class::Nan { .. })
    }

    /// Whether the value is a signaling NaN.
    pub fn is_signaling_nan(self) -> bool {
        matches!(
            decode(self),
            Class::Nan {
                signaling: true,
                ..
            }
        )
    }

    /// The `totalOrder` key: `not(b)` when the sign bit is one, otherwise
    /// `b xor sign_mask`, within the value's width.
    pub fn total_order_key(self) -> u64 {
        let format = self.width.format();
        if self.bits & format.sign_mask() != 0 {
            !self.bits & format.all_mask()
        } else {
            self.bits ^ format.sign_mask()
        }
    }
}

/// One member of the closed IEEE exception flag vocabulary.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum IeeeFlag {
    /// `invalid`.
    Invalid,
    /// `divide_by_zero`.
    DivideByZero,
    /// `overflow`.
    Overflow,
    /// `underflow`.
    Underflow,
    /// `inexact`.
    Inexact,
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
impl IeeeFlag {
    /// Every flag in vocabulary order.
    pub const ALL: [Self; 5] = [
        Self::Invalid,
        Self::DivideByZero,
        Self::Overflow,
        Self::Underflow,
        Self::Inexact,
    ];

    /// Normative spelling.
    #[cfg_attr(verus_keep_ghost, verus_verify(external))]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Invalid => "invalid",
            Self::DivideByZero => "divide_by_zero",
            Self::Overflow => "overflow",
            Self::Underflow => "underflow",
            Self::Inexact => "inexact",
        }
    }

    #[cfg_attr(verus_keep_ghost, verus_spec(r => ensures r == flag_mask(self)))]
    fn mask(self) -> u8 {
        match self {
            Self::Invalid => 1,
            Self::DivideByZero => 2,
            Self::Overflow => 4,
            Self::Underflow => 8,
            Self::Inexact => 16,
        }
    }
}

/// A fresh, operation-local flag set. There is no sticky global state.
#[cfg_attr(verus_keep_ghost, verus_verify)]
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub struct IeeeFlags(u8);

#[cfg(verus_keep_ghost)]
verus! {

/// The bit of a flag, for specifications.
pub open spec fn flag_mask(flag: IeeeFlag) -> u8 {
    match flag {
        IeeeFlag::Invalid => 1,
        IeeeFlag::DivideByZero => 2,
        IeeeFlag::Overflow => 4,
        IeeeFlag::Underflow => 8,
        IeeeFlag::Inexact => 16,
    }
}

impl IeeeFlags {
    /// The empty set, for specifications.
    pub closed spec fn spec_empty() -> IeeeFlags {
        IeeeFlags(0)
    }

    /// The set with `flag` added, for specifications.
    pub closed spec fn spec_with(self, flag: IeeeFlag) -> IeeeFlags {
        IeeeFlags(self.0 | flag_mask(flag))
    }

    /// Whether `flag` is raised, for specifications.
    pub closed spec fn has(self, flag: IeeeFlag) -> bool {
        self.0 & flag_mask(flag) != 0
    }

    /// Whether no flag is raised, for specifications.
    pub closed spec fn none(self) -> bool {
        self.0 == 0
    }
}

/// The flag set behaves as a set of flags.
pub proof fn lemma_flags(flags: IeeeFlags, added: IeeeFlag, flag: IeeeFlag)
    ensures
        IeeeFlags::spec_empty().none(),
        !IeeeFlags::spec_empty().has(flag),
        flags.spec_with(added).has(flag) == (flag == added || flags.has(flag)),
        !flags.spec_with(added).none(),
        flags.none() ==> !flags.has(flag),
{
    let (x, a, f) = (flags.0, flag_mask(added), flag_mask(flag));
    assert(0u8 & f == 0) by (bit_vector);
    assert(((x | a) & f != 0) == ((a & f != 0) || (x & f != 0))) by (bit_vector);
    assert((a == 1 || a == 2 || a == 4 || a == 8 || a == 16) ==> (x | a) != 0) by (bit_vector);
    assert((a == 1 || a == 2 || a == 4 || a == 8 || a == 16) && (f == 1 || f == 2 || f == 4 || f == 8
        || f == 16) ==> ((a & f != 0) == (a == f))) by (bit_vector);
}

} // verus!

#[cfg_attr(verus_keep_ghost, verus_verify)]
impl IeeeFlags {
    /// The empty set.
    #[cfg_attr(verus_keep_ghost, verus_spec(ensures IeeeFlags::EMPTY == IeeeFlags::spec_empty()))]
    pub const EMPTY: Self = Self(0);

    /// Whether `flag` is raised.
    #[cfg_attr(verus_keep_ghost, verus_spec(r => ensures r == self.has(flag)))]
    pub fn contains(self, flag: IeeeFlag) -> bool {
        self.0 & flag.mask() != 0
    }

    /// Whether no flag is raised.
    #[cfg_attr(verus_keep_ghost, verus_spec(r => ensures r == self.none()))]
    pub fn is_empty(self) -> bool {
        self.0 == 0
    }

    /// The raised flags in vocabulary order.
    #[cfg_attr(verus_keep_ghost, verus_verify(external))]
    pub fn iter(self) -> impl Iterator<Item = IeeeFlag> {
        IeeeFlag::ALL
            .into_iter()
            .filter(move |flag| self.contains(*flag))
    }

    #[cfg_attr(verus_keep_ghost, verus_spec(r => ensures r == self.spec_with(flag)))]
    pub(crate) fn with(self, flag: IeeeFlag) -> Self {
        Self(self.0 | flag.mask())
    }
}

impl FromIterator<IeeeFlag> for IeeeFlags {
    fn from_iter<I: IntoIterator<Item = IeeeFlag>>(flags: I) -> Self {
        flags.into_iter().fold(Self::EMPTY, Self::with)
    }
}

/// An exact integer, rational or decimal scalar where IEEE values meet exact
/// values: an explicit conversion source, or an operand type checking refuses.
#[derive(Clone, Copy, Debug)]
pub enum ExactScalar<'a> {
    /// An exact integer.
    Integer(&'a Integer),
    /// An exact rational.
    Rational(&'a Rational),
    /// An exact decimal with its retained representation.
    Decimal(&'a Decimal),
}

impl<'a> From<&'a Integer> for ExactScalar<'a> {
    fn from(value: &'a Integer) -> Self {
        Self::Integer(value)
    }
}

impl<'a> From<&'a Rational> for ExactScalar<'a> {
    fn from(value: &'a Rational) -> Self {
        Self::Rational(value)
    }
}

impl<'a> From<&'a Decimal> for ExactScalar<'a> {
    fn from(value: &'a Decimal) -> Self {
        Self::Decimal(value)
    }
}

impl ExactScalar<'_> {
    /// `ieee.operands` size of the source: `bits(n)`, `maxparts`, or
    /// `max(bits(coefficient), bits(10^scale))` of the retained decimal.
    #[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
    fn operand_bits_funded<E>(
        self,
        funding: &mut Funding<'_, E>,
    ) -> Result<u64, crate::ValueFundingError<E>> {
        funding.work(1)?;
        Ok(match self {
            Self::Integer(value) => value.magnitude_bits(),
            Self::Rational(value) => value.max_part_bits(),
            Self::Decimal(value) => {
                let retained = value.representation();
                let scale = funding.integer_units(u64::from(retained.scale()))?;
                let power_bits = Integer::power_product_bits_funded(
                    &Integer::one(),
                    &Integer::from(10_i64),
                    &scale,
                    funding,
                )?
                .to_u64()
                .expect("bits(10^scale) of a u32 scale fits u64");
                retained.coefficient().magnitude_bits().max(power_bits)
            }
        })
    }

    #[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
    fn exact_value_funded<E>(
        self,
        funding: &mut Funding<'_, E>,
    ) -> Result<Rational, crate::ValueFundingError<E>> {
        match self {
            Self::Integer(value) => {
                let value = funding.copy_integer(value)?;
                Rational::from_integer_funded(value, funding)
            }
            Self::Rational(value) => funding.copy_rational(value),
            Self::Decimal(value) => value.representation().to_rational_funded(funding),
        }
    }
}

/// An operand as written at an IEEE operation or comparison. Only
/// [`IeeeOperand::Ieee`] operands of one width type-check.
#[derive(Clone, Copy, Debug)]
pub enum IeeeOperand<'a> {
    /// An IEEE value.
    Ieee(IeeeValue),
    /// An exact value; mixing it with IEEE operands is `ill_typed`.
    Exact(ExactScalar<'a>),
}

impl From<IeeeValue> for IeeeOperand<'_> {
    fn from(value: IeeeValue) -> Self {
        Self::Ieee(value)
    }
}

impl<'a> From<ExactScalar<'a>> for IeeeOperand<'a> {
    fn from(value: ExactScalar<'a>) -> Self {
        Self::Exact(value)
    }
}

/// An arithmetic operation. Operands default to [`IeeeValue`]; any operand
/// convertible to [`IeeeOperand`] is accepted and type-checked.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum IeeeOperation<O = IeeeValue> {
    /// Flip the operand's sign bit without rounding or changing its payload.
    Negate(O),
    /// `a + b`.
    Add(O, O),
    /// `a - b`.
    Subtract(O, O),
    /// `a * b`.
    Multiply(O, O),
    /// `a / b`.
    Divide(O, O),
    /// `filament::value::ieee::sqrt(a)`.
    SquareRoot(O),
    /// `filament::value::ieee::fma(a, b, c)`: `a * b + c` with one rounding.
    FusedMultiplyAdd(O, O, O),
}

impl<O> IeeeOperation<O> {
    /// The operation's kind.
    pub fn kind(&self) -> IeeeOperationKind {
        match self {
            Self::Negate(..) => IeeeOperationKind::Negate,
            Self::Add(..) => IeeeOperationKind::Add,
            Self::Subtract(..) => IeeeOperationKind::Subtract,
            Self::Multiply(..) => IeeeOperationKind::Multiply,
            Self::Divide(..) => IeeeOperationKind::Divide,
            Self::SquareRoot(..) => IeeeOperationKind::SquareRoot,
            Self::FusedMultiplyAdd(..) => IeeeOperationKind::FusedMultiplyAdd,
        }
    }

    fn try_map<P, E>(self, mut f: impl FnMut(O) -> Result<P, E>) -> Result<IeeeOperation<P>, E> {
        Ok(match self {
            Self::Negate(a) => IeeeOperation::Negate(f(a)?),
            Self::Add(a, b) => IeeeOperation::Add(f(a)?, f(b)?),
            Self::Subtract(a, b) => IeeeOperation::Subtract(f(a)?, f(b)?),
            Self::Multiply(a, b) => IeeeOperation::Multiply(f(a)?, f(b)?),
            Self::Divide(a, b) => IeeeOperation::Divide(f(a)?, f(b)?),
            Self::SquareRoot(a) => IeeeOperation::SquareRoot(f(a)?),
            Self::FusedMultiplyAdd(a, b, c) => IeeeOperation::FusedMultiplyAdd(f(a)?, f(b)?, f(c)?),
        })
    }
}

/// The IEEE value of a written operand; an exact operand is `ill_typed`.
pub(crate) fn ieee_operand<'a>(
    operand: impl Into<IeeeOperand<'a>>,
) -> Result<IeeeValue, IllTyped> {
    match operand.into() {
        IeeeOperand::Ieee(value) => Ok(value),
        IeeeOperand::Exact(_) => Err(IllTyped {
            cause: IllTypedCause::IeeeWithExactOperand,
        }),
    }
}

impl IeeeOperation {
    fn arity(self) -> u64 {
        match self {
            Self::Negate(..) => 1,
            Self::Add(..) | Self::Subtract(..) | Self::Multiply(..) | Self::Divide(..) => 2,
            Self::SquareRoot(..) => 1,
            Self::FusedMultiplyAdd(..) => 3,
        }
    }

    /// The first operand and the rest, for the width check.
    #[implements("FR-418-AC-2", "FR-418-AC-9")]
    fn operands(self) -> (IeeeValue, ArrayVec<IeeeValue, 2>) {
        let mut rest = ArrayVec::new();
        let first = match self {
            Self::Negate(a) | Self::SquareRoot(a) => a,
            Self::Add(a, b) | Self::Subtract(a, b) | Self::Multiply(a, b) | Self::Divide(a, b) => {
                rest.push(b);
                a
            }
            Self::FusedMultiplyAdd(a, b, c) => {
                rest.push(b);
                rest.push(c);
                a
            }
        };
        (first, rest)
    }
}

/// A comparison intrinsic. The three are distinct selected operations.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum IeeeComparison {
    /// `filament::value::ieee::numericEqual`.
    NumericEqual,
    /// `filament::value::ieee::totalOrder(a, b)`: `a` precedes or equals `b`.
    TotalOrder,
    /// `filament::value::ieee::bitIdentical`.
    BitIdentical,
}

impl IeeeComparison {
    /// Every comparison.
    pub const ALL: [Self; 3] = [Self::NumericEqual, Self::TotalOrder, Self::BitIdentical];

    /// The operation's kind.
    pub fn kind(self) -> IeeeOperationKind {
        match self {
            Self::NumericEqual => IeeeOperationKind::NumericEqual,
            Self::TotalOrder => IeeeOperationKind::TotalOrder,
            Self::BitIdentical => IeeeOperationKind::BitIdentical,
        }
    }
}

/// Every IEEE operation a package item may require of a backend.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum IeeeOperationKind {
    /// Bitwise sign negation.
    Negate,
    /// Addition.
    Add,
    /// Subtraction.
    Subtract,
    /// Multiplication.
    Multiply,
    /// Division.
    Divide,
    /// Square root.
    SquareRoot,
    /// Fused multiply-add.
    FusedMultiplyAdd,
    /// Numeric equality.
    NumericEqual,
    /// IEEE `totalOrder`.
    TotalOrder,
    /// Bit identity.
    BitIdentical,
    /// Explicit cross-width conversion.
    ConvertWidth,
    /// Explicit conversion to an exact rational.
    ToExact,
    /// Explicit conversion from an exact rational.
    FromExact,
}

impl IeeeOperationKind {
    /// Every kind.
    pub const ALL: [Self; 13] = [
        Self::Negate,
        Self::Add,
        Self::Subtract,
        Self::Multiply,
        Self::Divide,
        Self::SquareRoot,
        Self::FusedMultiplyAdd,
        Self::NumericEqual,
        Self::TotalOrder,
        Self::BitIdentical,
        Self::ConvertWidth,
        Self::ToExact,
        Self::FromExact,
    ];

    /// The reserved qualified intrinsic identity, for the five QSpec-FR-148 intrinsics.
    pub fn intrinsic_identity(self) -> Option<&'static str> {
        match self {
            Self::Negate => None,
            Self::SquareRoot => Some("filament::value::ieee::sqrt"),
            Self::FusedMultiplyAdd => Some("filament::value::ieee::fma"),
            Self::NumericEqual => Some("filament::value::ieee::numericEqual"),
            Self::TotalOrder => Some("filament::value::ieee::totalOrder"),
            Self::BitIdentical => Some("filament::value::ieee::bitIdentical"),
            Self::Add
            | Self::Subtract
            | Self::Multiply
            | Self::Divide
            | Self::ConvertWidth
            | Self::ToExact
            | Self::FromExact => None,
        }
    }

    /// Whether the operation applies a rounding direction.
    pub fn rounds(self) -> bool {
        match self {
            Self::Negate => false,
            Self::Add
            | Self::Subtract
            | Self::Multiply
            | Self::Divide
            | Self::SquareRoot
            | Self::FusedMultiplyAdd
            | Self::ConvertWidth
            | Self::FromExact => true,
            Self::NumericEqual | Self::TotalOrder | Self::BitIdentical | Self::ToExact => false,
        }
    }
}

/// Every reserved qualified intrinsic identity.
pub fn ieee_intrinsic_identities() -> impl Iterator<Item = &'static str> {
    IeeeOperationKind::ALL
        .into_iter()
        .filter_map(IeeeOperationKind::intrinsic_identity)
}

/// The run provenance of one IEEE result.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct IeeeProvenance {
    width: IeeeWidth,
    rounding: RoundingMode,
}

impl IeeeProvenance {
    /// The result width.
    pub fn width(self) -> IeeeWidth {
        self.width
    }

    /// The selected rounding direction or strict `exact` policy.
    pub fn rounding(self) -> RoundingMode {
        self.rounding
    }

    /// The selected IEEE definition identity.
    pub fn definition(self) -> &'static str {
        IEEE_DEFINITION
    }
}

/// A completed IEEE bit pattern with its fresh flag set.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct IeeeResult {
    value: IeeeValue,
    flags: IeeeFlags,
    provenance: IeeeProvenance,
}

impl IeeeResult {
    /// The result bits.
    pub fn value(&self) -> IeeeValue {
        self.value
    }

    /// The operation-local flags.
    pub fn flags(&self) -> IeeeFlags {
        self.flags
    }

    /// Width, rounding policy and definition.
    pub fn provenance(&self) -> IeeeProvenance {
        self.provenance
    }
}

/// Information an IEEE-to-exact conversion discards.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum IeeeExactLoss {
    /// The source was `-0`, whose sign has no rational representation.
    NegativeZeroSign,
}

/// The exact value of a finite IEEE operand.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct IeeeExact {
    value: Rational,
    loss: Option<IeeeExactLoss>,
}

impl IeeeExact {
    /// The exact rational.
    pub fn value(&self) -> &Rational {
        &self.value
    }

    /// The discarded information, reported as loss.
    pub fn loss(&self) -> Option<IeeeExactLoss> {
        self.loss
    }
}

/// Evaluate one IEEE operation under its original scalar charge schedule.
/// Ill-typed width/kind mismatch consumes no semantic Meter charge.
#[implements("FR-418-AC-2", "FR-418-AC-9")]
pub fn evaluate_ieee<'a, O: Into<IeeeOperand<'a>>>(
    operation: IeeeOperation<O>,
    rounding: RoundingMode,
    meter: &mut Meter,
) -> Result<Outcome<IeeeResult>, IllTyped> {
    crate::value_funding::permitting(|funding| {
        evaluate_ieee_funded(operation, rounding, meter, funding)
    })
}

/// Evaluate IEEE arithmetic with original scalar Meter and caller funding.
/// The inner result retains the existing ill-typed channel.
#[implements("FR-418-AC-2", "FR-418-AC-9")]
pub fn evaluate_ieee_with_funding<'a, E, O: Into<IeeeOperand<'a>>>(
    operation: IeeeOperation<O>,
    rounding: RoundingMode,
    meter: &mut Meter,
    before: &mut impl FnMut(crate::ValueFundingRequest) -> Result<(), E>,
) -> Result<Result<Outcome<IeeeResult>, IllTyped>, crate::ValueFundingError<E>> {
    evaluate_ieee_funded(operation, rounding, meter, &mut Funding::new(before))
}

/// Evaluate a fixed-width IEEE arithmetic operation through the caller's
/// coarse accounting cursor. The existing rounding profile and flags are
/// preserved; the enclosing span pays ordinary work.
#[doc(hidden)]
#[implements("FR-418-AC-2", "FR-418-AC-9")]
pub fn evaluate_ieee_v2<'a, O: Into<IeeeOperand<'a>>>(
    operation: IeeeOperation<O>,
    rounding: RoundingMode,
    cursor: &mut Cursor<'_>,
    next_pending: EventDescriptor,
) -> Result<Result<Outcome<IeeeResult>, IllTyped>, IeeeV2Error> {
    let operation = match operation.try_map(ieee_operand) {
        Ok(operation) => operation,
        Err(error) => return Ok(Err(error)),
    };
    let (first, rest) = operation.operands();
    let width = match same_width(first, &rest) {
        Ok(width) => width,
        Err(error) => return Ok(Err(error)),
    };
    let arity = operation.arity();
    let token = match cursor.preflight(GrantRequest {
        event: cursor.pending().clone(),
        next_pending,
        work: 0,
        results: 1,
        projection: 0,
        sizes: alloc::vec![
            SizeIncrement {
                kind: LimitKind::IntegerBits,
                amount: width_bits(width),
            },
            SizeIncrement {
                kind: LimitKind::ValueOccurrences,
                amount: arity,
            },
        ],
    }) {
        PreflightOutcome::Ready(token) => token,
        PreflightOutcome::Stopped(stopped) => return Err(IeeeV2Error::Preflight(stopped)),
    };

    let mut since_poll = 0_u64;
    let mut cancelled = false;
    let mut before = |request| match request {
        crate::ValueFundingRequest::Work { units } => {
            let mut remaining = units;
            while remaining > 0 {
                let take = remaining.min(256 - since_poll);
                since_poll += take;
                remaining -= take;
                if since_poll == 256 {
                    if cursor.observe_cancellation().is_some() {
                        cancelled = true;
                        return Err(());
                    }
                    since_poll = 0;
                }
            }
            Ok(())
        }
        _ => Ok(()),
    };
    let result = arithmetic_v2(operation, width, rounding, &mut Funding::new(&mut before));
    drop(before);
    if cancelled {
        return Err(IeeeV2Error::CancellationObserved);
    }
    let result = match crate::scalar_funding::split(result) {
        Ok(Ok(result)) => Outcome::Completed(result),
        Ok(Err(stop)) => Outcome::from_stop(Err(stop)),
        Err(error) => return Err(IeeeV2Error::Kernel(error)),
    };
    if !matches!(&result, Outcome::Completed(_)) {
        return Ok(Ok(result));
    }
    match cursor.commit(token) {
        AdmissionResult::Granted(_) => Ok(Ok(result)),
        stopped => Err(IeeeV2Error::Admission(stopped)),
    }
}

#[implements("FR-418-AC-2", "FR-418-AC-9")]
fn evaluate_ieee_funded<'a, E, O: Into<IeeeOperand<'a>>>(
    operation: IeeeOperation<O>,
    rounding: RoundingMode,
    meter: &mut Meter,
    funding: &mut Funding<'_, E>,
) -> Result<Result<Outcome<IeeeResult>, IllTyped>, crate::ValueFundingError<E>> {
    // The closed operation carries at most three fixed-size operands; mapping
    // and checking their kind/width performs no heap allocation.
    funding.work(1)?;
    let operation = match operation.try_map(ieee_operand) {
        Ok(value) => value,
        Err(error) => return Ok(Err(error)),
    };
    let (first, rest) = operation.operands();
    let width = match same_width(first, &rest) {
        Ok(value) => value,
        Err(error) => return Ok(Err(error)),
    };
    crate::scalar_funding::finish(arithmetic(operation, width, rounding, meter, funding)).map(Ok)
}

/// Compare two same-width IEEE values with the selected intrinsic.
#[implements("FR-418-AC-2", "FR-418-AC-9")]
pub fn compare_ieee<'a>(
    comparison: IeeeComparison,
    left: impl Into<IeeeOperand<'a>>,
    right: impl Into<IeeeOperand<'a>>,
    meter: &mut Meter,
) -> Result<Outcome<bool>, IllTyped> {
    crate::value_funding::permitting(|funding| {
        compare_ieee_funded(comparison, left, right, meter, funding)
    })
}

/// Compare same-width IEEE values through the caller's coarse accounting
/// cursor. Comparison is fixed-width and adds no work debit.
#[doc(hidden)]
#[implements("FR-418-AC-2", "FR-418-AC-9")]
pub fn compare_ieee_v2<'a>(
    comparison: IeeeComparison,
    left: impl Into<IeeeOperand<'a>>,
    right: impl Into<IeeeOperand<'a>>,
    cursor: &mut Cursor<'_>,
    next_pending: EventDescriptor,
) -> Result<Result<Outcome<bool>, IllTyped>, IeeeV2Error> {
    compare_ieee_v2_with_funding(comparison, left, right, cursor, next_pending, &mut |_| {
        Ok::<(), core::convert::Infallible>(())
    })
    .map_err(crate::V2Funded::into_accounting)
}

/// [`compare_ieee_v2`] with the caller's native funding.
///
/// `before` sees one `Work { units: 1 }` request on entry and one more
/// immediately before the fixed-width comparison, after the size gate.
/// Ill-typed operands (a non-IEEE operand or a width mismatch) are decided
/// without the cursor: they return the ill-typed outcome after the entry
/// request whatever the cursor's state, including a cursor that is already
/// cancelled, so the outcome of a cancelled ill-typed pair is unchanged.
/// For well-typed operands the cursor's cancellation is polled before the
/// entry request (cancellation observed on entry is
/// [`IeeeV2Error::Preflight`] with `PreflightStop::Cancelled` and no request
/// is made) and again before the second request (observed there it is
/// [`IeeeV2Error::CancellationObserved`] with no further request); neither
/// poll adds an event or a debit. A refusal returns
/// [`crate::V2Funded::Funding`] with the caller's error unchanged and commits
/// nothing; the cursor's own stops return [`crate::V2Funded::Accounting`].
#[doc(hidden)]
#[implements("FR-418-AC-2")]
pub fn compare_ieee_v2_with_funding<'a, E>(
    comparison: IeeeComparison,
    left: impl Into<IeeeOperand<'a>>,
    right: impl Into<IeeeOperand<'a>>,
    cursor: &mut Cursor<'_>,
    next_pending: EventDescriptor,
    before: &mut impl FnMut(crate::ValueFundingRequest) -> Result<(), E>,
) -> Result<Result<Outcome<bool>, IllTyped>, crate::V2Funded<E, IeeeV2Error>> {
    let work = crate::ValueFundingRequest::Work { units: 1 };
    let typed = match (ieee_operand(left), ieee_operand(right)) {
        (Ok(left), Ok(right)) => same_width(left, &[right]).map(|width| (left, right, width)),
        (Err(error), _) | (_, Err(error)) => Err(error),
    };
    let (left, right, width) = match typed {
        Ok(typed) => typed,
        Err(error) => {
            before(work).map_err(crate::V2Funded::Funding)?;
            return Ok(Err(error));
        }
    };
    if let Some(status) = crate::integer_seams::cancellation_status(cursor) {
        return Err(crate::V2Funded::Accounting(IeeeV2Error::Preflight(
            PreflightStop::Cancelled(status),
        )));
    }
    before(work).map_err(crate::V2Funded::Funding)?;
    let token = match cursor.preflight(GrantRequest {
        event: cursor.pending().clone(),
        next_pending,
        work: 0,
        results: 1,
        projection: 0,
        sizes: alloc::vec![
            SizeIncrement {
                kind: LimitKind::IntegerBits,
                amount: width_bits(width),
            },
            SizeIncrement {
                kind: LimitKind::ValueOccurrences,
                amount: 2,
            },
        ],
    }) {
        PreflightOutcome::Ready(token) => token,
        PreflightOutcome::Stopped(stopped) => {
            return Err(crate::V2Funded::Accounting(IeeeV2Error::Preflight(stopped)))
        }
    };
    if cursor.observe_cancellation().is_some() {
        return Err(crate::V2Funded::Accounting(IeeeV2Error::CancellationObserved));
    }
    before(work).map_err(crate::V2Funded::Funding)?;
    let value = match comparison {
        IeeeComparison::NumericEqual => match (decode(left), decode(right)) {
            (Class::Nan { .. }, _) | (_, Class::Nan { .. }) => false,
            (Class::Zero { .. }, Class::Zero { .. }) => true,
            (Class::Infinite { .. } | Class::Zero { .. } | Class::Finite(_), _) => {
                left.bits == right.bits
            }
        },
        IeeeComparison::TotalOrder => left.total_order_key() <= right.total_order_key(),
        IeeeComparison::BitIdentical => left.bits == right.bits,
    };
    match cursor.commit(token) {
        AdmissionResult::Granted(_) => Ok(Ok(Outcome::Completed(value))),
        stopped => Err(crate::V2Funded::Accounting(IeeeV2Error::Admission(stopped))),
    }
}

/// Compare IEEE values using original Meter and caller funding, preserving
/// the existing ill-typed result independently from caller refusal.
#[implements("FR-418-AC-2", "FR-418-AC-9")]
pub fn compare_ieee_with_funding<'a, E>(
    comparison: IeeeComparison,
    left: impl Into<IeeeOperand<'a>>,
    right: impl Into<IeeeOperand<'a>>,
    meter: &mut Meter,
    before: &mut impl FnMut(crate::ValueFundingRequest) -> Result<(), E>,
) -> Result<Result<Outcome<bool>, IllTyped>, crate::ValueFundingError<E>> {
    compare_ieee_funded(comparison, left, right, meter, &mut Funding::new(before))
}

#[implements("FR-418-AC-2", "FR-418-AC-9")]
fn compare_ieee_funded<'a, E>(
    comparison: IeeeComparison,
    left: impl Into<IeeeOperand<'a>>,
    right: impl Into<IeeeOperand<'a>>,
    meter: &mut Meter,
    funding: &mut Funding<'_, E>,
) -> Result<Result<Outcome<bool>, IllTyped>, crate::ValueFundingError<E>> {
    funding.work(1)?;
    let (left, right) = match (ieee_operand(left), ieee_operand(right)) {
        (Ok(a), Ok(b)) => (a, b),
        (Err(error), _) | (_, Err(error)) => return Ok(Err(error)),
    };
    let width = match same_width(left, &[right]) {
        Ok(width) => width,
        Err(error) => return Ok(Err(error)),
    };
    crate::scalar_funding::finish(compare(comparison, left, right, width, meter, funding)).map(Ok)
}

#[implements("FR-418-AC-2", "FR-418-AC-9")]
fn compare<E>(
    comparison: IeeeComparison,
    left: IeeeValue,
    right: IeeeValue,
    width: IeeeWidth,
    meter: &mut Meter,
    funding: &mut Funding<'_, E>,
) -> Result<bool, crate::scalar_funding::Failure<E>> {
    charge_operands(meter, width, 2, funding)?;
    funding.work(1)?;
    let result = match comparison {
        IeeeComparison::NumericEqual => match (decode(left), decode(right)) {
            (Class::Nan { .. }, _) | (_, Class::Nan { .. }) => false,
            (Class::Zero { .. }, Class::Zero { .. }) => true,
            (Class::Infinite { .. } | Class::Zero { .. } | Class::Finite(_), _) => {
                left.bits == right.bits
            }
        },
        IeeeComparison::TotalOrder => left.total_order_key() <= right.total_order_key(),
        IeeeComparison::BitIdentical => left.bits == right.bits,
    };
    charge_result(meter, funding)?;
    Ok(result)
}

/// Explicitly convert an IEEE value to a width under the original schedule.
#[implements("FR-418-AC-2", "FR-418-AC-9")]
pub fn convert_ieee_width(
    value: IeeeValue,
    target: IeeeWidth,
    rounding: RoundingMode,
    meter: &mut Meter,
) -> Outcome<IeeeResult> {
    crate::value_funding::permitting(|funding| {
        crate::scalar_funding::finish(convert_width(value, target, rounding, meter, funding))
    })
}

/// Convert IEEE width through the original Meter and caller funding.
#[implements("FR-418-AC-2", "FR-418-AC-9")]
pub fn convert_ieee_width_with_funding<E>(
    value: IeeeValue,
    target: IeeeWidth,
    rounding: RoundingMode,
    meter: &mut Meter,
    before: &mut impl FnMut(crate::ValueFundingRequest) -> Result<(), E>,
) -> Result<Outcome<IeeeResult>, crate::ValueFundingError<E>> {
    crate::scalar_funding::finish(convert_width(
        value,
        target,
        rounding,
        meter,
        &mut Funding::new(before),
    ))
}

/// Convert finite IEEE data to a rational domain, preserving signed-zero loss.
#[implements("FR-418-AC-2", "FR-418-AC-9")]
pub fn ieee_to_exact(
    value: IeeeValue,
    domain: &RationalDomain,
    meter: &mut Meter,
) -> Outcome<IeeeExact> {
    crate::value_funding::permitting(|funding| {
        crate::scalar_funding::finish(to_exact(value, domain, meter, funding))
    })
}

/// Convert IEEE data to an exact rational with original Meter and funding.
#[implements("FR-418-AC-2", "FR-418-AC-9")]
pub fn ieee_to_exact_with_funding<E>(
    value: IeeeValue,
    domain: &RationalDomain,
    meter: &mut Meter,
    before: &mut impl FnMut(crate::ValueFundingRequest) -> Result<(), E>,
) -> Result<Outcome<IeeeExact>, crate::ValueFundingError<E>> {
    crate::scalar_funding::finish(to_exact(value, domain, meter, &mut Funding::new(before)))
}

#[implements("FR-418-AC-2", "FR-418-AC-9")]
fn to_exact<E>(
    value: IeeeValue,
    domain: &RationalDomain,
    meter: &mut Meter,
    funding: &mut Funding<'_, E>,
) -> Result<IeeeExact, crate::scalar_funding::Failure<E>> {
    charge_operands(meter, value.width, 1, funding)?;
    funding.work(1)?;
    let exact = match decode(value) {
        Class::Nan { .. } | Class::Infinite { .. } => {
            return Err(Stop::Undefined(Undefined::IeeeNotFinite).into());
        }
        Class::Zero { negative } => {
            charge_exact_result(meter, 1, funding)?;
            IeeeExact {
                value: Rational::from_integer(Integer::zero()),
                loss: negative.then_some(IeeeExactLoss::NegativeZeroSign),
            }
        }
        Class::Finite(finite) => {
            charge_exact_result(meter, finite.max_part_bits(), funding)?;
            IeeeExact {
                value: finite.to_rational_funded(funding)?,
                loss: None,
            }
        }
    };
    if !domain.contains_funded(&exact.value, funding)? {
        let target = domain.copy_funded(funding)?;
        let target = funding.boxed(target)?;
        return Err(Stop::Refused(Refusal::IeeeRationalOutOfDomain { target }).into());
    }
    charge_result(meter, funding)?;
    Ok(exact)
}

/// Convert an exact scalar to IEEE bits and flags under the original schedule.
#[implements("FR-418-AC-2", "FR-418-AC-9")]
pub fn exact_to_ieee<'a>(
    source: impl Into<ExactScalar<'a>>,
    width: IeeeWidth,
    rounding: RoundingMode,
    meter: &mut Meter,
) -> Outcome<IeeeResult> {
    crate::value_funding::permitting(|funding| {
        crate::scalar_funding::finish(from_exact(source.into(), width, rounding, meter, funding))
    })
}

/// Convert borrowed exact data through original Meter and funding; no BigInt
/// convenience image or private arithmetic allocation is used.
#[implements("FR-418-AC-2", "FR-418-AC-9")]
pub fn exact_to_ieee_with_funding<'a, E>(
    source: impl Into<ExactScalar<'a>>,
    width: IeeeWidth,
    rounding: RoundingMode,
    meter: &mut Meter,
    before: &mut impl FnMut(crate::ValueFundingRequest) -> Result<(), E>,
) -> Result<Outcome<IeeeResult>, crate::ValueFundingError<E>> {
    crate::scalar_funding::finish(from_exact(
        source.into(),
        width,
        rounding,
        meter,
        &mut Funding::new(before),
    ))
}

#[implements("FR-418-AC-2", "FR-418-AC-9")]
fn from_exact<E>(
    source: ExactScalar<'_>,
    width: IeeeWidth,
    rounding: RoundingMode,
    meter: &mut Meter,
    funding: &mut Funding<'_, E>,
) -> Result<IeeeResult, crate::scalar_funding::Failure<E>> {
    let bits = source.operand_bits_funded(funding)?;
    charge_operand_bits(meter, bits, 1, funding)?;
    charge_width(meter, ChargePoint::IeeeExactIntermediate, width, funding)?;
    let value = source.exact_value_funded(funding)?;
    funding.work(1)?;
    let negative = value.numerator().is_negative();
    let magnitude = funding.absolute(value.numerator())?;
    let exact = if magnitude.is_zero() {
        Exact::Zero { negative: false }
    } else {
        Exact::Real {
            negative,
            approximation: approximate(
                &magnitude,
                value.denominator(),
                0,
                width.format(),
                funding,
            )?,
        }
    };
    finish_rounding(meter, exact, width, rounding, funding)
}

// ---- format -----------------------------------------------------------------

/// Round a validated nonnegative ratio once for native JSON construction.
/// The denominator is positive. This shares the exact scalar rounding owner
/// without performing a scalar operation or creating a Meter.
#[cfg(feature = "json-object")]
#[implements("FR-385-AC-8", "FR-385-AC-9", "FR-385-AC-10", "FR-418-AC-13")]
pub(crate) fn binary64_ratio_bits_funded<E>(
    numerator: &Integer,
    denominator: &Integer,
    negative: bool,
    funding: &mut Funding<'_, E>,
) -> Result<u64, crate::ValueFundingError<E>> {
    funding.work(1)?;
    let format = IeeeWidth::Binary64.format();
    let exact = if numerator.is_zero() {
        Exact::Zero { negative }
    } else {
        Exact::Real {
            negative,
            approximation: approximate(numerator, denominator, 0, format, funding)?,
        }
    };
    // The existing rounding leaf uses only bounded binary64 fields and flags.
    funding.work(1)?;
    Ok(round(format, exact, RoundingMode::NearestEven).0)
}

#[derive(Clone, Copy, Debug)]
struct Format {
    exponent_bits: u32,
    fraction_bits: u32,
}

impl Format {
    fn fraction(self) -> i64 {
        i64::from(self.fraction_bits)
    }

    fn bias(self) -> i64 {
        (1_i64 << (self.exponent_bits - 1)) - 1
    }

    fn emin(self) -> i64 {
        1 - self.bias()
    }

    fn emax(self) -> i64 {
        self.bias()
    }

    /// Exponent of the least subnormal quantum.
    fn quantum_min(self) -> i64 {
        self.emin() - self.fraction()
    }

    fn sign_mask(self) -> u64 {
        1_u64 << (self.exponent_bits + self.fraction_bits)
    }

    fn all_mask(self) -> u64 {
        (self.sign_mask() - 1) | self.sign_mask()
    }

    fn exponent_ones(self) -> u64 {
        (1_u64 << self.exponent_bits) - 1
    }

    fn exponent_mask(self) -> u64 {
        self.exponent_ones() << self.fraction_bits
    }

    fn fraction_mask(self) -> u64 {
        (1_u64 << self.fraction_bits) - 1
    }

    fn quiet_bit(self) -> u64 {
        1_u64 << (self.fraction_bits - 1)
    }

    fn sign(self, negative: bool) -> u64 {
        if negative { self.sign_mask() } else { 0 }
    }

    fn infinity(self, negative: bool) -> u64 {
        self.sign(negative) | self.exponent_mask()
    }

    fn max_finite(self, negative: bool) -> u64 {
        self.sign(negative)
            | (self.exponent_mask() - (1_u64 << self.fraction_bits))
            | self.fraction_mask()
    }

    fn zero(self, negative: bool) -> u64 {
        self.sign(negative)
    }

    fn canonical_nan(self) -> u64 {
        self.exponent_mask() | self.quiet_bit()
    }
}

/// A finite nonzero operand `(-1)^negative × significand × 2^exponent`.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Finite {
    pub(crate) negative: bool,
    pub(crate) significand: u64,
    pub(crate) exponent: i64,
}

impl Finite {
    /// `maxparts` of the reduced exact value, computed from the decoded fields
    /// without materializing it: `odd × 2^e` with `odd` odd has parts
    /// `(odd << e, 1)` for `e ≥ 0` and `(odd, 2^-e)` otherwise.
    fn max_part_bits(self) -> u64 {
        let zeros = self.significand.trailing_zeros();
        let odd = self.significand >> zeros;
        let odd_bits = u64::from(u64::BITS - odd.leading_zeros());
        let exponent = self.exponent + i64::from(zeros);
        if exponent >= 0 {
            odd_bits + exponent.unsigned_abs()
        } else {
            odd_bits.max(exponent.unsigned_abs() + 1)
        }
    }

    #[implements("FR-418-AC-2", "FR-418-AC-9")]
    fn to_rational_funded<E>(
        self,
        funding: &mut Funding<'_, E>,
    ) -> Result<Rational, crate::ValueFundingError<E>> {
        funding.work(1)?;
        let magnitude = i128::from(self.significand);
        let signed = Integer::from(if self.negative { -magnitude } else { magnitude });
        let shift = self.exponent.unsigned_abs();
        if self.exponent >= 0 {
            Ok(Rational::from_integer(funding.shift_left(&signed, shift)?))
        } else {
            let denominator = funding.shift_left(&Integer::one(), shift)?;
            Rational::normalize_funded(&signed, &denominator, funding)
                .map(|value| value.expect("a power of two is nonzero"))
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum Class {
    Nan { negative: bool, signaling: bool },
    Infinite { negative: bool },
    Zero { negative: bool },
    Finite(Finite),
}

pub(crate) fn decode(value: IeeeValue) -> Class {
    let format = value.width.format();
    let negative = value.bits & format.sign_mask() != 0;
    // The mask leaves at most eleven bits, so the low two bytes hold the whole
    // field and the projection to `u16` is exact.
    let [.., high, low] =
        ((value.bits >> format.fraction_bits) & format.exponent_ones()).to_be_bytes();
    let biased = u16::from_be_bytes([high, low]);
    let fraction = value.bits & format.fraction_mask();
    if u64::from(biased) == format.exponent_ones() {
        if fraction == 0 {
            Class::Infinite { negative }
        } else {
            Class::Nan {
                negative,
                signaling: fraction & format.quiet_bit() == 0,
            }
        }
    } else if biased == 0 {
        if fraction == 0 {
            Class::Zero { negative }
        } else {
            Class::Finite(Finite {
                negative,
                significand: fraction,
                exponent: format.quantum_min(),
            })
        }
    } else {
        Class::Finite(Finite {
            negative,
            significand: fraction | (1_u64 << format.fraction_bits),
            exponent: i64::from(biased) - format.bias() - format.fraction(),
        })
    }
}

fn same_width(first: IeeeValue, rest: &[IeeeValue]) -> Result<IeeeWidth, IllTyped> {
    if rest.iter().all(|operand| operand.width == first.width) {
        Ok(first.width)
    } else {
        Err(IllTyped {
            cause: IllTypedCause::DistinctIeeeWidths,
        })
    }
}

// ---- accounting -------------------------------------------------------------

pub(crate) fn width_bits(width: IeeeWidth) -> u64 {
    u64::from(width.bits())
}

#[implements("FR-418-AC-2", "FR-418-AC-9")]
fn charge_operands<E>(
    meter: &mut Meter,
    width: IeeeWidth,
    arity: u64,
    funding: &mut Funding<'_, E>,
) -> Result<(), crate::scalar_funding::Failure<E>> {
    charge_operand_bits(meter, width_bits(width), arity, funding)
}

#[implements("FR-418-AC-2", "FR-418-AC-9")]
fn charge_operand_bits<E>(
    meter: &mut Meter,
    integer_bits: u64,
    arity: u64,
    funding: &mut Funding<'_, E>,
) -> Result<(), crate::scalar_funding::Failure<E>> {
    Meter::charge_units_funded(
        meter,
        UnitsCharge::two(
            ChargePoint::IeeeOperands,
            (LimitKind::IntegerBits, integer_bits),
            (LimitKind::ValueOccurrences, arity),
        ),
        funding,
    )?;
    Ok(())
}

#[implements("FR-418-AC-2", "FR-418-AC-9")]
fn charge_width<E>(
    meter: &mut Meter,
    point: ChargePoint,
    width: IeeeWidth,
    funding: &mut Funding<'_, E>,
) -> Result<(), crate::scalar_funding::Failure<E>> {
    Meter::charge_funded(
        meter,
        Charge::new(point).size(LimitKind::IntegerBits, width_bits(width)),
        funding,
    )?;
    Ok(())
}

#[implements("FR-418-AC-2", "FR-418-AC-9")]
fn charge_exact_result<E>(
    meter: &mut Meter,
    max_part_bits: u64,
    funding: &mut Funding<'_, E>,
) -> Result<(), crate::scalar_funding::Failure<E>> {
    Meter::charge_funded(
        meter,
        Charge::new(ChargePoint::IeeeExactIntermediate).size(LimitKind::IntegerBits, max_part_bits),
        funding,
    )?;
    Ok(())
}

#[implements("FR-418-AC-2", "FR-418-AC-9")]
fn charge_result<E>(
    meter: &mut Meter,
    funding: &mut Funding<'_, E>,
) -> Result<(), crate::scalar_funding::Failure<E>> {
    Meter::charge_units_funded(
        meter,
        UnitsCharge::new(ChargePoint::IeeeResultRetain).results(1),
        funding,
    )?;
    Ok(())
}

// ---- evaluation ---------------------------------------------------------------

/// A value determined by classification alone: no exact real, no rounding.
struct Classified {
    bits: u64,
    flags: IeeeFlags,
}

impl Classified {
    fn exact(bits: u64) -> Self {
        Self {
            bits,
            flags: IeeeFlags::EMPTY,
        }
    }

    fn invalid(format: Format) -> Self {
        Self {
            bits: format.canonical_nan(),
            flags: IeeeFlags::EMPTY.with(IeeeFlag::Invalid),
        }
    }
}

/// An operand after classification: an infinity or a finite (possibly zero)
/// dyadic value.
#[derive(Clone, Copy, Debug)]
enum Operand {
    Infinite { negative: bool },
    Zero { negative: bool },
    Finite(Finite),
}

impl Operand {
    fn negative(self) -> bool {
        match self {
            Self::Infinite { negative } | Self::Zero { negative } => negative,
            Self::Finite(finite) => finite.negative,
        }
    }

    fn negated(self) -> Self {
        match self {
            Self::Infinite { negative } => Self::Infinite {
                negative: !negative,
            },
            Self::Zero { negative } => Self::Zero {
                negative: !negative,
            },
            Self::Finite(finite) => Self::Finite(Finite {
                negative: !finite.negative,
                ..finite
            }),
        }
    }
}

#[implements("FR-418-AC-2", "FR-418-AC-9")]
fn arithmetic<E>(
    operation: IeeeOperation,
    width: IeeeWidth,
    rounding: RoundingMode,
    meter: &mut Meter,
    funding: &mut Funding<'_, E>,
) -> Result<IeeeResult, crate::scalar_funding::Failure<E>> {
    let format = width.format();
    charge_operands(meter, width, operation.arity(), funding)?;
    funding.work(1)?;
    let provenance = IeeeProvenance { width, rounding };
    if let IeeeOperation::Negate(value) = operation {
        charge_result(meter, funding)?;
        return Ok(IeeeResult {
            value: IeeeValue {
                width,
                bits: value.bits ^ format.sign_mask(),
            },
            flags: IeeeFlags::EMPTY,
            provenance,
        });
    }
    let plan = match operation {
        IeeeOperation::Negate(_) => unreachable!("negation returned before arithmetic planning"),
        IeeeOperation::Add(a, b) => classify(format, [a, b]).map(|[a, b]| plan_add(format, a, b)),
        IeeeOperation::Subtract(a, b) => {
            classify(format, [a, b]).map(|[a, b]| plan_add(format, a, b.negated()))
        }
        IeeeOperation::Multiply(a, b) => {
            classify(format, [a, b]).map(|[a, b]| plan_multiply(format, a, b))
        }
        IeeeOperation::Divide(a, b) => {
            classify(format, [a, b]).map(|[a, b]| plan_divide(format, a, b))
        }
        IeeeOperation::SquareRoot(a) => {
            classify(format, [a]).map(|[a]| plan_square_root(format, a))
        }
        IeeeOperation::FusedMultiplyAdd(a, b, c) => {
            classify(format, [a, b, c]).map(|[a, b, c]| plan_fma(format, a, b, c))
        }
    }
    .unwrap_or_else(Plan::Classified);
    match plan {
        Plan::Classified(classified) => {
            retain_classified(meter, classified, width, provenance, funding)
        }
        Plan::Finite(finite) => {
            charge_width(meter, ChargePoint::IeeeExactIntermediate, width, funding)?;
            let exact = finite.exact(format, rounding, funding)?;
            finish_rounding(meter, exact, width, rounding, funding)
        }
    }
}

fn arithmetic_v2<E>(
    operation: IeeeOperation,
    width: IeeeWidth,
    rounding: RoundingMode,
    funding: &mut Funding<'_, E>,
) -> Result<IeeeResult, crate::scalar_funding::Failure<E>> {
    let format = width.format();
    funding.work(1)?;
    let provenance = IeeeProvenance { width, rounding };
    if let IeeeOperation::Negate(value) = operation {
        return Ok(IeeeResult {
            value: IeeeValue {
                width,
                bits: value.bits ^ format.sign_mask(),
            },
            flags: IeeeFlags::EMPTY,
            provenance,
        });
    }
    let plan = match operation {
        IeeeOperation::Negate(_) => unreachable!("negation returned before arithmetic planning"),
        IeeeOperation::Add(a, b) => classify(format, [a, b]).map(|[a, b]| plan_add(format, a, b)),
        IeeeOperation::Subtract(a, b) => {
            classify(format, [a, b]).map(|[a, b]| plan_add(format, a, b.negated()))
        }
        IeeeOperation::Multiply(a, b) => {
            classify(format, [a, b]).map(|[a, b]| plan_multiply(format, a, b))
        }
        IeeeOperation::Divide(a, b) => {
            classify(format, [a, b]).map(|[a, b]| plan_divide(format, a, b))
        }
        IeeeOperation::SquareRoot(a) => {
            classify(format, [a]).map(|[a]| plan_square_root(format, a))
        }
        IeeeOperation::FusedMultiplyAdd(a, b, c) => {
            classify(format, [a, b, c]).map(|[a, b, c]| plan_fma(format, a, b, c))
        }
    }
    .unwrap_or_else(Plan::Classified);
    match plan {
        Plan::Classified(classified) => Ok(IeeeResult {
            value: IeeeValue {
                width,
                bits: classified.bits,
            },
            flags: classified.flags,
            provenance,
        }),
        Plan::Finite(finite) => {
            let exact = finite.exact(format, rounding, funding)?;
            finish_rounding_v2(exact, width, rounding, funding)
        }
    }
}

fn finish_rounding_v2<E>(
    exact: Exact,
    width: IeeeWidth,
    rounding: RoundingMode,
    funding: &mut Funding<'_, E>,
) -> Result<IeeeResult, crate::scalar_funding::Failure<E>> {
    funding.work(1)?;
    let (bits, flags) = round(width.format(), exact, rounding);
    if rounding == RoundingMode::Exact && !flags.is_empty() {
        return Err(Stop::Refused(Refusal::IeeeNotExact {
            target: width,
            would_be: flags,
        })
        .into());
    }
    Ok(IeeeResult {
        value: IeeeValue { width, bits },
        flags,
        provenance: IeeeProvenance { width, rounding },
    })
}

/// Decode operands in order. Any NaN determines the result: the leftmost NaN,
/// quieted with its sign and payload kept, raising `invalid` when any operand
/// is signaling.
fn classify<const N: usize>(
    format: Format,
    values: [IeeeValue; N],
) -> Result<[Operand; N], Classified> {
    let mut operands = [Operand::Zero { negative: false }; N];
    let mut nan: Option<(u64, bool)> = None;
    for (slot, value) in operands.iter_mut().zip(values) {
        match decode(value) {
            Class::Nan { signaling, .. } => {
                let leftmost = nan.get_or_insert((value.bits, false));
                leftmost.1 |= signaling;
            }
            Class::Infinite { negative } => *slot = Operand::Infinite { negative },
            Class::Zero { negative } => *slot = Operand::Zero { negative },
            Class::Finite(finite) => *slot = Operand::Finite(finite),
        }
    }
    match nan {
        Some((bits, signaling)) => Err(Classified {
            bits: bits | format.quiet_bit(),
            flags: if signaling {
                IeeeFlags::EMPTY.with(IeeeFlag::Invalid)
            } else {
                IeeeFlags::EMPTY
            },
        }),
        None => Ok(operands),
    }
}

#[implements("FR-418-AC-2", "FR-418-AC-9")]
fn retain_classified<E>(
    meter: &mut Meter,
    classified: Classified,
    width: IeeeWidth,
    provenance: IeeeProvenance,
    funding: &mut Funding<'_, E>,
) -> Result<IeeeResult, crate::scalar_funding::Failure<E>> {
    charge_result(meter, funding)?;
    Ok(IeeeResult {
        value: IeeeValue {
            width,
            bits: classified.bits,
        },
        flags: classified.flags,
        provenance,
    })
}

/// Charge `ieee.round`, round once, apply strict `exact`, then retain.
#[implements("FR-418-AC-2", "FR-418-AC-9")]
fn finish_rounding<E>(
    meter: &mut Meter,
    exact: Exact,
    width: IeeeWidth,
    rounding: RoundingMode,
    funding: &mut Funding<'_, E>,
) -> Result<IeeeResult, crate::scalar_funding::Failure<E>> {
    charge_width(meter, ChargePoint::IeeeRound, width, funding)?;
    // Rounding uses only fixed-size bits/flags and bounded format fields.
    funding.work(1)?;
    let (bits, flags) = round(width.format(), exact, rounding);
    // `value-accounting.md`: strict `exact` refuses after `ieee.round` and
    // before `ieee.result-retain`.
    if rounding == RoundingMode::Exact && !flags.is_empty() {
        return Err(Stop::Refused(Refusal::IeeeNotExact {
            target: width,
            would_be: flags,
        })
        .into());
    }
    charge_result(meter, funding)?;
    Ok(IeeeResult {
        value: IeeeValue { width, bits },
        flags,
        provenance: IeeeProvenance { width, rounding },
    })
}

enum Plan {
    Classified(Classified),
    Finite(FiniteOperation),
}

// `value-accounting.md`: an operation whose operands are all finite, zeros of
// either sign included, and that is neither invalid nor divide-by-zero charges
// `ieee.exact-intermediate` and `ieee.round`.
enum FiniteOperation {
    Add(Operand, Operand),
    Multiply(Operand, Operand),
    Divide(Operand, Finite),
    SquareRoot(Operand),
    FusedMultiplyAdd(Operand, Operand, Operand),
}

fn plan_add(format: Format, a: Operand, b: Operand) -> Plan {
    match (a, b) {
        (Operand::Infinite { negative: x }, Operand::Infinite { negative: y }) => {
            Plan::Classified(if x == y {
                Classified::exact(format.infinity(x))
            } else {
                Classified::invalid(format)
            })
        }
        (Operand::Infinite { negative }, _) | (_, Operand::Infinite { negative }) => {
            Plan::Classified(Classified::exact(format.infinity(negative)))
        }
        _ => Plan::Finite(FiniteOperation::Add(a, b)),
    }
}

fn plan_multiply(format: Format, a: Operand, b: Operand) -> Plan {
    let negative = a.negative() != b.negative();
    match (a, b) {
        (Operand::Infinite { .. }, Operand::Zero { .. })
        | (Operand::Zero { .. }, Operand::Infinite { .. }) => {
            Plan::Classified(Classified::invalid(format))
        }
        (Operand::Infinite { .. }, _) | (_, Operand::Infinite { .. }) => {
            Plan::Classified(Classified::exact(format.infinity(negative)))
        }
        _ => Plan::Finite(FiniteOperation::Multiply(a, b)),
    }
}

fn plan_divide(format: Format, a: Operand, b: Operand) -> Plan {
    let negative = a.negative() != b.negative();
    match (a, b) {
        (Operand::Infinite { .. }, Operand::Infinite { .. })
        | (Operand::Zero { .. }, Operand::Zero { .. }) => {
            Plan::Classified(Classified::invalid(format))
        }
        (Operand::Infinite { .. }, _) => {
            Plan::Classified(Classified::exact(format.infinity(negative)))
        }
        (_, Operand::Infinite { .. }) => Plan::Classified(Classified::exact(format.zero(negative))),
        (Operand::Finite(_), Operand::Zero { .. }) => Plan::Classified(Classified {
            bits: format.infinity(negative),
            flags: IeeeFlags::EMPTY.with(IeeeFlag::DivideByZero),
        }),
        (_, Operand::Finite(divisor)) => Plan::Finite(FiniteOperation::Divide(a, divisor)),
    }
}

fn plan_square_root(format: Format, a: Operand) -> Plan {
    match a {
        Operand::Infinite { negative: false } => {
            Plan::Classified(Classified::exact(format.infinity(false)))
        }
        Operand::Infinite { negative: true } | Operand::Finite(Finite { negative: true, .. }) => {
            Plan::Classified(Classified::invalid(format))
        }
        Operand::Zero { .. } | Operand::Finite(_) => Plan::Finite(FiniteOperation::SquareRoot(a)),
    }
}

fn plan_fma(format: Format, a: Operand, b: Operand, c: Operand) -> Plan {
    let product_negative = a.negative() != b.negative();
    let product_infinite = match (a, b) {
        (Operand::Infinite { .. }, Operand::Zero { .. })
        | (Operand::Zero { .. }, Operand::Infinite { .. }) => {
            return Plan::Classified(Classified::invalid(format));
        }
        (Operand::Infinite { .. }, _) | (_, Operand::Infinite { .. }) => true,
        _ => false,
    };
    match (product_infinite, c) {
        (true, Operand::Infinite { negative }) if negative != product_negative => {
            Plan::Classified(Classified::invalid(format))
        }
        (true, _) => Plan::Classified(Classified::exact(format.infinity(product_negative))),
        (false, Operand::Infinite { negative }) => {
            Plan::Classified(Classified::exact(format.infinity(negative)))
        }
        (false, _) => Plan::Finite(FiniteOperation::FusedMultiplyAdd(a, b, c)),
    }
}

/// The exact real intermediate of a finite operation.
enum Exact {
    /// An exact zero with its IEEE sign.
    Zero { negative: bool },
    /// A nonzero real known through a rounding-sufficient approximation.
    Real {
        negative: bool,
        approximation: Approximation,
    },
}

/// A positive real `x` held two guard bits below its rounding quantum:
/// `x = (q + f) × 2^(quantum - 2)` with `f = 0` exactly when `sticky` is false
/// and `0 < f < 1` otherwise.
///
/// `quantum = max(log2 - p, quantum_min)` is the exponent of the least
/// significant retained bit; only its non-negative offset
/// `index = quantum - quantum_min` is kept, with `log2 = floor(log2(x))` for
/// tininess. Every
/// value is built by [`Approximation::on_grid`], which establishes
/// `q < 2^(p+3)`.
struct Approximation {
    q: u64,
    sticky: bool,
    index: u64,
    log2: i64,
}

/// How many guard bits beneath a rounding position are discarded.
#[derive(Clone, Copy)]
enum Guard {
    /// Round at `quantum - 1` (the unbounded-exponent position of a real just
    /// below `2^emin`).
    One,
    /// Round at `quantum`.
    Two,
}

impl Guard {
    fn shift(self) -> u32 {
        match self {
            Self::One => 1,
            Self::Two => 2,
        }
    }

    fn half(self) -> u64 {
        match self {
            Self::One => 1,
            Self::Two => 2,
        }
    }
}

impl Approximation {
    /// Place the real with `floor(log2(x)) = log2` on its rounding grid.
    ///
    /// `scaled(target)` must return `floor(x / 2^target)` and whether that
    /// quotient is exact.
    #[implements("FR-418-AC-2", "FR-418-AC-9")]
    fn on_grid<E>(
        format: Format,
        log2: i64,
        funding: &mut Funding<'_, E>,
        scaled: impl FnOnce(
            i64,
            &mut Funding<'_, E>,
        ) -> Result<(Integer, bool), crate::ValueFundingError<E>>,
    ) -> Result<Self, crate::ValueFundingError<E>> {
        funding.work(1)?;
        let above = log2 - format.fraction() - format.quantum_min();
        let (quantum, index) = if above > 0 {
            (log2 - format.fraction(), above.unsigned_abs())
        } else {
            (format.quantum_min(), 0)
        };
        let (q, exact) = scaled(quantum - 2, funding)?;
        // The grid gives q < 2^(p+3), with p<=52; native conversion is bounded.
        funding.work(1)?;
        let q = q.to_u64().expect("q < 2^(p+3) by the grid choice");
        Ok(Self {
            q,
            sticky: !exact,
            index,
            log2,
        })
    }
}

#[implements("FR-418-AC-2", "FR-418-AC-9")]
fn signed_dyadic(operand: Operand) -> (Integer, i64) {
    match operand {
        Operand::Finite(finite) => {
            let magnitude = i128::from(finite.significand);
            (
                Integer::from(if finite.negative {
                    -magnitude
                } else {
                    magnitude
                }),
                finite.exponent,
            )
        }
        Operand::Zero { .. } | Operand::Infinite { .. } => (Integer::zero(), 0),
    }
}

fn bit_length(value: u64) -> i64 {
    i64::from(u64::BITS - value.leading_zeros())
}

impl FiniteOperation {
    #[implements("FR-418-AC-2", "FR-418-AC-9")]
    fn exact<E>(
        self,
        format: Format,
        rounding: RoundingMode,
        funding: &mut Funding<'_, E>,
    ) -> Result<Exact, crate::ValueFundingError<E>> {
        funding.work(1)?;
        match self {
            Self::Add(a, b) => sum(format, rounding, dyadic_term(a), dyadic_term(b), funding),
            Self::Multiply(a, b) => {
                let negative = a.negative() != b.negative();
                let ((x, ex), (y, ey)) = (signed_dyadic(a), signed_dyadic(b));
                let value = funding.multiply(&x, &y)?;
                real_from(format, negative, value, ex + ey, funding)
            }
            Self::Divide(a, divisor) => {
                let negative = a.negative() != divisor.negative;
                match a {
                    Operand::Finite(dividend) => Ok(Exact::Real {
                        negative,
                        approximation: approximate(
                            &Integer::from(dividend.significand),
                            &Integer::from(divisor.significand),
                            dividend.exponent - divisor.exponent,
                            format,
                            funding,
                        )?,
                    }),
                    Operand::Zero { .. } | Operand::Infinite { .. } => Ok(Exact::Zero { negative }),
                }
            }
            Self::SquareRoot(a) => match a {
                Operand::Finite(finite) => Ok(Exact::Real {
                    negative: false,
                    approximation: square_root(format, finite, funding)?,
                }),
                Operand::Zero { negative } | Operand::Infinite { negative } => {
                    Ok(Exact::Zero { negative })
                }
            },
            Self::FusedMultiplyAdd(a, b, c) => {
                let ((x, ex), (y, ey)) = (signed_dyadic(a), signed_dyadic(b));
                let product = Term {
                    negative: a.negative() != b.negative(),
                    value: funding.multiply(&x, &y)?,
                    exponent: ex + ey,
                };
                sum(format, rounding, product, dyadic_term(c), funding)
            }
        }
    }
}

struct Term {
    negative: bool,
    value: Integer,
    exponent: i64,
}
fn dyadic_term(operand: Operand) -> Term {
    let (value, exponent) = signed_dyadic(operand);
    Term {
        negative: operand.negative(),
        value,
        exponent,
    }
}

#[implements("FR-418-AC-2", "FR-418-AC-9")]
fn sum<E>(
    format: Format,
    rounding: RoundingMode,
    left: Term,
    right: Term,
    funding: &mut Funding<'_, E>,
) -> Result<Exact, crate::ValueFundingError<E>> {
    funding.work(1)?;
    if left.value.is_zero() && right.value.is_zero() {
        let negative = if left.negative == right.negative {
            left.negative
        } else {
            rounding == RoundingMode::TowardNegative
        };
        return Ok(Exact::Zero { negative });
    }
    let exponent = left.exponent.min(right.exponent);
    let left = funding.shift_left(&left.value, (left.exponent - exponent).unsigned_abs())?;
    let right = funding.shift_left(&right.value, (right.exponent - exponent).unsigned_abs())?;
    let total = funding.add(&left, &right)?;
    funding.work(1)?;
    if total.is_zero() {
        return Ok(Exact::Zero {
            negative: rounding == RoundingMode::TowardNegative,
        });
    }
    let negative = total.is_negative();
    real_from(format, negative, total, exponent, funding)
}

#[implements("FR-418-AC-2", "FR-418-AC-9")]
fn real_from<E>(
    format: Format,
    negative: bool,
    value: Integer,
    exponent: i64,
    funding: &mut Funding<'_, E>,
) -> Result<Exact, crate::ValueFundingError<E>> {
    funding.work(1)?;
    if value.is_zero() {
        return Ok(Exact::Zero { negative });
    }
    let magnitude = funding.absolute(&value)?;
    Ok(Exact::Real {
        negative,
        approximation: approximate(&magnitude, &Integer::one(), exponent, format, funding)?,
    })
}

/// The same bounded-grid approximation uses shared fallible Integer operations;
/// no BigInt cache or private allocation is materialized for a borrowed input.
#[implements("FR-418-AC-2", "FR-418-AC-9")]
fn approximate<E>(
    numerator: &Integer,
    denominator: &Integer,
    exponent: i64,
    format: Format,
    funding: &mut Funding<'_, E>,
) -> Result<Approximation, crate::ValueFundingError<E>> {
    funding.work(1)?;
    let difference =
        i128::from(numerator.magnitude_bits()) - i128::from(denominator.magnitude_bits());
    let shift = u64::try_from(difference.unsigned_abs())
        .expect("difference of two u64 bit counts fits u64");
    let at_least = if difference >= 0 {
        let shifted = funding.shift_left(denominator, shift)?;
        numerator.compare_funded(&shifted, funding)?.is_ge()
    } else {
        let shifted = funding.shift_left(numerator, shift)?;
        shifted.compare_funded(denominator, funding)?.is_ge()
    };
    let log2 = if at_least { difference } else { difference - 1 } + i128::from(exponent);
    let (least, greatest) = (format.quantum_min() - 3, format.emax() + 2);
    match i64::try_from(log2) {
        Ok(log2) if log2 > least && log2 < greatest => {
            Approximation::on_grid(format, log2, funding, |target, funding| {
                let scale = exponent - target;
                let (n, d) = if scale >= 0 {
                    (
                        funding.shift_left(numerator, scale.unsigned_abs())?,
                        funding.copy_integer(denominator)?,
                    )
                } else {
                    (
                        funding.copy_integer(numerator)?,
                        funding.shift_left(denominator, scale.unsigned_abs())?,
                    )
                };
                let divisor = NonZeroInteger::from_proven_nonzero(&d);
                let (q, remainder) = funding.divide_floor(&n, divisor)?;
                funding.work(1)?;
                Ok((q, remainder.is_zero()))
            })
        }
        Ok(log2) if log2 <= least => tiny(format, funding),
        Ok(_) => huge(format, funding),
        Err(_) if log2 < 0 => tiny(format, funding),
        Err(_) => huge(format, funding),
    }
}

#[implements("FR-418-AC-2", "FR-418-AC-9")]
fn tiny<E>(
    format: Format,
    funding: &mut Funding<'_, E>,
) -> Result<Approximation, crate::ValueFundingError<E>> {
    Approximation::on_grid(format, format.quantum_min() - 3, funding, |_, _| {
        Ok((Integer::zero(), false))
    })
}
#[implements("FR-418-AC-2", "FR-418-AC-9")]
fn huge<E>(
    format: Format,
    funding: &mut Funding<'_, E>,
) -> Result<Approximation, crate::ValueFundingError<E>> {
    Approximation::on_grid(format, format.emax() + 2, funding, |_, _| {
        Ok((Integer::from(1_u64 << (format.fraction_bits + 2)), false))
    })
}

#[implements("FR-418-AC-2", "FR-418-AC-9")]
fn integer_square_root<E>(
    value: &Integer,
    funding: &mut Funding<'_, E>,
) -> Result<Integer, crate::ValueFundingError<E>> {
    funding.work(1)?;
    if value.is_zero() {
        return Ok(Integer::zero());
    }
    let mut estimate = funding.shift_left(&Integer::one(), value.magnitude_bits() / 2 + 1)?;
    let two = Integer::from(2_i64);
    loop {
        funding.work(1)?;
        let divisor = NonZeroInteger::from_proven_nonzero(&estimate);
        let (quotient, _) = funding.divide_floor(value, divisor)?;
        let sum = funding.add(&estimate, &quotient)?;
        let (next, _) = funding.divide_floor(&sum, NonZeroInteger::from_proven_nonzero(&two))?;
        if next.compare_funded(&estimate, funding)?.is_ge() {
            return Ok(estimate);
        }
        estimate = next;
    }
}

#[implements("FR-418-AC-2", "FR-418-AC-9")]
fn square_root<E>(
    format: Format,
    operand: Finite,
    funding: &mut Funding<'_, E>,
) -> Result<Approximation, crate::ValueFundingError<E>> {
    let radicand = Integer::from(operand.significand);
    let log2 = (bit_length(operand.significand) - 1 + operand.exponent).div_euclid(2);
    Approximation::on_grid(format, log2, funding, |target, funding| {
        let scale = operand.exponent - 2 * target;
        let shift = scale.unsigned_abs();
        let (whole, dropped) = if scale >= 0 {
            (funding.shift_left(&radicand, shift)?, false)
        } else {
            let whole = funding.shift_right(&radicand, shift)?;
            let lifted = funding.shift_left(&whole, shift)?;
            let dropped = lifted.compare_funded(&radicand, funding)?.is_ne();
            (whole, dropped)
        };
        let q = integer_square_root(&whole, funding)?;
        let squared = funding.multiply(&q, &q)?;
        let exact = !dropped && squared.compare_funded(&whole, funding)?.is_eq();
        Ok((q, exact))
    })
}

/// Round `approximation` onto the grid `2^quantum` under a rounding
/// direction; returns the integer multiple and whether anything was discarded.
fn round_at(
    approximation: &Approximation,
    guard: Guard,
    negative: bool,
    direction: RoundingMode,
) -> (u64, bool) {
    let kept = approximation.q >> guard.shift();
    let remainder = approximation.q - (kept << guard.shift());
    let position = match remainder.cmp(&guard.half()) {
        Ordering::Equal if approximation.sticky => Ordering::Greater,
        ordering => ordering,
    };
    let inexact = remainder != 0 || approximation.sticky;
    let up = match direction {
        RoundingMode::Exact | RoundingMode::NearestEven => {
            position == Ordering::Greater || (position == Ordering::Equal && kept % 2 == 1)
        }
        RoundingMode::NearestAway => position != Ordering::Less,
        RoundingMode::TowardZero => false,
        RoundingMode::TowardPositive => inexact && !negative,
        RoundingMode::TowardNegative => inexact && negative,
    };
    // `kept < 2^(p+1)` because `q < 2^(p+3)`, so the increment cannot wrap.
    (if up { kept + 1 } else { kept }, inexact)
}

/// Round once and encode, with the fresh flag set.
///
/// Strict `exact` computes its would-be flags under nearest-even.
fn round(format: Format, exact: Exact, rounding: RoundingMode) -> (u64, IeeeFlags) {
    let (negative, approximation) = match exact {
        Exact::Zero { negative } => return (format.zero(negative), IeeeFlags::EMPTY),
        Exact::Real {
            negative,
            approximation,
        } => (negative, approximation),
    };
    // QSpec-FR-148-AC-8: strict `exact` reports `nearest-even` would-be flags.
    let direction = match rounding {
        RoundingMode::Exact => RoundingMode::NearestEven,
        other => other,
    };
    let precision = format.fraction();
    let log2 = approximation.log2;
    let mut index = approximation.index;
    let (mut kept, inexact) = round_at(&approximation, Guard::Two, negative, direction);
    if bit_length(kept) > precision + 1 {
        kept >>= 1_u32;
        index += 1;
    }
    let mut flags = IeeeFlags::EMPTY;
    if inexact {
        flags = flags.with(IeeeFlag::Inexact);
    }
    // A normal result's biased exponent is `index + 1`; the all-ones field is
    // reserved, so reaching it overflows.
    if bit_length(kept) == precision + 1 && index + 1 >= format.exponent_ones() {
        let to_infinity = match direction {
            RoundingMode::Exact | RoundingMode::NearestEven | RoundingMode::NearestAway => true,
            RoundingMode::TowardZero => false,
            RoundingMode::TowardPositive => !negative,
            RoundingMode::TowardNegative => negative,
        };
        let bits = if to_infinity {
            format.infinity(negative)
        } else {
            format.max_finite(negative)
        };
        return (bits, flags.with(IeeeFlag::Overflow).with(IeeeFlag::Inexact));
    }
    // Tininess after rounding: the result rounded with an unbounded exponent
    // range lies strictly below the least normal magnitude `2^emin`.
    // When `log2 = emin - 1` the grid quantum is `quantum_min`, one above that
    // unbounded position, so one guard bit is discarded.
    let tiny = log2 < format.emin()
        && !(log2 + 1 == format.emin()
            && bit_length(round_at(&approximation, Guard::One, negative, direction).0)
                > precision + 1);
    if tiny && inexact {
        flags = flags.with(IeeeFlag::Underflow);
    }
    // A normal `kept` carries the implicit leading bit `2^p`, which adds the
    // final `1` to the biased exponent `index + 1`. A subnormal `kept` below
    // `2^p` only occurs at `index = 0` and encodes with a zero exponent field.
    let bits = format.sign(negative) | ((index << format.fraction_bits) + kept);
    (bits, flags)
}

#[implements("FR-418-AC-2", "FR-418-AC-9")]
fn convert_width<E>(
    value: IeeeValue,
    target: IeeeWidth,
    rounding: RoundingMode,
    meter: &mut Meter,
    funding: &mut Funding<'_, E>,
) -> Result<IeeeResult, crate::scalar_funding::Failure<E>> {
    charge_operands(meter, value.width, 1, funding)?;
    funding.work(1)?;
    let (source, format) = (value.width.format(), target.format());
    let provenance = IeeeProvenance {
        width: target,
        rounding,
    };
    let classified = match decode(value) {
        Class::Nan {
            negative,
            signaling,
        } => {
            // QSpec-FR-148: the payload is the integer below the quiet bit, kept
            // unchanged; one not smaller than the target's quiet bit is refused
            // with no flags, before the NaN is consumed.
            let payload = value.bits & (source.quiet_bit() - 1);
            if payload >= format.quiet_bit() {
                return Err(Stop::Refused(Refusal::IeeeNanPayloadNotRepresentable {
                    target,
                    source: value.width,
                })
                .into());
            }
            Classified {
                bits: format.sign(negative) | format.canonical_nan() | payload,
                flags: if signaling {
                    IeeeFlags::EMPTY.with(IeeeFlag::Invalid)
                } else {
                    IeeeFlags::EMPTY
                },
            }
        }
        Class::Infinite { negative } => Classified::exact(format.infinity(negative)),
        Class::Zero { negative } => {
            charge_width(meter, ChargePoint::IeeeExactIntermediate, target, funding)?;
            return finish_rounding(meter, Exact::Zero { negative }, target, rounding, funding);
        }
        Class::Finite(finite) => {
            charge_width(meter, ChargePoint::IeeeExactIntermediate, target, funding)?;
            let exact = Exact::Real {
                negative: finite.negative,
                approximation: approximate(
                    &Integer::from(finite.significand),
                    &Integer::one(),
                    finite.exponent,
                    format,
                    funding,
                )?,
            };
            return finish_rounding(meter, exact, target, rounding, funding);
        }
    };
    retain_classified(meter, classified, target, provenance, funding)
}

#[cfg(test)]
mod tests {

    use super::*;
    use crate::accounting::ScalarLimits;
    use crate::integer::Integer;
    use ix_trace_rs::trace;

    fn v2_ieee_account(results: u64) -> crate::accounting_v2::SelectedAccount {
        crate::accounting_v2::SelectedAccount::new(
            ScalarLimits {
                integer_bits: 64,
                decimal_digits: u64::MAX,
                scale_expansion: u64::MAX,
                text_input_bytes: u64::MAX,
                text_scalars: u64::MAX,
                normalized_scalars: u64::MAX,
                unit_edges: u64::MAX,
                value_occurrences: 2,
                work_units: 0,
                result_units: results,
                projection_bytes: u64::MAX,
            },
            EventDescriptor {
                kind: crate::accounting_v2::EventKind::ResultRetention,
                stream_ordinal: 0,
                phase_block: None,
                locus: crate::accounting_v2::EventLocus::RoutePosition {
                    route: 7,
                    ordinal: 0,
                },
            },
        )
        .expect("valid IEEE result event")
    }

    fn generous_meter() -> Meter {
        Meter::new(ScalarLimits {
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

    /// a canonical quiet-NaN bit pattern decodes as NaN, and a
    /// finite bit pattern does not.
    #[test]
    fn is_nan_follows_the_bit_pattern() {
        let nan = IeeeValue::binary64(0x7ff8_0000_0000_0000);
        let one = IeeeValue::binary64(0x3ff0_0000_0000_0000);
        assert!(nan.is_nan());
        assert!(!one.is_nan());
    }

    /// `1.0 + 1.0` under `NearestEven` completes to the
    /// canonical binary64 `2.0` bit pattern with no flags raised
    /// (`evaluate_ieee` had no test before this).
    #[test]
    fn evaluate_ieee_adds_two_finite_values() {
        let mut meter = generous_meter();
        let one = IeeeValue::binary64(0x3ff0_0000_0000_0000);
        let outcome = evaluate_ieee(
            IeeeOperation::Add(one, one),
            RoundingMode::NearestEven,
            &mut meter,
        )
        .expect("same width");
        let result = outcome.completed().expect("charges available");
        assert_eq!(result.value().bits(), 0x4000_0000_0000_0000);
        assert_eq!(result.flags(), IeeeFlags::EMPTY);
    }

    /// `compare_ieee` finds two identical bit patterns
    /// `NumericEqual`, and cross-width operands are ill-typed before any
    /// charge (`compare_ieee` had no test before this).
    #[test]
    fn compare_ieee_numeric_equal_and_cross_width_is_ill_typed() {
        let mut meter = generous_meter();
        let one64 = IeeeValue::binary64(0x3ff0_0000_0000_0000);
        let other_one64 = IeeeValue::binary64(0x3ff0_0000_0000_0000);
        let outcome = compare_ieee(IeeeComparison::NumericEqual, one64, other_one64, &mut meter)
            .expect("same width");
        assert_eq!(outcome.completed(), Some(true));

        let one32 = IeeeValue::binary32(0x3f80_0000);
        assert!(compare_ieee(IeeeComparison::NumericEqual, one64, one32, &mut meter).is_err());
    }

    #[test]
    #[trace("FR-418-AC-2", "FR-418-AC-9")]
    fn compare_ieee_v2_uses_only_size_and_result_admission() {
        let one = IeeeValue::binary64(0x3ff0_0000_0000_0000);
        let mut account = v2_ieee_account(1);
        let mut cursor = account.cursor();
        let result = compare_ieee_v2(
            IeeeComparison::NumericEqual,
            one,
            one,
            &mut cursor,
            EventDescriptor {
                kind: crate::accounting_v2::EventKind::Span,
                stream_ordinal: 1,
                phase_block: None,
                locus: crate::accounting_v2::EventLocus::RoutePosition {
                    route: 7,
                    ordinal: 1,
                },
            },
        )
        .expect("same-width comparison");
        assert_eq!(result.unwrap().completed(), Some(true));
        assert_eq!(cursor.snapshot().consumed(LimitKind::WorkUnits), Some(0));
        assert_eq!(cursor.snapshot().consumed(LimitKind::IntegerBits), Some(64));
        assert_eq!(
            cursor.snapshot().consumed(LimitKind::ValueOccurrences),
            Some(2)
        );

        let mut account = v2_ieee_account(0);
        let mut cursor = account.cursor();
        assert!(matches!(
            compare_ieee_v2(
                IeeeComparison::BitIdentical,
                one,
                one,
                &mut cursor,
                EventDescriptor {
                    kind: crate::accounting_v2::EventKind::Span,
                    stream_ordinal: 1,
                    phase_block: None,
                    locus: crate::accounting_v2::EventLocus::RoutePosition {
                        route: 7,
                        ordinal: 1,
                    },
                },
            ),
            Err(IeeeV2Error::Admission(AdmissionResult::Denied(_)))
        ));
        assert_eq!(cursor.snapshot().consumed(LimitKind::WorkUnits), Some(0));
    }

    #[test]
    #[trace("FR-418-AC-2", "FR-418-AC-9")]
    fn evaluate_ieee_v2_preserves_rounding_and_leaves_work_to_span() {
        let one = IeeeValue::binary64(0x3ff0_0000_0000_0000);
        let next = EventDescriptor {
            kind: crate::accounting_v2::EventKind::Span,
            stream_ordinal: 1,
            phase_block: None,
            locus: crate::accounting_v2::EventLocus::RoutePosition {
                route: 7,
                ordinal: 1,
            },
        };
        let mut account = v2_ieee_account(1);
        let mut cursor = account.cursor();
        let result = evaluate_ieee_v2(
            IeeeOperation::Add(one, one),
            RoundingMode::NearestEven,
            &mut cursor,
            next.clone(),
        )
        .expect("valid same-width operation")
        .expect("well-typed operation");
        let result = result.completed().expect("result retained");
        assert_eq!(result.value().bits(), 0x4000_0000_0000_0000);
        assert_eq!(result.flags(), IeeeFlags::EMPTY);
        assert_eq!(cursor.snapshot().consumed(LimitKind::WorkUnits), Some(0));
        assert_eq!(cursor.snapshot().consumed(LimitKind::ResultUnits), Some(1));
        assert_eq!(cursor.pending(), &next);

        let tenth = IeeeValue::binary64(0x3fb9_9999_9999_999a);
        let two_tenths = IeeeValue::binary64(0x3fc9_9999_9999_999a);
        let mut account = v2_ieee_account(1);
        let mut cursor = account.cursor();
        let refused = evaluate_ieee_v2(
            IeeeOperation::Add(tenth, two_tenths),
            RoundingMode::Exact,
            &mut cursor,
            next,
        )
        .expect("valid same-width operation")
        .expect("well-typed operation");
        assert!(matches!(
            refused,
            Outcome::Refused(Refusal::IeeeNotExact { .. })
        ));
        assert_eq!(cursor.snapshot().consumed(LimitKind::WorkUnits), Some(0));
        assert_eq!(cursor.snapshot().consumed(LimitKind::ResultUnits), Some(0));
    }

    /// Explicitly converting binary64 `1.0` to binary32
    /// under `NearestEven` produces the canonical binary32 `1.0` bit
    /// pattern with no flags raised (`convert_ieee_width` had no test
    /// before this).
    #[test]
    fn convert_ieee_width_narrows_exactly() {
        let mut meter = generous_meter();
        let one64 = IeeeValue::binary64(0x3ff0_0000_0000_0000);
        let outcome = convert_ieee_width(
            one64,
            IeeeWidth::Binary32,
            RoundingMode::NearestEven,
            &mut meter,
        );
        let result = outcome.completed().expect("charges available");
        assert_eq!(result.value().bits(), 0x3f80_0000);
        assert_eq!(result.flags(), IeeeFlags::EMPTY);
    }

    /// Converting finite binary64 `1.0` to a generous
    /// `Rational[..]` target produces the exact `1/1`, and a NaN is
    /// undefined rather than converted (`ieee_to_exact` had no test before
    /// this).
    #[test]
    fn ieee_to_exact_converts_finite_and_refuses_nan() {
        use crate::integer::IntegerInterval;
        use crate::outcome::Undefined;
        use crate::rational::{Rational, RationalDomain};

        let bound = Integer::from(1_000_000_u64);
        let domain = RationalDomain::new(
            IntegerInterval::new(Integer::zero().sub(&bound), bound.clone()).unwrap(),
            IntegerInterval::new(Integer::one(), bound).unwrap(),
        )
        .unwrap();
        let mut meter = generous_meter();

        let one64 = IeeeValue::binary64(0x3ff0_0000_0000_0000);
        let outcome = ieee_to_exact(one64, &domain, &mut meter);
        let exact = outcome.completed().expect("within the generous domain");
        assert_eq!(exact.value(), &Rational::from_integer(Integer::one()));

        let nan = IeeeValue::binary64(0x7ff8_0000_0000_0000);
        let outcome = ieee_to_exact(nan, &domain, &mut meter);
        assert!(matches!(
            outcome,
            Outcome::Undefined(Undefined::IeeeNotFinite)
        ));
    }

    /// converting the exact integer `1` to binary64 under
    /// nearest-even rounding produces the canonical IEEE bit pattern for
    /// `1.0`, with no exception flags raised.
    #[test]
    fn exact_to_ieee_of_one_is_canonical() {
        let mut meter = generous_meter();
        let one = Integer::one();
        let outcome = exact_to_ieee(
            ExactScalar::Integer(&one),
            IeeeWidth::Binary64,
            RoundingMode::NearestEven,
            &mut meter,
        );
        let result = outcome.completed().expect("1 is exactly representable");
        assert_eq!(result.value().bits(), 0x3ff0_0000_0000_0000);
        assert!(result.flags().is_empty());
    }
}

#[cfg(test)]
mod rational_target_ieee {
    use alloc::sync::Arc;
    use core::num::NonZeroU64;
    use core::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Mutex;

    use crate::{
        Cancel, CancelCause, Charge, ChargePoint, IeeeExact, IeeeExactLoss, IeeeValue, Incomplete,
        InjectedDenial, Integer, IntegerInterval, LimitKind, Meter, Outcome, Rational,
        RationalDomain, Refusal, ScalarLimits, Undefined, ieee_to_exact,
    };

    const POINTS: [ChargePoint; 3] = [
        ChargePoint::IeeeOperands,
        ChargePoint::IeeeExactIntermediate,
        ChargePoint::IeeeResultRetain,
    ];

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

    fn domain(numerator_bound: i64, denominator_bound: Integer) -> RationalDomain {
        RationalDomain::new(
            IntegerInterval::new(
                Integer::from(-numerator_bound),
                Integer::from(numerator_bound),
            )
            .unwrap(),
            IntegerInterval::new(Integer::one(), denominator_bound).unwrap(),
        )
        .unwrap()
    }

    fn fixtures() -> [(IeeeValue, u64); 2] {
        [
            (IeeeValue::binary32(0x3fc0_0000), 32),
            (IeeeValue::binary64(0x3ff8_0000_0000_0000), 64),
        ]
    }

    fn assert_value(
        outcome: Outcome<IeeeExact>,
        numerator: i64,
        denominator: i64,
        loss: Option<IeeeExactLoss>,
    ) {
        let exact = outcome.completed().expect("conversion must complete");
        assert_eq!(
            exact.value(),
            &Rational::new(Integer::from(numerator), Integer::from(denominator)).unwrap()
        );
        assert_eq!(exact.loss(), loss);
    }

    fn assert_prefix(meter: &Meter, width: u64, admitted: usize, precharged: bool) {
        let work = if precharged { 2 } else { 0 } + u64::try_from(admitted).unwrap();
        let results = u64::from(precharged) + u64::from(admitted == 3);
        for kind in LimitKind::ALL {
            let expected = match kind {
                LimitKind::WorkUnits => work,
                LimitKind::ResultUnits => results,
                LimitKind::IntegerBits if precharged => 80,
                LimitKind::IntegerBits if admitted > 0 => width,
                LimitKind::ValueOccurrences if precharged => 5,
                LimitKind::ValueOccurrences if admitted > 0 => 1,
                LimitKind::TextScalars if precharged => 7,
                _ => 0,
            };
            assert_eq!(meter.consumed(kind), expected, "{kind:?}");
        }
        assert_eq!(
            meter.admission_count(),
            u64::try_from(admitted).unwrap() + u64::from(precharged)
        );
        #[cfg(feature = "test-support")]
        {
            let mut expected = alloc::vec::Vec::new();
            if precharged {
                expected.push(ChargePoint::FunctionCall);
            }
            expected.extend_from_slice(&POINTS[..admitted]);
            assert_eq!(
                meter
                    .admitted_charges()
                    .iter()
                    .map(|charge| charge.point)
                    .collect::<alloc::vec::Vec<_>>(),
                expected
            );
            assert!(!meter.charge_log_truncated());
        }
    }

    fn assert_incomplete(
        outcome: Outcome<IeeeExact>,
        point: ChargePoint,
        kind: LimitKind,
        limit: u64,
        consumed: u64,
        next: u64,
    ) {
        assert_eq!(
            outcome,
            Outcome::Incomplete(Incomplete {
                limit_kind: kind,
                limit,
                consumed,
                next_charge: Integer::from(next),
                charge_point: point,
            })
        );
    }

    fn precharge(limits: ScalarLimits) -> Meter {
        let mut meter = Meter::new(limits);
        meter
            .charge(
                Charge::new(ChargePoint::FunctionCall)
                    .work(Integer::from(2_u64))
                    .results(1)
                    .size(LimitKind::IntegerBits, 80)
                    .size(LimitKind::ValueOccurrences, 5)
                    .size(LimitKind::TextScalars, 7),
            )
            .unwrap();
        assert_prefix(&meter, 0, 0, true);
        assert_eq!(meter.limits(), &limits);
        meter
    }

    // The weak observer reference keeps the original handle reachable without
    // introducing a reference cycle through its own observer.
    fn cancel_at(poll: usize, cause: CancelCause) -> (Cancel, Arc<Mutex<Option<Cancel>>>) {
        let slot = Arc::new(Mutex::new(None::<Cancel>));
        let observed = Arc::downgrade(&slot);
        let polls = AtomicUsize::new(0);
        let cancel = Cancel::observing(move || {
            if polls.fetch_add(1, Ordering::Relaxed) + 1 == poll {
                observed
                    .upgrade()
                    .unwrap()
                    .lock()
                    .unwrap()
                    .as_ref()
                    .unwrap()
                    .cancel(cause);
            }
        });
        *slot.lock().unwrap() = Some(cancel.clone());
        (cancel, slot)
    }

    /// Trace: FR-373-AC-1, FR-373-AC-2, FR-373-AC-5
    #[test]
    fn finite_values_and_both_signed_zeros_complete_directly() {
        let domain = domain(3, Integer::from(2_i64));
        for (value, width) in fixtures() {
            let mut meter = Meter::new(limits());
            let outcome: Outcome<IeeeExact> = ieee_to_exact(value, &domain, &mut meter);
            assert_value(outcome, 3, 2, None);
            assert_prefix(&meter, width, 3, false);
        }
        for (value, width, loss) in [
            (IeeeValue::binary32(0), 32, None),
            (
                IeeeValue::binary32(0x8000_0000),
                32,
                Some(IeeeExactLoss::NegativeZeroSign),
            ),
            (IeeeValue::binary64(0), 64, None),
            (
                IeeeValue::binary64(0x8000_0000_0000_0000),
                64,
                Some(IeeeExactLoss::NegativeZeroSign),
            ),
        ] {
            let mut meter = Meter::new(limits());
            assert_value(ieee_to_exact(value, &domain, &mut meter), 0, 1, loss);
            assert_prefix(&meter, width, 3, false);
        }
    }

    /// Trace: FR-373-AC-3
    #[test]
    fn nonfinite_values_stop_after_operands() {
        let domain = domain(3, Integer::from(2_i64));
        for (value, width) in [
            (IeeeValue::binary32(0x7fc0_0001), 32),
            (IeeeValue::binary32(0x7f80_0001), 32),
            (IeeeValue::binary32(0x7f80_0000), 32),
            (IeeeValue::binary32(0xff80_0000), 32),
            (IeeeValue::binary64(0x7ff8_0000_0000_0001), 64),
            (IeeeValue::binary64(0x7ff0_0000_0000_0001), 64),
            (IeeeValue::binary64(0x7ff0_0000_0000_0000), 64),
            (IeeeValue::binary64(0xfff0_0000_0000_0000), 64),
        ] {
            let mut meter = Meter::new(limits());
            assert_eq!(
                ieee_to_exact(value, &domain, &mut meter),
                Outcome::Undefined(Undefined::IeeeNotFinite)
            );
            assert_prefix(&meter, width, 1, false);
        }
    }

    /// Trace: FR-373-AC-4
    #[test]
    fn numerator_and_denominator_refusals_retain_the_declared_target() {
        for domain in [domain(1, Integer::from(2_i64)), domain(3, Integer::one())] {
            for (value, width) in fixtures() {
                let mut meter = Meter::new(limits());
                assert_eq!(
                    ieee_to_exact(value, &domain, &mut meter),
                    Outcome::Refused(Refusal::IeeeRationalOutOfDomain {
                        target: alloc::boxed::Box::new(domain.clone()),
                    })
                );
                assert_prefix(&meter, width, 2, false);
            }
        }
    }

    /// Trace: FR-373-AC-5
    #[test]
    fn ordinary_and_injected_denials_preserve_the_admitted_prefix() {
        let domain = domain(3, Integer::from(2_i64));
        for (value, width) in fixtures() {
            for (admitted, point) in POINTS.into_iter().enumerate() {
                let work = u64::try_from(admitted).unwrap();
                let configured = ScalarLimits {
                    work_units: work,
                    ..limits()
                };
                let mut meter = Meter::new(configured);
                assert_incomplete(
                    ieee_to_exact(value, &domain, &mut meter),
                    point,
                    LimitKind::WorkUnits,
                    work,
                    work,
                    1,
                );
                assert_prefix(&meter, width, admitted, false);
                assert_eq!(meter.limits(), &configured);

                let mut meter = Meter::new(limits()).with_injected_denial(InjectedDenial {
                    point,
                    occurrence: NonZeroU64::new(1).unwrap(),
                });
                assert_incomplete(
                    ieee_to_exact(value, &domain, &mut meter),
                    point,
                    LimitKind::WorkUnits,
                    work,
                    work,
                    1,
                );
                assert_prefix(&meter, width, admitted, false);
                // The real meter spends its one-shot injected denial.
                assert_value(ieee_to_exact(value, &domain, &mut meter), 3, 2, None);
            }
            let configured = ScalarLimits {
                result_units: 0,
                projection_bytes: 0,
                ..limits()
            };
            let mut meter = Meter::new(configured);
            assert_incomplete(
                ieee_to_exact(value, &domain, &mut meter),
                POINTS[2],
                LimitKind::ResultUnits,
                0,
                0,
                1,
            );
            assert_prefix(&meter, width, 2, false);
            assert_eq!(meter.limits(), &configured);
        }
    }

    /// Trace: FR-373-AC-5
    #[test]
    fn subnormal_intermediates_require_the_exact_denominator_bits() {
        for (value, width, next, exponent) in [
            (IeeeValue::binary32(1), 32, 150, 149),
            (IeeeValue::binary64(1), 64, 1075, 1074),
        ] {
            let denominator = Integer::one().shifted_left(exponent);
            let domain = domain(1, denominator.clone());
            let configured = ScalarLimits {
                integer_bits: width,
                ..limits()
            };
            let mut meter = Meter::new(configured);
            assert_incomplete(
                ieee_to_exact(value, &domain, &mut meter),
                POINTS[1],
                LimitKind::IntegerBits,
                width,
                width,
                next,
            );
            assert_prefix(&meter, width, 1, false);
            assert_eq!(meter.limits(), &configured);
            let mut meter = Meter::new(limits());
            let exact = ieee_to_exact(value, &domain, &mut meter)
                .completed()
                .unwrap();
            assert_eq!(
                exact.value(),
                &Rational::new(Integer::one(), denominator).unwrap()
            );
            assert_eq!(exact.loss(), None);
            assert_eq!(meter.consumed(LimitKind::IntegerBits), next);
            assert_eq!(meter.consumed(LimitKind::WorkUnits), 3);
            assert_eq!(meter.consumed(LimitKind::ResultUnits), 1);
            assert_eq!(meter.admission_count(), 3);
            #[cfg(feature = "test-support")]
            assert_eq!(
                meter
                    .admitted_charges()
                    .iter()
                    .map(|charge| charge.point)
                    .collect::<alloc::vec::Vec<_>>(),
                POINTS
            );
        }
    }

    /// Trace: FR-373-AC-6
    #[test]
    fn original_cancellation_handle_stops_each_poll_and_live_handle_completes() {
        let domain = domain(3, Integer::from(2_i64));
        for (value, width) in fixtures() {
            for cause in [CancelCause::Requested, CancelCause::Deadline] {
                let cancel = Cancel::new();
                cancel.cancel(cause);
                let mut meter = Meter::new(limits()).with_cancel(cancel.clone());
                assert_incomplete(
                    ieee_to_exact(value, &domain, &mut meter),
                    POINTS[0],
                    LimitKind::WorkUnits,
                    0,
                    0,
                    1,
                );
                assert_prefix(&meter, width, 0, false);
                assert_eq!(cancel.tripped(), Some(cause));
                for (poll, admitted, point, work) in [(2, 1, POINTS[1], 1), (3, 2, POINTS[2], 2)] {
                    let (cancel, _keep_observer) = cancel_at(poll, cause);
                    let mut meter = Meter::new(limits()).with_cancel(cancel.clone());
                    assert_incomplete(
                        ieee_to_exact(value, &domain, &mut meter),
                        point,
                        LimitKind::WorkUnits,
                        work,
                        work,
                        1,
                    );
                    assert_prefix(&meter, width, admitted, false);
                    assert_eq!(cancel.tripped(), Some(cause));
                }
            }
            let cancel = Cancel::new();
            let mut meter = Meter::new(limits()).with_cancel(cancel.clone());
            assert_value(ieee_to_exact(value, &domain, &mut meter), 3, 2, None);
            assert_prefix(&meter, width, 3, false);
            assert_eq!(cancel.tripped(), None);
        }
    }

    /// Trace: FR-373-AC-7
    #[test]
    fn already_spent_meter_prefix_survives_success_and_every_retain_stop() {
        let domain = domain(3, Integer::from(2_i64));
        for (value, width) in fixtures() {
            let configured = limits();
            let mut meter = precharge(configured);
            assert_value(ieee_to_exact(value, &domain, &mut meter), 3, 2, None);
            assert_prefix(&meter, width, 3, true);
            assert_eq!(meter.limits(), &configured);
            for (configured, kind, limit, consumed) in [
                (
                    ScalarLimits {
                        work_units: 4,
                        ..limits()
                    },
                    LimitKind::WorkUnits,
                    4,
                    4,
                ),
                (
                    ScalarLimits {
                        result_units: 1,
                        projection_bytes: 1,
                        ..limits()
                    },
                    LimitKind::ResultUnits,
                    1,
                    1,
                ),
            ] {
                let mut meter = precharge(configured);
                assert_incomplete(
                    ieee_to_exact(value, &domain, &mut meter),
                    POINTS[2],
                    kind,
                    limit,
                    consumed,
                    1,
                );
                assert_prefix(&meter, width, 2, true);
                assert_eq!(meter.limits(), &configured);
            }
            let mut meter = precharge(configured).with_injected_denial(InjectedDenial {
                point: POINTS[2],
                occurrence: NonZeroU64::new(1).unwrap(),
            });
            assert_incomplete(
                ieee_to_exact(value, &domain, &mut meter),
                POINTS[2],
                LimitKind::WorkUnits,
                4,
                4,
                1,
            );
            assert_prefix(&meter, width, 2, true);
            assert_eq!(meter.limits(), &configured);
            assert_value(ieee_to_exact(value, &domain, &mut meter), 3, 2, None);
            for cause in [CancelCause::Requested, CancelCause::Deadline] {
                let meter = precharge(configured);
                let (cancel, _keep_observer) = cancel_at(3, cause);
                let mut meter = meter.with_cancel(cancel.clone());
                assert_incomplete(
                    ieee_to_exact(value, &domain, &mut meter),
                    POINTS[2],
                    LimitKind::WorkUnits,
                    4,
                    4,
                    1,
                );
                assert_prefix(&meter, width, 2, true);
                assert_eq!(meter.limits(), &configured);
                assert_eq!(cancel.tripped(), Some(cause));
            }
        }
    }
}
