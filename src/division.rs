// SPDX-License-Identifier: AGPL-3.0-or-later
//! Integer division: the three `div`/`rem` laws, independent Euclidean
//! `mod`, and single-member admission (the domain applies only to the member
//! the expression exposes) with the named integer-division and
//! integer-modulus charges.
//!
//! Whether a *backend* can execute a division item at all is decided ahead of
//! and independent of evaluation; that capability negotiation is not a kernel
//! operation and is not here. [`divide`] takes the selected [`DivisionProfile`]
//! directly.

use crate::accounting::{ChargePoint, Incomplete, LimitKind, Meter, UnitsCharge};
use crate::integer::{Integer, IntegerDomain, IntegerInterval, NonZeroInteger};
use crate::outcome::{CheckedInvariantCause, Outcome, Refusal, Stop, Undefined};
use alloc::boxed::Box;
use ix_trace_rs::implements;

/// A selectable `div`/`rem` law.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum DivisionProfile {
    /// `filament.value.integer-division.truncating/v1`.
    Truncating,
    /// `filament.value.integer-division.floor/v1`.
    Floor,
    /// `filament.value.integer-division.euclidean/v1`.
    Euclidean,
}

impl DivisionProfile {
    /// Every law.
    pub const ALL: [Self; 3] = [Self::Truncating, Self::Floor, Self::Euclidean];

    /// The exact definition identity that selects this law.
    pub fn definition_identity(self) -> &'static str {
        match self {
            Self::Truncating => "filament.value.integer-division.truncating/v1",
            Self::Floor => "filament.value.integer-division.floor/v1",
            Self::Euclidean => "filament.value.integer-division.euclidean/v1",
        }
    }

    /// The unique `(q, r)` with `a = b*q + r` under this law; `b` is nonzero.
    #[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-9")]
    pub(crate) fn apply(
        self,
        dividend: &Integer,
        divisor: NonZeroInteger<'_>,
    ) -> (Integer, Integer) {
        crate::value_funding::permitting(|funding| self.apply_funded(dividend, divisor, funding))
    }

    #[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-9")]
    pub(crate) fn apply_funded<E>(
        self,
        dividend: &Integer,
        divisor: NonZeroInteger<'_>,
        funding: &mut crate::value_funding::Funding<'_, E>,
    ) -> Result<(Integer, Integer), crate::ValueFundingError<E>> {
        let (quotient, remainder) = funding.divide_floor(dividend, divisor)?;
        funding.work(1)?;
        let adjust = match self {
            Self::Floor => false,
            Self::Truncating => {
                dividend.is_negative() != divisor.get().is_negative() && !remainder.is_zero()
            }
            Self::Euclidean => remainder.is_negative(),
        };
        if adjust {
            Ok((
                funding.add(&quotient, &Integer::one())?,
                funding.subtract(&remainder, divisor.get())?,
            ))
        } else {
            Ok((quotient, remainder))
        }
    }
}

/// The one member of the `(q, r)` pair an expression exposes.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum DivisionMember {
    /// The quotient, exposed by `div`.
    Quotient,
    /// The remainder, exposed by `rem`.
    Remainder,
}

impl DivisionMember {
    fn select(self, quotient: Integer, remainder: Integer) -> Integer {
        match self {
            Self::Quotient => quotient,
            Self::Remainder => remainder,
        }
    }
}

/// Evaluate one member of `div`/`rem` under the selected law. Both members
/// are computed exactly; only the exposed `member` must be in `domain`.
#[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-9")]
pub fn divide(
    profile: DivisionProfile,
    member: DivisionMember,
    dividend: &Integer,
    divisor: &Integer,
    domain: &IntegerDomain,
    meter: &mut Meter,
) -> Outcome<Integer> {
    crate::value_funding::permitting(|funding| {
        crate::scalar_funding::finish(member_of(
            profile, member, dividend, divisor, domain, meter, funding,
        ))
    })
}

/// Evaluate `mod`: always the Euclidean remainder, independent of any
/// selected `div`/`rem` law, charged only at the four `integer-modulus.*`
/// points.
#[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-9")]
pub fn modulo(
    dividend: &Integer,
    divisor: &Integer,
    domain: &IntegerDomain,
    meter: &mut Meter,
) -> Outcome<Integer> {
    crate::value_funding::permitting(|funding| {
        crate::scalar_funding::finish(euclidean_remainder(
            dividend, divisor, domain, meter, funding,
        ))
    })
}

/// Evaluate the selected division member with original Meter and funding.
#[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-9")]
pub fn divide_with_funding<E>(
    profile: DivisionProfile,
    member: DivisionMember,
    dividend: &Integer,
    divisor: &Integer,
    domain: &IntegerDomain,
    meter: &mut Meter,
    before: &mut impl FnMut(crate::ValueFundingRequest) -> Result<(), E>,
) -> Result<Outcome<Integer>, crate::ValueFundingError<E>> {
    crate::scalar_funding::finish(member_of(
        profile,
        member,
        dividend,
        divisor,
        domain,
        meter,
        &mut crate::value_funding::Funding::new(before),
    ))
}

/// Evaluate Euclidean modulus with original Meter and funding.
#[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-9")]
pub fn modulo_with_funding<E>(
    dividend: &Integer,
    divisor: &Integer,
    domain: &IntegerDomain,
    meter: &mut Meter,
    before: &mut impl FnMut(crate::ValueFundingRequest) -> Result<(), E>,
) -> Result<Outcome<Integer>, crate::ValueFundingError<E>> {
    crate::scalar_funding::finish(euclidean_remainder(
        dividend,
        divisor,
        domain,
        meter,
        &mut crate::value_funding::Funding::new(before),
    ))
}

/// Which of the two named division charge families a step belongs to. The
/// `Integer` and native entry points charge through the same four request constructors
/// below, so the amounts and order cannot drift apart.
#[derive(Clone, Copy)]
pub(crate) enum DivisionSchedule {
    /// The `integer-division.*` points.
    Division,
    /// The `integer-modulus.*` points.
    Modulus,
}

/// `*.operands`: `max(bits(a), bits(b))` integer bits and two occurrences.
#[implements("FR-418-AC-2", "FR-418-AC-9")]
pub(crate) fn charge_operands(
    schedule: DivisionSchedule,
    bits: u64,
    meter: &mut Meter,
) -> Result<(), Incomplete> {
    meter.charge_units(operands_request(schedule, bits))
}

#[implements("FR-418-AC-2", "FR-418-AC-9")]
pub(crate) fn charge_operands_funded<E>(
    schedule: DivisionSchedule,
    bits: u64,
    meter: &mut Meter,
    funding: &mut crate::value_funding::Funding<'_, E>,
) -> Result<(), crate::scalar_funding::Failure<E>> {
    meter.charge_units_funded(operands_request(schedule, bits), funding)
}

#[implements("FR-418-AC-2", "FR-418-AC-9")]
fn operands_request(schedule: DivisionSchedule, bits: u64) -> UnitsCharge {
    let point = match schedule {
        DivisionSchedule::Division => ChargePoint::IntegerDivisionOperands,
        DivisionSchedule::Modulus => ChargePoint::IntegerModulusOperands,
    };
    UnitsCharge::two(
        point,
        (LimitKind::IntegerBits, bits),
        (LimitKind::ValueOccurrences, 2),
    )
}

/// `*.arithmetic`: the integer bits that bound both quotient and remainder.
#[implements("FR-418-AC-2", "FR-418-AC-9")]
pub(crate) fn charge_arithmetic(
    schedule: DivisionSchedule,
    bits: u64,
    meter: &mut Meter,
) -> Result<(), Incomplete> {
    meter.charge_units(arithmetic_request(schedule, bits))
}

#[implements("FR-418-AC-2", "FR-418-AC-9")]
pub(crate) fn charge_arithmetic_funded<E>(
    schedule: DivisionSchedule,
    bits: u64,
    meter: &mut Meter,
    funding: &mut crate::value_funding::Funding<'_, E>,
) -> Result<(), crate::scalar_funding::Failure<E>> {
    meter.charge_units_funded(arithmetic_request(schedule, bits), funding)
}

#[implements("FR-418-AC-2", "FR-418-AC-9")]
fn arithmetic_request(schedule: DivisionSchedule, bits: u64) -> UnitsCharge {
    let point = match schedule {
        DivisionSchedule::Division => ChargePoint::IntegerDivisionArithmetic,
        DivisionSchedule::Modulus => ChargePoint::IntegerModulusArithmetic,
    };
    UnitsCharge::one(point, LimitKind::IntegerBits, bits)
}

/// `*.domain`: one occurrence, charged before the membership decision.
#[implements("FR-418-AC-2", "FR-418-AC-9")]
pub(crate) fn charge_domain(
    schedule: DivisionSchedule,
    meter: &mut Meter,
) -> Result<(), Incomplete> {
    meter.charge_units(domain_request(schedule))
}

#[implements("FR-418-AC-2", "FR-418-AC-9")]
pub(crate) fn charge_domain_funded<E>(
    schedule: DivisionSchedule,
    meter: &mut Meter,
    funding: &mut crate::value_funding::Funding<'_, E>,
) -> Result<(), crate::scalar_funding::Failure<E>> {
    meter.charge_units_funded(domain_request(schedule), funding)
}

#[implements("FR-418-AC-2", "FR-418-AC-9")]
fn domain_request(schedule: DivisionSchedule) -> UnitsCharge {
    let point = match schedule {
        DivisionSchedule::Division => ChargePoint::IntegerDivisionDomain,
        DivisionSchedule::Modulus => ChargePoint::IntegerModulusDomain,
    };
    UnitsCharge::one(point, LimitKind::ValueOccurrences, 1)
}

/// `*.result-retain`: one result unit.
#[implements("FR-418-AC-2", "FR-418-AC-9")]
pub(crate) fn charge_result_retain(
    schedule: DivisionSchedule,
    meter: &mut Meter,
) -> Result<(), Incomplete> {
    meter.charge_units(result_retain_request(schedule))
}

#[implements("FR-418-AC-2", "FR-418-AC-9")]
pub(crate) fn charge_result_retain_funded<E>(
    schedule: DivisionSchedule,
    meter: &mut Meter,
    funding: &mut crate::value_funding::Funding<'_, E>,
) -> Result<(), crate::scalar_funding::Failure<E>> {
    meter.charge_units_funded(result_retain_request(schedule), funding)
}

#[implements("FR-418-AC-2", "FR-418-AC-9")]
fn result_retain_request(schedule: DivisionSchedule) -> UnitsCharge {
    let point = match schedule {
        DivisionSchedule::Division => ChargePoint::IntegerDivisionResultRetain,
        DivisionSchedule::Modulus => ChargePoint::IntegerModulusResultRetain,
    };
    UnitsCharge::new(point).results(1)
}

fn operand_bits(dividend: &Integer, divisor: &Integer) -> u64 {
    dividend.magnitude_bits().max(divisor.magnitude_bits())
}

/// The `integer-division.arithmetic` and `integer-modulus.arithmetic`
/// amount: `max(bits(a),bits(b))`, which bounds both quotient and
/// remainder.
fn arithmetic_bits(dividend: &Integer, divisor: &Integer) -> u64 {
    operand_bits(dividend, divisor)
}

fn admit_divisor(divisor: &Integer) -> Result<NonZeroInteger<'_>, Stop> {
    NonZeroInteger::try_from(divisor).map_err(|_| Stop::Undefined(Undefined::DivisionByZero))
}

/// The bounded consumer interval a failed membership decision was made
/// against. Only a bounded domain can refuse a member, so a mathematical
/// domain here is a checked-program invariant failure.
#[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-9")]
fn refused_interval<E>(
    domain: &IntegerDomain,
    funding: &mut crate::value_funding::Funding<'_, E>,
) -> Result<Box<IntegerInterval>, crate::scalar_funding::Failure<E>> {
    match domain {
        IntegerDomain::Bounded(interval) => {
            let target = interval.copy_funded(funding)?;
            Ok(funding.boxed(target)?)
        }
        IntegerDomain::Mathematical => Err(Stop::Refused(Refusal::CheckedInvariant {
            cause: CheckedInvariantCause::BoundedDivisionExpected,
        })
        .into()),
    }
}

/// Charge, compute and admit the exposed member. Membership is decided after
/// `integer-division.domain` and before `integer-division.result-retain`.
#[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-9")]
fn member_of<E>(
    profile: DivisionProfile,
    member: DivisionMember,
    dividend: &Integer,
    divisor: &Integer,
    domain: &IntegerDomain,
    meter: &mut Meter,
    funding: &mut crate::value_funding::Funding<'_, E>,
) -> Result<Integer, crate::scalar_funding::Failure<E>> {
    charge_operands_funded(
        DivisionSchedule::Division,
        operand_bits(dividend, divisor),
        meter,
        funding,
    )?;
    let admitted_divisor = admit_divisor(divisor)?;
    charge_arithmetic_funded(
        DivisionSchedule::Division,
        arithmetic_bits(dividend, divisor),
        meter,
        funding,
    )?;
    let (quotient, remainder) = profile.apply_funded(dividend, admitted_divisor, funding)?;
    let exposed = member.select(quotient, remainder);
    charge_domain_funded(DivisionSchedule::Division, meter, funding)?;
    if !domain.contains_funded(&exposed, funding)? {
        return Err(Stop::Refused(Refusal::DivisionOutOfDomain {
            domain: refused_interval(domain, funding)?,
            member,
        })
        .into());
    }
    charge_result_retain_funded(DivisionSchedule::Division, meter, funding)?;
    Ok(exposed)
}

#[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-9")]
fn euclidean_remainder<E>(
    dividend: &Integer,
    divisor: &Integer,
    domain: &IntegerDomain,
    meter: &mut Meter,
    funding: &mut crate::value_funding::Funding<'_, E>,
) -> Result<Integer, crate::scalar_funding::Failure<E>> {
    charge_operands_funded(
        DivisionSchedule::Modulus,
        operand_bits(dividend, divisor),
        meter,
        funding,
    )?;
    let admitted_divisor = admit_divisor(divisor)?;
    charge_arithmetic_funded(
        DivisionSchedule::Modulus,
        arithmetic_bits(dividend, divisor),
        meter,
        funding,
    )?;
    let (_, remainder) =
        DivisionProfile::Euclidean.apply_funded(dividend, admitted_divisor, funding)?;
    charge_domain_funded(DivisionSchedule::Modulus, meter, funding)?;
    if !domain.contains_funded(&remainder, funding)? {
        return Err(Stop::Refused(Refusal::ModuloOutOfDomain {
            domain: refused_interval(domain, funding)?,
        })
        .into());
    }
    charge_result_retain_funded(DivisionSchedule::Modulus, meter, funding)?;
    Ok(remainder)
}

#[cfg(test)]
mod tests {
    use ix_trace_rs::trace;

    use super::*;
    use crate::accounting::ScalarLimits;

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

    fn int(value: i64) -> Integer {
        Integer::from(value)
    }

    fn range(low: i64, high: i64) -> IntegerDomain {
        IntegerDomain::Bounded(IntegerInterval::new(int(low), int(high)).unwrap())
    }

    /// Trace: FR-369-AC-2
    #[test]
    #[trace("FR-369-AC-2", "FR-418-AC-9")]
    fn refused_interval_requires_a_bounded_domain() {
        let refused = |domain: &IntegerDomain| {
            crate::value_funding::permitting(|funding| {
                crate::scalar_funding::split(refused_interval(domain, funding))
            })
        };
        assert_eq!(
            refused(&IntegerDomain::Mathematical),
            Err(Stop::Refused(Refusal::CheckedInvariant {
                cause: CheckedInvariantCause::BoundedDivisionExpected,
            }))
        );
        let interval = IntegerInterval::new(int(0), int(1)).unwrap();
        assert_eq!(
            refused(&IntegerDomain::Bounded(interval.clone())),
            Ok(Box::new(interval))
        );
    }

    fn run(
        profile: DivisionProfile,
        member: DivisionMember,
        a: i64,
        b: i64,
        domain: &IntegerDomain,
    ) -> Outcome<Integer> {
        divide(
            profile,
            member,
            &int(a),
            &int(b),
            domain,
            &mut generous_meter(),
        )
    }

    /// dividing by zero under any law and either member is undefined, never a panic.
    ///
    /// Also QSpec FR-147-AC-2 ("Division by zero is undefined and produces
    /// no numeric value"), verified through central `QSpec-TC-192`
    /// (`agent-ix/filament-specification`): this is the kernel-level instance
    /// of that requirement.
    #[trace("QSpec-TC-192", "QSpec-FR-147-AC-2", "TC-905", "FR-357-AC-1")]
    #[test]
    fn division_by_zero_is_undefined() {
        let domain = IntegerDomain::Mathematical;
        for profile in DivisionProfile::ALL {
            for member in [DivisionMember::Quotient, DivisionMember::Remainder] {
                assert!(matches!(
                    run(profile, member, 1, 0, &domain),
                    Outcome::Undefined(Undefined::DivisionByZero)
                ));
            }
        }
    }

    /// `10 div y` over `1..=10` at `y = 5` is 2; `x rem -1` over `-10..=5` at
    /// `x = -10` is 0 even though the quotient (10) is outside that domain.
    #[trace("TC-905", "FR-357-AC-2")]
    #[test]
    fn only_the_exposed_member_must_be_in_domain() {
        for profile in DivisionProfile::ALL {
            let q = run(profile, DivisionMember::Quotient, 10, 5, &range(1, 10));
            assert_eq!(q.completed(), Some(int(2)));
            let r = run(profile, DivisionMember::Remainder, -10, -1, &range(-10, 5));
            assert_eq!(r.completed(), Some(int(0)));
        }
    }

    /// A quotient outside the domain refuses with `quotient-outside-domain`,
    /// a remainder outside refuses with `remainder-outside-domain`, under
    /// every profile.
    #[trace("TC-905", "FR-357-AC-3")]
    #[test]
    fn exposed_member_outside_domain_refuses_with_its_cause() {
        for profile in DivisionProfile::ALL {
            let Outcome::Refused(refusal) =
                run(profile, DivisionMember::Quotient, 10, 1, &range(0, 5))
            else {
                panic!("quotient 10 is outside 0..=5");
            };
            assert_eq!(refusal.code(), Some("division_out_of_domain"));
            assert_eq!(refusal.cause(), Some("quotient-outside-domain"));
            let Outcome::Refused(refusal) =
                run(profile, DivisionMember::Remainder, 9, 5, &range(0, 3))
            else {
                panic!("remainder 4 is outside 0..=3");
            };
            assert_eq!(refusal.code(), Some("division_out_of_domain"));
            assert_eq!(refusal.cause(), Some("remainder-outside-domain"));
        }
    }

    /// The three laws differ on negative operands exactly as defined, for -7
    /// and 2 (and -7 and -2 for Euclidean).
    #[trace("TC-905", "FR-357-AC-4")]
    #[test]
    fn profiles_differ_on_negative_operands() {
        let domain = IntegerDomain::Mathematical;
        let pair = |profile, a, b| {
            let q = run(profile, DivisionMember::Quotient, a, b, &domain);
            let r = run(profile, DivisionMember::Remainder, a, b, &domain);
            (q.completed().unwrap(), r.completed().unwrap())
        };
        assert_eq!(pair(DivisionProfile::Truncating, -7, 2), (int(-3), int(-1)));
        assert_eq!(pair(DivisionProfile::Floor, -7, 2), (int(-4), int(1)));
        assert_eq!(pair(DivisionProfile::Euclidean, -7, 2), (int(-4), int(1)));
        assert_eq!(pair(DivisionProfile::Truncating, -7, -2), (int(3), int(-1)));
        assert_eq!(pair(DivisionProfile::Floor, -7, -2), (int(3), int(-1)));
        assert_eq!(pair(DivisionProfile::Euclidean, -7, -2), (int(4), int(1)));
    }

    /// `i64::MIN div -1` is exact (2^63): a domain that holds it admits it. In
    /// a signed-64 domain the quotient refuses with `quotient-outside-domain`
    /// while the remainder, 0, completes.
    #[trace("TC-905", "FR-357-AC-5")]
    #[test]
    fn i64_min_divided_by_minus_one_is_exact() {
        let wide = IntegerDomain::Bounded(
            IntegerInterval::new(int(0), Integer::from(i128::from(i64::MAX) + 1)).unwrap(),
        );
        let signed_64 = range(i64::MIN, i64::MAX);
        for profile in DivisionProfile::ALL {
            let q = run(profile, DivisionMember::Quotient, i64::MIN, -1, &wide);
            assert_eq!(q.completed(), Some(Integer::from(1_i128 << 63)));
            let Outcome::Refused(refusal) =
                run(profile, DivisionMember::Quotient, i64::MIN, -1, &signed_64)
            else {
                panic!("quotient 2^63 is outside signed 64-bit");
            };
            assert_eq!(refusal.code(), Some("division_out_of_domain"));
            assert_eq!(refusal.cause(), Some("quotient-outside-domain"));
            let r = run(profile, DivisionMember::Remainder, i64::MIN, -1, &signed_64);
            assert_eq!(r.completed(), Some(int(0)));
        }
    }

    /// The admitted charge sequence is operands, arithmetic, domain, then
    /// result-retain for one result unit. A refusal never reaches
    /// result-retain, a zero divisor stops after operands, and a result limit
    /// one too small reports `integer-division.result-retain`.
    #[cfg(feature = "test-support")]
    #[trace("TC-905", "FR-357-AC-6")]
    #[test]
    fn division_charges_one_domain_occurrence_and_one_result_unit() {
        use crate::accounting::ChargePoint::{
            IntegerDivisionArithmetic as Arithmetic, IntegerDivisionDomain as Domain,
            IntegerDivisionOperands as Operands, IntegerDivisionResultRetain as Retain,
        };
        let limited = |result_units| {
            let mut limits = *generous_meter().limits();
            limits.result_units = result_units;
            Meter::new(limits)
        };
        for member in [DivisionMember::Quotient, DivisionMember::Remainder] {
            let mut meter = limited(1);
            let out = divide(
                DivisionProfile::Floor,
                member,
                &int(7),
                &int(2),
                &range(0, 9),
                &mut meter,
            );
            assert!(out.completed().is_some());
            assert_eq!(
                meter
                    .admitted_charges()
                    .iter()
                    .map(|charge| charge.point)
                    .collect::<alloc::vec::Vec<_>>(),
                [Operands, Arithmetic, Domain, Retain]
            );
            assert_eq!(meter.consumed(LimitKind::ResultUnits), 1);

            let mut meter = limited(1);
            let out = divide(
                DivisionProfile::Floor,
                member,
                &int(7),
                &int(2),
                &range(5, 5),
                &mut meter,
            );
            assert!(matches!(out, Outcome::Refused(_)));
            assert_eq!(
                meter
                    .admitted_charges()
                    .iter()
                    .map(|charge| charge.point)
                    .collect::<alloc::vec::Vec<_>>(),
                [Operands, Arithmetic, Domain]
            );
            assert_eq!(meter.consumed(LimitKind::ResultUnits), 0);

            let mut meter = limited(1);
            let out = divide(
                DivisionProfile::Floor,
                member,
                &int(7),
                &int(0),
                &range(0, 9),
                &mut meter,
            );
            assert!(matches!(out, Outcome::Undefined(_)));
            assert_eq!(
                meter
                    .admitted_charges()
                    .iter()
                    .map(|charge| charge.point)
                    .collect::<alloc::vec::Vec<_>>(),
                [Operands]
            );

            let mut meter = limited(0);
            let out = divide(
                DivisionProfile::Floor,
                member,
                &int(7),
                &int(2),
                &range(0, 9),
                &mut meter,
            );
            let Outcome::Incomplete(incomplete) = out else {
                panic!("a result limit of 0 cannot retain the member");
            };
            assert_eq!(incomplete.charge_point, Retain);
        }
    }

    /// Euclidean `mod` never returns a negative remainder for a
    /// negative dividend, unlike truncating `rem`.
    #[test]
    fn euclidean_modulo_is_nonnegative() {
        let domain = IntegerDomain::Mathematical;
        let mut meter = generous_meter();
        let dividend = Integer::zero().sub(&Integer::from(7_u64));
        let divisor = Integer::from(3_u64);
        let outcome = modulo(&dividend, &divisor, &domain, &mut meter);
        let remainder = outcome
            .completed()
            .expect("euclidean mod is total for a nonzero divisor");
        assert!(!remainder.is_negative());
    }
}
