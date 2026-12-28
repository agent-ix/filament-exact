// SPDX-License-Identifier: AGPL-3.0-or-later
//! FR-478's checked text-to-number conversion kernel.

use alloc::string::String;
use ix_trace_rs::implements;

use crate::{
    evaluate_decimal, evaluate_integer_arithmetic, evaluate_rational_arithmetic, exact_to_ieee,
    length_amount, Bounds, CheckedInvariantCause, Decimal, DecimalLoss, DecimalOperation,
    DecimalType, FloatType, IeeeFlags, IeeeValue, IeeeWidth, Integer, IntegerArithmetic, LimitKind,
    Needed, NumericMembershipFailure, PhysicalStop, Quantity, Rational, RationalArithmetic,
    Refusal, SemanticStop, Stop, StorageBox, StorageBudget, TextProfile, Undefined, Value,
    ValueType,
};

/// The conversion's result: the value and the loss its rounding recorded.
type Converted = (Value, Option<NumericTextLoss>);

/// Information lost by the checked numeric target's original rounding mode.
#[derive(Debug, Eq, PartialEq)]
pub enum NumericTextLoss {
    /// The exact value and its rounded decimal coefficient and scale.
    Decimal(DecimalLoss),
    /// The nonempty IEEE exception flags from the reached conversion.
    IeeeFlags(IeeeFlags),
}

struct Scope<'a> {
    bounds: &'a Bounds,
    storage: &'a StorageBudget,
}

/// The conversion of text that is not a number of the requested form.
#[implements("FSpec-FR-478-AC-13")]
fn malformed_number(scalar_index: u64) -> Stop {
    Stop::Semantic(SemanticStop::Undefined(Undefined::MalformedNumber {
        scalar_index,
    }))
}

fn checked_kind_mismatch() -> Stop {
    refused(Refusal::CheckedInvariant {
        cause: CheckedInvariantCause::ValueKindMismatch,
    })
}

fn refused(refusal: Refusal) -> Stop {
    Stop::Semantic(SemanticStop::Refused(refusal))
}

fn membership_stop(failure: NumericMembershipFailure) -> Stop {
    match failure {
        NumericMembershipFailure::UnsupportedSize {
            measured_bits,
            limit_bits,
            ..
        } => Stop::ValueLimit {
            limit: LimitKind::IntegerBits,
            bound: limit_bits,
            needed: Needed::Exact(measured_bits),
        },
        NumericMembershipFailure::Cancelled(cause) => Stop::Cancelled { cause },
    }
}

/// Convert one admitted `Text` or `String` value to its checked numeric target.
///
/// For a quantity target, the caller supplies its unit's admitted short name.
/// The target already names the unit identity. Other targets require no unit name.
///
/// # Errors
/// The existing typed parse, target admission, rounding or resource stop.
pub fn convert_numeric_text(
    source: &Value,
    target: &ValueType,
    quantity_unit_name: Option<&str>,
    bounds: &Bounds,
    storage: &StorageBudget,
) -> Result<(Value, Option<NumericTextLoss>), Stop> {
    let ctx = &Scope { bounds, storage };
    let (text, input, profile) = match source {
        Value::Text(text) => (
            text.retained(),
            text.payload().as_str(),
            Some(text.text_type().profile()),
        ),
        Value::String(text) => (text.as_str(), text.as_str(), None),
        _ => return Err(checked_kind_mismatch()),
    };
    admit_input(input, text, profile, ctx)?;
    let ceiling = bounds.limits().integer_bits;

    match target {
        ValueType::Integer => Ok((Value::Integer(parse_integer(text, ctx)?), None)),
        ValueType::Int(domain) => {
            let value = parse_integer(text, ctx)?;
            if domain
                .try_contains_bounded(&value, ceiling, bounds.cancel())
                .map_err(membership_stop)?
            {
                Ok((Value::Integer(value), None))
            } else {
                Err(refused(Refusal::IntegerOutOfDomain {
                    target: StorageBox::admitted(
                        domain.checked_copy(bounds, storage)?,
                        bounds,
                        storage,
                    )?,
                }))
            }
        }
        ValueType::Decimal(domain) => convert_decimal(text, domain, ctx),
        ValueType::Rational(domain) => {
            let value = parse_rational(text, None, ctx)?;
            if domain
                .try_contains_bounded(&value, ceiling, bounds.cancel())
                .map_err(membership_stop)?
            {
                Ok((Value::Rational(value), None))
            } else {
                Err(refused(Refusal::RationalOutOfDomain {
                    target: StorageBox::admitted(
                        domain.checked_copy(bounds, storage)?,
                        bounds,
                        storage,
                    )?,
                }))
            }
        }
        ValueType::Float(target) => convert_float(text, target, ctx),
        ValueType::Quantity(unit) => {
            let unit_name = quantity_unit_name.ok_or_else(checked_kind_mismatch)?;
            let magnitude = parse_rational(text, Some(unit_name), ctx)?;
            Ok((
                Value::Quantity(Quantity::new(magnitude, unit.clone())),
                None,
            ))
        }
        _ => Err(checked_kind_mismatch()),
    }
}

/// Admit the source text and its normalized spelling against the text limits
/// before any of it is parsed.
fn admit_input(
    input: &str,
    retained: &str,
    profile: Option<TextProfile>,
    ctx: &Scope<'_>,
) -> Result<(), Stop> {
    let bounds = ctx.bounds;
    bounds.poll()?;
    bounds.check(LimitKind::TextInputBytes, length_amount(input.len()))?;
    bounds.check(LimitKind::TextScalars, length_amount(input.chars().count()))?;
    if profile.is_some_and(|profile| profile.normalization().is_some()) {
        bounds.check(
            LimitKind::NormalizedScalars,
            length_amount(retained.chars().count()),
        )?;
    }
    Ok(())
}

fn convert_decimal(text: &str, target: &DecimalType, ctx: &Scope<'_>) -> Result<Converted, Stop> {
    let mut scanner = Scanner::new(text);
    let negative = scanner.take('-');
    let spelling = scanner.decimal(negative)?;
    scanner.end()?;
    if negative && spelling.zero {
        return Err(scanner.error());
    }
    let decimal = spelling.checked_decimal(ctx)?;
    let (bounds, storage) = (ctx.bounds, ctx.storage);
    let result =
        evaluate_decimal(DecimalOperation::Round(&decimal), target, bounds, storage).into_stop()?;
    if decimal.representation().scale() <= target.max_scale() {
        return Ok((Value::Decimal(decimal), None));
    }
    let loss = result.loss().map(|loss| loss.checked_copy(bounds, storage));
    let loss = loss.transpose()?.map(NumericTextLoss::Decimal);
    Ok((
        Value::Decimal(result.value().checked_copy(bounds, storage)?),
        loss,
    ))
}

fn convert_float(text: &str, target: &FloatType, ctx: &Scope<'_>) -> Result<Converted, Stop> {
    match parse_float(text, ctx)? {
        ParsedFloat::Infinity(negative) => {
            Ok((Value::Float(infinity(target.width(), negative)), None))
        }
        ParsedFloat::Nan => Ok((Value::Float(canonical_nan(target.width())), None)),
        ParsedFloat::Finite(value, negative_zero) => {
            round_float(&value, negative_zero, target, ctx)
        }
        ParsedFloat::Extreme { overflow, negative } => {
            let (bounds, storage) = (ctx.bounds, ctx.storage);
            let magnitude = if overflow {
                rational(
                    &Integer::power_of_ten(400, bounds, storage)?,
                    &Integer::one(),
                    ctx,
                )?
            } else {
                rational(
                    &Integer::one(),
                    &Integer::power_of_ten(500, bounds, storage)?,
                    ctx,
                )?
            };
            let value = if negative {
                evaluate_rational_arithmetic(
                    RationalArithmetic::Negate(&magnitude),
                    None,
                    bounds,
                    storage,
                )
                .into_stop()?
            } else {
                magnitude
            };
            round_float(&value, false, target, ctx)
        }
    }
}

fn round_float(
    value: &Rational,
    negative_zero: bool,
    target: &FloatType,
    ctx: &Scope<'_>,
) -> Result<Converted, Stop> {
    if negative_zero {
        return Ok((Value::Float(negative_zero_value(target.width())), None));
    }
    let result = exact_to_ieee(
        value,
        target.width(),
        target.rounding(),
        ctx.bounds,
        ctx.storage,
    )
    .into_stop()?;
    let loss =
        (result.flags() != IeeeFlags::EMPTY).then_some(NumericTextLoss::IeeeFlags(result.flags()));
    Ok((Value::Float(result.value()), loss))
}

/// The rational `numerator / denominator`, reduced.
fn rational(numerator: &Integer, denominator: &Integer, ctx: &Scope<'_>) -> Result<Rational, Stop> {
    Rational::from_parts(numerator, denominator, ctx.bounds, ctx.storage)
}

/// The product of two integers under the context's limits.
fn multiply(left: &Integer, right: &Integer, ctx: &Scope<'_>) -> Result<Integer, Stop> {
    evaluate_integer_arithmetic(
        IntegerArithmetic::Multiply(left, right),
        None,
        ctx.bounds,
        ctx.storage,
    )
    .into_stop()
}

/// The unread suffix and scalar position in the original retained spelling.
struct Scanner<'a> {
    rest: &'a str,
    scalar_index: u64,
}

impl<'a> Scanner<'a> {
    fn new(text: &'a str) -> Self {
        Self {
            rest: text,
            scalar_index: 0,
        }
    }

    fn error(&self) -> Stop {
        malformed_number(self.scalar_index)
    }

    fn peek(&self) -> Option<char> {
        self.rest.chars().next()
    }

    #[ix_trace_rs::string_edge]
    fn take(&mut self, expected: char) -> bool {
        let Some(rest) = self.rest.strip_prefix(expected) else {
            return false;
        };
        self.rest = rest;
        self.scalar_index += 1;
        true
    }

    fn spelling(&mut self, expected: &str) -> Result<(), Stop> {
        for scalar in expected.chars() {
            if !self.take(scalar) {
                return Err(self.error());
            }
        }
        Ok(())
    }

    fn end(&self) -> Result<(), Stop> {
        if self.rest.is_empty() {
            Ok(())
        } else {
            Err(self.error())
        }
    }

    fn consumed(&self, previous: &'a str) -> &'a str {
        &previous[..previous.len() - self.rest.len()]
    }

    fn digits(&mut self) -> (&'a str, bool) {
        let previous = self.rest;
        let mut nonzero = false;
        while let Some(digit @ '0'..='9') = self.peek() {
            self.take(digit);
            nonzero |= digit != '0';
        }
        (self.consumed(previous), nonzero)
    }

    /// Scan a canonical natural, or a strictly positive natural if required.
    fn natural(&mut self, positive: bool) -> Result<&'a str, Stop> {
        let previous = self.rest;
        match self.peek() {
            Some('0') if !positive => {
                self.take('0');
                Ok(self.consumed(previous))
            }
            Some('1'..='9') => Ok(self.digits().0),
            _ => Err(self.error()),
        }
    }

    fn decimal(&mut self, negative: bool) -> Result<DecimalText<'a>, Stop> {
        let whole = self.natural(false)?;
        let (fraction, fraction_nonzero) = if self.take('.') {
            let (fraction, nonzero) = self.digits();
            if fraction.is_empty() {
                return Err(self.error());
            }
            (fraction, nonzero)
        } else {
            ("", false)
        };
        Ok(DecimalText {
            whole,
            fraction,
            negative,
            zero: whole == "0" && !fraction_nonzero,
        })
    }
}

/// The canonical integer spelled by the already admitted operand.
#[ix_trace_rs::string_edge]
fn parse_integer(text: &str, ctx: &Scope<'_>) -> Result<Integer, Stop> {
    let mut scanner = Scanner::new(text);
    let negative = scanner.take('-');
    scanner.natural(negative)?;
    scanner.end()?;
    Integer::parse_canonical(text, ctx.bounds, ctx.storage)
}

/// The original spans of a valid decimal significand.
struct DecimalText<'a> {
    whole: &'a str,
    fraction: &'a str,
    negative: bool,
    zero: bool,
}

impl DecimalText<'_> {
    /// Construct the coefficient once, after the entire spelling is valid.
    #[ix_trace_rs::string_edge]
    fn checked_parts(&self, ctx: &Scope<'_>) -> Result<(Integer, u32, u64), Stop> {
        let (whole, fraction) = if self.zero {
            ("0", "")
        } else if self.whole == "0" {
            ("", self.fraction.trim_start_matches('0'))
        } else {
            (self.whole, self.fraction)
        };
        let digits = whole.len() + fraction.len();
        let negative = self.negative && !self.zero;
        // These pieces and the optional sign are a subset of the original
        // input. Reserve the exact scratch size before constructing the joined
        // coefficient spelling.
        let capacity = digits + usize::from(negative);
        core::alloc::Layout::array::<u8>(capacity).map_err(|_| {
            Stop::Physical(PhysicalStop::Capacity {
                requested: Needed::Exact(length_amount(capacity)),
            })
        })?;
        let _scratch = ctx.storage.reserve(length_amount(capacity))?;
        let mut spelling = String::new();
        spelling.try_reserve_exact(capacity).map_err(|_| {
            Stop::Physical(PhysicalStop::Allocation {
                requested_bytes: capacity,
            })
        })?;
        if negative {
            spelling.push('-');
        }
        spelling.push_str(whole);
        spelling.push_str(fraction);
        let coefficient = Integer::parse_canonical(&spelling, ctx.bounds, ctx.storage)?;
        let scale = u32::try_from(self.fraction.len()).map_err(|_| {
            Stop::Physical(PhysicalStop::Capacity {
                requested: Needed::Exact(length_amount(self.fraction.len())),
            })
        })?;
        Ok((coefficient, scale, length_amount(digits)))
    }

    fn checked_decimal(&self, ctx: &Scope<'_>) -> Result<Decimal, Stop> {
        let (coefficient, scale, _) = self.checked_parts(ctx)?;
        Decimal::from_coefficient(coefficient, scale, ctx.bounds, ctx.storage)
    }
}

fn parse_rational(text: &str, unit_name: Option<&str>, ctx: &Scope<'_>) -> Result<Rational, Stop> {
    let mut scanner = Scanner::new(text);
    let negative = scanner.take('-');
    let spelling = scanner.decimal(negative)?;
    if negative && spelling.zero {
        return Err(scanner.error());
    }
    let numerator = scanner.consumed(text);
    let denominator = if spelling.fraction.is_empty() && scanner.take('/') {
        Some(scanner.natural(true)?)
    } else {
        None
    };
    if let Some(unit_name) = unit_name.filter(|_| scanner.take(' ')) {
        scanner.spelling(unit_name)?;
    }
    scanner.end()?;
    if let Some(denominator) = denominator {
        let numerator = Integer::parse_canonical(numerator, ctx.bounds, ctx.storage)?;
        let denominator = Integer::parse_canonical(denominator, ctx.bounds, ctx.storage)?;
        rational(&numerator, &denominator, ctx)
    } else {
        spelling
            .checked_decimal(ctx)?
            .representation()
            .to_rational(ctx.bounds, ctx.storage)
    }
}

enum ParsedFloat {
    Infinity(bool),
    Nan,
    Finite(Rational, bool),
    Extreme { overflow: bool, negative: bool },
}

#[ix_trace_rs::string_edge]
fn parse_float(text: &str, ctx: &Scope<'_>) -> Result<ParsedFloat, Stop> {
    let mut scanner = Scanner::new(text);
    let negative = scanner.take('-');
    if scanner.peek() == Some('i') {
        scanner.spelling("inf")?;
        scanner.end()?;
        return Ok(ParsedFloat::Infinity(negative));
    }
    if !negative && scanner.peek() == Some('n') {
        scanner.spelling("nan")?;
        scanner.end()?;
        return Ok(ParsedFloat::Nan);
    }

    let spelling = scanner.decimal(negative)?;
    let exponent = if scanner.take('e') {
        let negative = scanner.take('-');
        Some((negative, scanner.natural(negative)?.parse::<u64>().ok()))
    } else {
        None
    };
    scanner.end()?;
    let (coefficient, scale, digits) = spelling.checked_parts(ctx)?;
    if spelling.zero {
        let zero = rational(&Integer::zero(), &Integer::one(), ctx)?;
        return Ok(ParsedFloat::Finite(zero, negative));
    }

    let (bounds, storage) = (ctx.bounds, ctx.storage);
    let Some((exponent_negative, exponent)) = exponent else {
        let value =
            crate::DecimalRepresentation::new(coefficient, scale).to_rational(bounds, storage)?;
        return Ok(ParsedFloat::Finite(value, false));
    };
    let Some(exponent) = exponent else {
        return Ok(ParsedFloat::Extreme {
            overflow: !exponent_negative,
            negative,
        });
    };
    let adjusted = adjusted_exponent(digits, scale, exponent_negative, exponent);
    if adjusted > 400 || adjusted < -500 {
        return Ok(ParsedFloat::Extreme {
            overflow: adjusted > 400,
            negative,
        });
    }
    let signed_exponent = if exponent_negative {
        -i128::from(exponent)
    } else {
        i128::from(exponent)
    };
    let shift = signed_exponent - i128::from(scale);
    let places = u64::try_from(shift.unsigned_abs()).map_err(|_| Stop::ValueLimit {
        limit: LimitKind::ScaleExpansion,
        bound: bounds.limits().scale_expansion,
        needed: Needed::Unrepresentable,
    })?;
    let power = Integer::power_of_ten(places, bounds, storage)?;
    let value = if shift >= 0 {
        let scaled = multiply(&coefficient, &power, ctx)?;
        rational(&scaled, &Integer::one(), ctx)?
    } else {
        rational(&coefficient, &power, ctx)?
    };
    Ok(ParsedFloat::Finite(value, false))
}

fn adjusted_exponent(
    coefficient_digits: u64,
    scale: u32,
    exponent_negative: bool,
    exponent: u64,
) -> i128 {
    let exponent = i128::from(exponent);
    let signed_exponent = if exponent_negative {
        -exponent
    } else {
        exponent
    };
    i128::from(coefficient_digits) - 1 - i128::from(scale) + signed_exponent
}

fn infinity(width: IeeeWidth, negative: bool) -> IeeeValue {
    match width {
        IeeeWidth::Binary32 => {
            IeeeValue::binary32(if negative { 0xff80_0000 } else { 0x7f80_0000 })
        }
        IeeeWidth::Binary64 => IeeeValue::binary64(if negative {
            0xfff0_0000_0000_0000
        } else {
            0x7ff0_0000_0000_0000
        }),
    }
}

fn canonical_nan(width: IeeeWidth) -> IeeeValue {
    match width {
        IeeeWidth::Binary32 => IeeeValue::binary32(0x7fc0_0000),
        IeeeWidth::Binary64 => IeeeValue::binary64(0x7ff8_0000_0000_0000),
    }
}

fn negative_zero_value(width: IeeeWidth) -> IeeeValue {
    match width {
        IeeeWidth::Binary32 => IeeeValue::binary32(0x8000_0000),
        IeeeWidth::Binary64 => IeeeValue::binary64(0x8000_0000_0000_0000),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        admit_text, Cancel, IntegerInterval, NodeKey, RoundingMode, StorageClass, TextPayload,
        TextType, UnitId, ValueLimits,
    };
    use ix_trace_rs::trace;

    #[test]
    fn exponent_cancellation_precedes_extreme_classification() {
        assert_eq!(adjusted_exponent(1, 100_000_001, false, 100_000_001), 0);
    }

    fn resources(integer_bits: u64) -> (Bounds, StorageBudget) {
        let bounds = Bounds::new(
            ValueLimits {
                integer_bits,
                decimal_digits: 32,
                scale_expansion: 32,
                text_input_bytes: 32,
                text_scalars: 8,
                normalized_scalars: 8,
                unit_edges: 0,
                value_occurrences: 8,
            },
            Cancel::new(),
        );
        let storage = StorageBudget::new(StorageClass::Builder, 1 << 16);
        (bounds, storage)
    }

    #[test]
    #[trace("FSpec-FR-478-AC-13")]
    fn malformed_conversion_carries_the_index_in_the_scanned_spelling() {
        let (bounds, storage) = resources(64);
        let text_type = TextType::new(0, 8, TextProfile::Nfkc).unwrap();
        let target = ValueType::Float(FloatType::new(
            IeeeWidth::Binary64,
            RoundingMode::NearestEven,
        ));
        for (input, normalized, scalar_index) in
            [("５e", true, 2), ("５e", false, 0), ("⑩e!", true, 3)]
        {
            let value = if normalized {
                let payload = TextPayload::construct(input, None, &bounds, &storage).unwrap();
                Value::Text(
                    admit_text(&payload, &text_type, &bounds, &storage)
                        .completed()
                        .unwrap(),
                )
            } else {
                Value::string(input, &bounds, &storage).unwrap()
            };
            assert!(matches!(
                convert_numeric_text(&value, &target, None, &bounds, &storage),
                Err(Stop::Semantic(SemanticStop::Undefined(Undefined::MalformedNumber {
                    scalar_index: actual,
                }))) if actual == scalar_index
            ));
        }
    }

    #[test]
    fn signed_zero_is_a_float_and_a_malformed_integer() {
        let (bounds, storage) = resources(64);
        let source = Value::string("-0", &bounds, &storage).unwrap();
        let float = ValueType::Float(FloatType::new(IeeeWidth::Binary64, RoundingMode::Exact));
        assert!(matches!(
            convert_numeric_text(&source, &float, None, &bounds, &storage),
            Ok((Value::Float(result), None)) if result.bits() == 0x8000_0000_0000_0000
        ));
        assert!(matches!(
            convert_numeric_text(&source, &ValueType::Integer, None, &bounds, &storage),
            Err(Stop::Semantic(SemanticStop::Undefined(
                Undefined::MalformedNumber { scalar_index: 1 }
            )))
        ));
    }

    #[test]
    #[trace("FSpec-FR-478-AC-1")]
    fn complete_integer_outside_the_checked_domain_is_refused() {
        let (bounds, storage) = resources(64);
        let target = ValueType::Int(
            IntegerInterval::construct(0_i64.into(), 9_i64.into(), &bounds, &storage).unwrap(),
        );
        let source = Value::string("10", &bounds, &storage).unwrap();
        assert!(matches!(
            convert_numeric_text(&source, &target, None, &bounds, &storage),
            Err(Stop::Semantic(SemanticStop::Refused(
                Refusal::IntegerOutOfDomain { .. }
            )))
        ));
    }

    #[test]
    fn wrong_unit_is_reached_before_constructing_the_magnitude() {
        let (bounds, storage) = resources(4);
        let unit = UnitId::declared(NodeKey::fixture(1));
        let target = ValueType::Quantity(unit.clone());
        let parse = |spelling| {
            let source = Value::string(spelling, &bounds, &storage).unwrap();
            convert_numeric_text(&source, &target, Some("m"), &bounds, &storage)
        };
        assert!(matches!(
            parse("123456 s"),
            Err(Stop::Semantic(SemanticStop::Undefined(
                Undefined::MalformedNumber { scalar_index: 7 }
            )))
        ));
        assert!(matches!(
            parse("123456 m"),
            Err(Stop::ValueLimit {
                limit: LimitKind::IntegerBits,
                ..
            })
        ));
        assert!(matches!(
            parse("3 m"),
            Ok((Value::Quantity(value), None))
                if value.unit() == &unit && value.magnitude().numerator() == &Integer::from(3_i64)
        ));
    }
}
