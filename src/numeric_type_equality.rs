// SPDX-License-Identifier: AGPL-3.0-or-later
//! Bounded, cancellable equality of retained numeric type domains (FR-381).
//!
//! Borrowed sign, bit length and limb iteration use constant auxiliary storage;
//! neither a native-size conversion nor an allocation is needed.

use crate::{Bounds, DecimalType, Integer, IntegerInterval, LimitKind, RationalDomain, Stop};
use ix_trace_rs::implements;

impl IntegerInterval {
    /// Compare this expected interval with an actual interval under the caller's finite ceiling.
    ///
    /// All four endpoints are checked before comparison. At most
    /// `2 * ceil(magnitude_bits / 32)` borrowed limb pairs are visited.
    /// This method allocates nothing and borrows the original cancellation handle.
    #[implements(
        "FR-381-AC-1",
        "FR-381-AC-2",
        "FR-381-AC-3",
        "FR-381-AC-4",
        "FR-381-AC-5"
    )]
    pub fn try_eq_bounded(&self, actual: &Self, bounds: &Bounds) -> Result<bool, Stop> {
        integer_equal(self, actual, bounds, &Unobserved)
    }
}

impl RationalDomain {
    /// Compare this expected domain with an actual domain under the caller's finite ceiling.
    ///
    /// All eight endpoints are checked before comparison. At most
    /// `4 * ceil(magnitude_bits / 32)` borrowed limb pairs are visited.
    /// This method allocates nothing and borrows the original cancellation handle.
    #[implements(
        "FR-381-AC-1",
        "FR-381-AC-2",
        "FR-381-AC-3",
        "FR-381-AC-4",
        "FR-381-AC-5"
    )]
    pub fn try_eq_bounded(&self, actual: &Self, bounds: &Bounds) -> Result<bool, Stop> {
        rational_equal(self, actual, bounds, &Unobserved)
    }
}

impl DecimalType {
    /// Compare this expected retained Decimal type with an actual type under the caller's
    /// finite magnitude ceiling.
    ///
    /// All four coefficient endpoints are checked before comparison. At most
    /// `2 * ceil(magnitude_bits / 32)` borrowed limb pairs are visited. This method
    /// allocates nothing and borrows the original cancellation handle.
    #[implements("FR-382-AC-1", "FR-382-AC-2", "FR-382-AC-3", "FR-382-AC-4")]
    pub fn try_eq_bounded(&self, actual: &Self, bounds: &Bounds) -> Result<bool, Stop> {
        decimal_equal(self, actual, bounds, &Unobserved)
    }
}

trait Observation {
    fn limb_pair(&self) {}
}

struct Unobserved;
impl Observation for Unobserved {}

fn check_endpoints(endpoints: &[&Integer], bounds: &Bounds) -> Result<(), Stop> {
    bounds.poll()?;
    for endpoint in endpoints {
        bounds.poll()?;
        bounds.check(LimitKind::IntegerBits, endpoint.magnitude_bits())?;
    }
    Ok(())
}

fn integer_equal<O: Observation>(
    expected: &IntegerInterval,
    actual: &IntegerInterval,
    bounds: &Bounds,
    observation: &O,
) -> Result<bool, Stop> {
    check_endpoints(
        &[
            expected.lower(),
            expected.upper(),
            actual.lower(),
            actual.upper(),
        ],
        bounds,
    )?;
    let equal = equal_integer(expected.lower(), actual.lower(), bounds, observation)?
        && equal_integer(expected.upper(), actual.upper(), bounds, observation)?;
    bounds.poll()?;
    Ok(equal)
}

fn rational_equal<O: Observation>(
    expected: &RationalDomain,
    actual: &RationalDomain,
    bounds: &Bounds,
    observation: &O,
) -> Result<bool, Stop> {
    check_endpoints(
        &[
            expected.numerator().lower(),
            expected.numerator().upper(),
            expected.denominator().lower(),
            expected.denominator().upper(),
            actual.numerator().lower(),
            actual.numerator().upper(),
            actual.denominator().lower(),
            actual.denominator().upper(),
        ],
        bounds,
    )?;
    let equal = equal_integer(
        expected.numerator().lower(),
        actual.numerator().lower(),
        bounds,
        observation,
    )? && equal_integer(
        expected.numerator().upper(),
        actual.numerator().upper(),
        bounds,
        observation,
    )? && equal_integer(
        expected.denominator().lower(),
        actual.denominator().lower(),
        bounds,
        observation,
    )? && equal_integer(
        expected.denominator().upper(),
        actual.denominator().upper(),
        bounds,
        observation,
    )?;
    bounds.poll()?;
    Ok(equal)
}

fn decimal_equal<O: Observation>(
    expected: &DecimalType,
    actual: &DecimalType,
    bounds: &Bounds,
    observation: &O,
) -> Result<bool, Stop> {
    check_endpoints(
        &[
            expected.lower(),
            expected.upper(),
            actual.lower(),
            actual.upper(),
        ],
        bounds,
    )?;
    let equal = equal_integer(expected.lower(), actual.lower(), bounds, observation)?
        && equal_integer(expected.upper(), actual.upper(), bounds, observation)?
        && expected.min_scale() == actual.min_scale()
        && expected.max_scale() == actual.max_scale()
        && expected.rounding() == actual.rounding();
    bounds.poll()?;
    Ok(equal)
}

fn equal_integer<O: Observation>(
    expected: &Integer,
    actual: &Integer,
    bounds: &Bounds,
    observation: &O,
) -> Result<bool, Stop> {
    bounds.poll()?;
    if expected.is_negative() != actual.is_negative() {
        return Ok(false);
    }
    let bits = expected.magnitude_bits();
    if bits != actual.magnitude_bits() {
        return Ok(false);
    }
    let mut expected_limbs = expected.magnitude_limbs();
    let mut actual_limbs = actual.magnitude_limbs();
    let mut equal = true;
    for _ in 0..bits.div_ceil(32) {
        bounds.poll()?;
        equal &= expected_limbs.next() == actual_limbs.next();
        observation.limb_pair();
    }
    Ok(equal)
}

#[cfg(test)]
mod tests {
    use core::cell::Cell;
    use core::str::FromStr;

    use super::*;
    use crate::{Cancel, CancelCause, Needed, RoundingMode, ValueLimits};
    use ix_trace_rs::trace;

    fn test_bounds(bits: u64, cancel: &Cancel) -> Bounds {
        Bounds::new(
            ValueLimits {
                integer_bits: bits,
                decimal_digits: 1024,
                scale_expansion: 1024,
                text_input_bytes: 4096,
                text_scalars: 4096,
                normalized_scalars: 4096,
                unit_edges: 128,
                value_occurrences: 128,
            },
            cancel.clone(),
        )
    }

    fn size_stop(bits: u64, needed: u64) -> Stop {
        Stop::ValueLimit {
            limit: LimitKind::IntegerBits,
            bound: bits,
            needed: Needed::Exact(needed),
        }
    }

    fn interval(lower: Integer, upper: Integer) -> IntegerInterval {
        IntegerInterval::new(lower, upper).unwrap()
    }

    fn domain(
        numerator_lower: Integer,
        numerator_upper: Integer,
        denominator_lower: Integer,
        denominator_upper: Integer,
    ) -> RationalDomain {
        RationalDomain::new(
            interval(numerator_lower, numerator_upper),
            interval(denominator_lower, denominator_upper),
        )
        .unwrap()
    }

    fn decimal(
        lower: Integer,
        upper: Integer,
        min_scale: u64,
        max_scale: u64,
        rounding: RoundingMode,
    ) -> DecimalType {
        DecimalType::new(lower, upper, min_scale, max_scale, rounding).unwrap()
    }

    #[derive(Default)]
    struct Steps(Cell<u64>);

    impl Observation for Steps {
        fn limb_pair(&self) {
            self.0.set(self.0.get() + 1);
        }
    }

    struct CancelAt<'a> {
        cancel: &'a Cancel,
        steps: Steps,
        at: u64,
        cause: CancelCause,
    }

    impl Observation for CancelAt<'_> {
        fn limb_pair(&self) {
            self.steps.limb_pair();
            if self.steps.0.get() == self.at {
                self.cancel.cancel(self.cause);
            }
        }
    }

    #[test]
    #[trace("FR-381-AC-1")]
    fn arithmetic_endpoint_equality_preserves_borrowed_domains() {
        let cancel = Cancel::new();
        let expected = interval(Integer::from(-7_i64), Integer::zero());
        let same = interval(
            Integer::from_str("-7").unwrap(),
            Integer::from_str("0").unwrap(),
        );
        let different = interval(Integer::from(-7_i64), Integer::one());
        let original = expected.clone();
        assert_eq!(
            expected.try_eq_bounded(&same, &test_bounds(3, &cancel)),
            Ok(true)
        );
        assert_eq!(
            expected.try_eq_bounded(&different, &test_bounds(3, &cancel)),
            Ok(false)
        );
        assert_eq!(expected, original);
        assert_eq!(same, original);

        let expected = domain(
            Integer::from(-7_i64),
            Integer::zero(),
            Integer::one(),
            Integer::from(7_i64),
        );
        let same = domain(
            Integer::from_str("-7").unwrap(),
            Integer::from_str("0").unwrap(),
            Integer::from_str("1").unwrap(),
            Integer::from_str("7").unwrap(),
        );
        let original = expected.clone();
        assert_eq!(
            expected.try_eq_bounded(&same, &test_bounds(3, &cancel)),
            Ok(true)
        );
        for different in [
            domain(
                Integer::from(-6_i64),
                Integer::zero(),
                Integer::one(),
                Integer::from(7_i64),
            ),
            domain(
                Integer::from(-7_i64),
                Integer::one(),
                Integer::one(),
                Integer::from(7_i64),
            ),
            domain(
                Integer::from(-7_i64),
                Integer::zero(),
                Integer::from(2_i64),
                Integer::from(7_i64),
            ),
            domain(
                Integer::from(-7_i64),
                Integer::zero(),
                Integer::one(),
                Integer::from(6_i64),
            ),
        ] {
            assert_eq!(
                expected.try_eq_bounded(&different, &test_bounds(3, &cancel)),
                Ok(false)
            );
        }
        assert_eq!(expected, original);
        assert_eq!(same, original);
    }

    #[test]
    #[trace("FR-381-AC-2")]
    fn integer_positions_accept_exact_b_and_report_first_one_over_b() {
        let cancel = Cancel::new();
        let bounds = test_bounds(8, &cancel);
        let exact = Integer::one().shifted_left(7);
        let over = Integer::one().shifted_left(8);
        let larger = Integer::one().shifted_left(9);
        let baseline = interval(exact.neg(), exact.clone());
        assert_eq!(
            baseline.try_eq_bounded(&baseline.clone(), &bounds),
            Ok(true)
        );
        for variant in [
            interval(over.neg(), exact.clone()),
            interval(exact.neg(), over.clone()),
        ] {
            assert_eq!(
                variant.try_eq_bounded(&variant, &test_bounds(9, &cancel)),
                Ok(true)
            );
            assert_eq!(
                variant.try_eq_bounded(&baseline, &bounds),
                Err(size_stop(8, 9))
            );
            assert_eq!(
                baseline.try_eq_bounded(&variant, &bounds),
                Err(size_stop(8, 9))
            );
        }
        // Distinct magnitudes make precedence observable in the direct Stop.
        let both = interval(over.neg(), larger.clone());
        let later = interval(larger.neg(), larger.clone());
        assert_eq!(both.try_eq_bounded(&later, &bounds), Err(size_stop(8, 9)));
        assert_eq!(
            baseline.try_eq_bounded(&both, &bounds),
            Err(size_stop(8, 9))
        );
        let expected_upper = interval(exact.neg(), over);
        assert_eq!(
            expected_upper.try_eq_bounded(&later, &bounds),
            Err(size_stop(8, 9))
        );
        let zero = interval(Integer::zero(), Integer::zero());
        assert_eq!(
            zero.try_eq_bounded(&zero, &test_bounds(0, &cancel)),
            Err(size_stop(0, 1))
        );
    }

    #[test]
    #[trace("FR-381-AC-2")]
    fn rational_positions_accept_exact_b_and_report_first_one_over_b() {
        let cancel = Cancel::new();
        let bounds = test_bounds(8, &cancel);
        let exact = Integer::one().shifted_left(7);
        let over = Integer::one().shifted_left(8);
        let larger = Integer::one().shifted_left(9);
        let baseline = domain(exact.neg(), exact.clone(), Integer::one(), exact.clone());
        assert_eq!(
            baseline.try_eq_bounded(&baseline.clone(), &bounds),
            Ok(true)
        );
        let exact_denominator = domain(exact.neg(), exact.clone(), exact.clone(), exact.clone());
        assert_eq!(
            exact_denominator.try_eq_bounded(&exact_denominator.clone(), &bounds),
            Ok(true)
        );
        let variants = [
            domain(over.neg(), exact.clone(), Integer::one(), exact.clone()),
            domain(exact.neg(), over.clone(), Integer::one(), exact.clone()),
            domain(exact.neg(), exact.clone(), over.clone(), over.clone()),
            domain(exact.neg(), exact.clone(), Integer::one(), over.clone()),
        ];
        for variant in &variants {
            assert_eq!(
                variant.try_eq_bounded(variant, &test_bounds(9, &cancel)),
                Ok(true)
            );
            assert_eq!(
                variant.try_eq_bounded(&baseline, &bounds),
                Err(size_stop(8, 9))
            );
            assert_eq!(
                baseline.try_eq_bounded(variant, &bounds),
                Err(size_stop(8, 9))
            );
        }
        let all_over = domain(over.neg(), larger.clone(), larger.clone(), larger.clone());
        let later = domain(larger.neg(), larger.clone(), larger.clone(), larger.clone());
        assert_eq!(
            all_over.try_eq_bounded(&later, &bounds),
            Err(size_stop(8, 9))
        );
        assert_eq!(
            baseline.try_eq_bounded(&all_over, &bounds),
            Err(size_stop(8, 9))
        );
        let numerator_first = domain(exact.neg(), over.clone(), larger.clone(), larger.clone());
        assert_eq!(
            numerator_first.try_eq_bounded(&later, &bounds),
            Err(size_stop(8, 9))
        );
        let denominator_first = domain(Integer::zero(), Integer::zero(), over, larger);
        assert_eq!(
            denominator_first.try_eq_bounded(&later, &bounds),
            Err(size_stop(8, 9))
        );
        assert_eq!(
            baseline.try_eq_bounded(&denominator_first, &bounds),
            Err(size_stop(8, 9))
        );
        let zero = domain(
            Integer::zero(),
            Integer::zero(),
            Integer::one(),
            Integer::one(),
        );
        assert_eq!(
            zero.try_eq_bounded(&zero, &test_bounds(0, &cancel)),
            Err(size_stop(0, 1))
        );
    }

    #[test]
    #[trace("FR-381-AC-3", "FR-381-AC-5")]
    fn borrowed_limb_work_and_storage_are_bounded_at_repr_boundaries() {
        for bits in [32_u64, 33, 128, 129, 257] {
            let value = Integer::one().shifted_left(bits - 1).add(&Integer::one());
            let integer = interval(value.neg(), value.clone());
            let rational = domain(value.neg(), value.clone(), value.clone(), value.clone());
            let cancel = Cancel::new();
            let steps = Steps::default();
            let mut result = None;
            let allocation = allocation_counter::measure(|| {
                result = Some(integer_equal(
                    &integer,
                    &integer,
                    &test_bounds(bits, &cancel),
                    &steps,
                ));
            });
            assert_eq!(result, Some(Ok(true)));
            assert_eq!(steps.0.get(), 2 * bits.div_ceil(32));
            assert_eq!(allocation.count_total, 0);

            let steps = Steps::default();
            let mut result = None;
            let allocation = allocation_counter::measure(|| {
                result = Some(rational_equal(
                    &rational,
                    &rational,
                    &test_bounds(bits, &cancel),
                    &steps,
                ));
            });
            assert_eq!(result, Some(Ok(true)));
            assert_eq!(steps.0.get(), 4 * bits.div_ceil(32));
            assert_eq!(allocation.count_total, 0);

            let late_integer = interval(integer.lower().clone(), value.add(&Integer::from(2_i64)));
            let late_rational = domain(
                rational.numerator().lower().clone(),
                rational.numerator().upper().clone(),
                rational.denominator().lower().clone(),
                value.add(&Integer::from(2_i64)),
            );
            let steps = Steps::default();
            assert_eq!(
                integer_equal(&integer, &late_integer, &test_bounds(bits, &cancel), &steps),
                Ok(false)
            );
            assert_eq!(steps.0.get(), 2 * bits.div_ceil(32));
            let steps = Steps::default();
            assert_eq!(
                rational_equal(
                    &rational,
                    &late_rational,
                    &test_bounds(bits, &cancel),
                    &steps
                ),
                Ok(false)
            );
            assert_eq!(steps.0.get(), 4 * bits.div_ceil(32));
        }
    }

    #[test]
    #[trace("FR-381-AC-4", "FR-381-AC-5")]
    fn original_cancel_preempts_size_and_late_comparison_then_retry_completes() {
        let value = Integer::one().shifted_left(256).add(&Integer::one());
        let integer = interval(value.neg(), value.clone());
        let rational = domain(value.neg(), value.clone(), value.clone(), value.clone());
        for cause in [CancelCause::Requested, CancelCause::Deadline] {
            let cancel = Cancel::new();
            cancel.cancel(cause);
            assert_eq!(
                integer.try_eq_bounded(&integer, &test_bounds(0, &cancel)),
                Err(Stop::Cancelled { cause })
            );
            assert_eq!(
                rational.try_eq_bounded(&rational, &test_bounds(0, &cancel)),
                Err(Stop::Cancelled { cause })
            );
            assert_eq!(
                integer.try_eq_bounded(&integer, &test_bounds(257, &cancel)),
                Err(Stop::Cancelled { cause })
            );
            assert_eq!(
                rational.try_eq_bounded(&rational, &test_bounds(257, &cancel)),
                Err(Stop::Cancelled { cause })
            );
            assert_eq!(cancel.tripped(), Some(cause));
            for (at, rational_case) in [(18, false), (36, true)] {
                let cancel = Cancel::new();
                let observer = CancelAt {
                    cancel: &cancel,
                    steps: Steps::default(),
                    at,
                    cause,
                };
                let result = if rational_case {
                    rational_equal(&rational, &rational, &test_bounds(257, &cancel), &observer)
                } else {
                    integer_equal(&integer, &integer, &test_bounds(257, &cancel), &observer)
                };
                assert_eq!(result, Err(Stop::Cancelled { cause }));
                assert_eq!(observer.steps.0.get(), at);
                assert_eq!(cancel.tripped(), Some(cause));
                let fresh = Cancel::new();
                assert_eq!(
                    integer.try_eq_bounded(&integer, &test_bounds(257, &fresh)),
                    Ok(true)
                );
                assert_eq!(
                    rational.try_eq_bounded(&rational, &test_bounds(257, &fresh)),
                    Ok(true)
                );
            }
        }
    }

    #[test]
    #[trace("FR-382-AC-1")]
    fn retained_decimal_fields_decide_equality_without_changing_borrowed_inputs() {
        let expected = decimal(
            Integer::from(-7_i64),
            Integer::from(7_i64),
            1,
            2,
            RoundingMode::Exact,
        );
        let same = decimal(
            Integer::from_str("-7").unwrap(),
            Integer::from_str("7").unwrap(),
            1,
            2,
            RoundingMode::Exact,
        );
        let expected_before = expected.clone();
        let same_before = same.clone();
        let cancel = Cancel::new();
        assert_eq!(
            expected.try_eq_bounded(&same, &test_bounds(3, &cancel)),
            Ok(true)
        );
        for actual in [
            decimal(
                Integer::from(-6_i64),
                Integer::from(7_i64),
                1,
                2,
                RoundingMode::Exact,
            ),
            decimal(
                Integer::from(-7_i64),
                Integer::from(6_i64),
                1,
                2,
                RoundingMode::Exact,
            ),
            decimal(
                Integer::from(-7_i64),
                Integer::from(7_i64),
                0,
                2,
                RoundingMode::Exact,
            ),
            decimal(
                Integer::from(-7_i64),
                Integer::from(7_i64),
                1,
                3,
                RoundingMode::Exact,
            ),
        ] {
            let actual_before = actual.clone();
            assert_eq!(
                expected.try_eq_bounded(&actual, &test_bounds(3, &cancel)),
                Ok(false)
            );
            assert_eq!(actual, actual_before);
        }
        for rounding in RoundingMode::ALL {
            let actual = decimal(Integer::from(-7_i64), Integer::from(7_i64), 1, 2, rounding);
            let actual_before = actual.clone();
            assert_eq!(
                expected.try_eq_bounded(&actual, &test_bounds(3, &cancel)),
                Ok(rounding == RoundingMode::Exact)
            );
            assert_eq!(actual, actual_before);
        }
        assert_eq!(expected, expected_before);
        assert_eq!(same, same_before);
    }

    #[test]
    #[trace("FR-382-AC-2")]
    fn decimal_endpoints_accept_exact_b_and_report_first_one_over_b() {
        let cancel = Cancel::new();
        let bounds = test_bounds(8, &cancel);
        let exact = Integer::one().shifted_left(7);
        let over = Integer::one().shifted_left(8);
        let larger = Integer::one().shifted_left(9);
        let baseline = decimal(exact.neg(), exact.clone(), 0, 2, RoundingMode::Exact);
        assert_eq!(
            baseline.try_eq_bounded(&baseline.clone(), &bounds),
            Ok(true)
        );
        for variant in [
            decimal(over.neg(), exact.clone(), 0, 2, RoundingMode::Exact),
            decimal(exact.neg(), over.clone(), 0, 2, RoundingMode::Exact),
        ] {
            assert_eq!(
                variant.try_eq_bounded(&variant, &test_bounds(9, &cancel)),
                Ok(true)
            );
            assert_eq!(
                variant.try_eq_bounded(&baseline, &bounds),
                Err(size_stop(8, 9))
            );
            assert_eq!(
                baseline.try_eq_bounded(&variant, &bounds),
                Err(size_stop(8, 9))
            );
        }
        let both = decimal(over.neg(), larger.clone(), 0, 2, RoundingMode::Exact);
        let later = decimal(larger.neg(), larger, 0, 3, RoundingMode::NearestEven);
        assert_eq!(both.try_eq_bounded(&later, &bounds), Err(size_stop(8, 9)));
        assert_eq!(
            baseline.try_eq_bounded(&both, &bounds),
            Err(size_stop(8, 9))
        );
        let expected_upper = decimal(exact.neg(), over.clone(), 0, 2, RoundingMode::Exact);
        assert_eq!(
            expected_upper.try_eq_bounded(&later, &bounds),
            Err(size_stop(8, 9))
        );
        let actual_over = decimal(exact.neg(), over, 0, 3, RoundingMode::NearestEven);
        let small_expected = decimal(
            Integer::from(-1_i64),
            Integer::one(),
            0,
            2,
            RoundingMode::Exact,
        );
        assert_eq!(
            small_expected.try_eq_bounded(&actual_over, &bounds),
            Err(size_stop(8, 9))
        );
        let zero = decimal(Integer::zero(), Integer::zero(), 0, 0, RoundingMode::Exact);
        assert_eq!(
            zero.try_eq_bounded(&zero, &test_bounds(1, &cancel)),
            Ok(true)
        );
        assert_eq!(
            zero.try_eq_bounded(&zero, &test_bounds(0, &cancel)),
            Err(size_stop(0, 1))
        );
    }

    #[test]
    #[trace("FR-382-AC-3")]
    fn decimal_borrowed_limb_work_and_storage_stay_bounded() {
        for bits in [32_u64, 33, 128, 129, 257] {
            let value = Integer::one().shifted_left(bits - 1).add(&Integer::one());
            let expected = decimal(value.neg(), value.clone(), 0, 2, RoundingMode::Exact);
            let actual = decimal(value.neg(), value.clone(), 0, 2, RoundingMode::Exact);
            let cancel = Cancel::new();
            let steps = Steps::default();
            let allocation = allocation_counter::measure(|| {
                assert_eq!(
                    decimal_equal(&expected, &actual, &test_bounds(bits, &cancel), &steps),
                    Ok(true)
                );
            });
            assert_eq!(steps.0.get(), 2 * bits.div_ceil(32));
            assert_eq!(allocation.count_total, 0);

            let late = decimal(
                value.neg(),
                value.add(&Integer::from(2_i64)),
                0,
                2,
                RoundingMode::Exact,
            );
            let steps = Steps::default();
            assert_eq!(
                decimal_equal(&expected, &late, &test_bounds(bits, &cancel), &steps),
                Ok(false)
            );
            assert_eq!(steps.0.get(), 2 * bits.div_ceil(32));
        }
    }

    #[test]
    #[trace("FR-382-AC-4")]
    fn decimal_original_cancel_preempts_size_and_late_comparison() {
        let value = Integer::one().shifted_left(256).add(&Integer::one());
        let expected = decimal(value.neg(), value, 0, 2, RoundingMode::Exact);
        for cause in [CancelCause::Requested, CancelCause::Deadline] {
            let cancelled = Cancel::new();
            cancelled.cancel(cause);
            assert_eq!(
                expected.try_eq_bounded(&expected, &test_bounds(0, &cancelled)),
                Err(Stop::Cancelled { cause })
            );
            assert_eq!(
                expected.try_eq_bounded(&expected, &test_bounds(257, &cancelled)),
                Err(Stop::Cancelled { cause })
            );
            assert_eq!(cancelled.tripped(), Some(cause));

            for at in [17, 18] {
                let cancel = Cancel::new();
                let observer = CancelAt {
                    cancel: &cancel,
                    steps: Steps::default(),
                    at,
                    cause,
                };
                assert_eq!(
                    decimal_equal(&expected, &expected, &test_bounds(257, &cancel), &observer),
                    Err(Stop::Cancelled { cause })
                );
                assert_eq!(observer.steps.0.get(), at);
                assert_eq!(cancel.tripped(), Some(cause));
            }
            assert_eq!(
                expected.try_eq_bounded(&expected, &test_bounds(257, &Cancel::new())),
                Ok(true)
            );
        }
    }
}
