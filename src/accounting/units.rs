// SPDX-License-Identifier: AGPL-3.0-or-later
//! Fixed native requests for the common charge path. Exceptional exact amounts
//! and unrestricted request collections remain behind the public Charge adapter.

use super::*;
use ix_trace_rs::implements;

#[cfg(verus_keep_ghost)]
use vstd::prelude::{verus, verus_spec, verus_verify};

/// Pairs of the single-pair plan of two single-occurrence values.
const PLAN_PAIRS: u64 = 1;
/// Work units `equality.plan` requires to remain: its own, the pairs and the retain.
const PLAN_RESERVATION: u64 = PLAN_PAIRS + 2;

#[cfg_attr(verus_keep_ghost, verus_verify)]
#[derive(Clone, Copy)]
pub(crate) struct UnitsCharge {
    pub(super) point: ChargePoint,
    pub(super) first: Option<(LimitKind, u64)>,
    pub(super) second: Option<(LimitKind, u64)>,
    pub(super) work: u64,
    pub(super) results: u64,
}

#[cfg(verus_keep_ghost)]
verus! {

/// The request with these parts, for specifications.
pub closed spec fn units(
    point: ChargePoint,
    first: Option<(LimitKind, u64)>,
    second: Option<(LimitKind, u64)>,
    work: u64,
    results: u64,
) -> UnitsCharge {
    UnitsCharge { point, first, second, work, results }
}

/// `charge` with its result units replaced.
pub closed spec fn with_results(charge: UnitsCharge, amount: u64) -> UnitsCharge {
    UnitsCharge { results: amount, ..charge }
}

pub proof fn lemma_with_results(
    point: ChargePoint,
    first: Option<(LimitKind, u64)>,
    second: Option<(LimitKind, u64)>,
    work: u64,
    results: u64,
    amount: u64,
)
    ensures
        with_results(units(point, first, second, work, results), amount) == units(
            point,
            first,
            second,
            work,
            amount,
        ),
{
}

} // verus!
#[cfg_attr(verus_keep_ghost, verus_verify)]
impl UnitsCharge {
    #[cfg_attr(verus_keep_ghost, verus_spec(r => ensures r == units(point, None, None, 1, 0)))]
    pub(crate) fn new(point: ChargePoint) -> Self {
        Self {
            point,
            first: None,
            second: None,
            work: 1,
            results: 0,
        }
    }

    #[cfg_attr(verus_keep_ghost, verus_spec(r => ensures r == units(point, Some((kind, amount)), None, 1, 0)))]
    pub(crate) fn one(point: ChargePoint, kind: LimitKind, amount: u64) -> Self {
        Self {
            first: Some((kind, amount)),
            ..Self::new(point)
        }
    }

    #[cfg_attr(verus_keep_ghost, verus_spec(r => ensures r == units(point, Some(first), Some(second), 1, 0)))]
    pub(crate) fn two(
        point: ChargePoint,
        first: (LimitKind, u64),
        second: (LimitKind, u64),
    ) -> Self {
        Self {
            first: Some(first),
            second: Some(second),
            ..Self::new(point)
        }
    }

    /// The `equality.plan-form` request of a pair of single-occurrence values.
    #[cfg_attr(verus_keep_ghost, verus_verify(external))]
    pub(crate) fn equality_plan_form() -> Self {
        Self::one(
            ChargePoint::EqualityPlanForm,
            LimitKind::ValueOccurrences,
            1,
        )
        .work(2)
    }

    /// The `equality.pair` request of a one-pair plan.
    #[cfg_attr(verus_keep_ghost, verus_verify(external))]
    pub(crate) fn equality_pair() -> Self {
        Self::new(ChargePoint::EqualityPair)
    }

    /// The `equality.result-retain` request.
    #[cfg_attr(verus_keep_ghost, verus_verify(external))]
    pub(crate) fn equality_result_retain() -> Self {
        Self::new(ChargePoint::EqualityResultRetain).results(1)
    }

    #[cfg_attr(verus_keep_ghost, verus_verify(external))]
    pub(crate) fn work(mut self, amount: u64) -> Self {
        self.work = amount;
        self
    }

    #[cfg_attr(verus_keep_ghost, verus_spec(r => ensures r == with_results(self, amount)))]
    pub(crate) fn results(mut self, amount: u64) -> Self {
        self.results = amount;
        self
    }

    #[cfg_attr(verus_keep_ghost, verus_verify(external))]
    pub(super) fn from_charge(charge: &Charge) -> Option<Self> {
        match &charge.storage {
            ChargeStorage::Common(common) => Some(Self {
                point: charge.point,
                first: common.sizes.first,
                second: common.sizes.second,
                work: common.work_units,
                results: common.result_units,
            }),
            ChargeStorage::General(_) => None,
        }
    }
}

impl Meter {
    #[implements("FR-418-AC-2", "FR-418-AC-9", "FR-421-AC-2")]
    pub(crate) fn charge_units(&mut self, charge: UnitsCharge) -> Result<(), Incomplete> {
        #[cfg(not(feature = "test-support"))]
        if self.charge_capture.is_none() {
            #[cfg(feature = "meter-profile")]
            let profile_started = self.profile_charge_start();
            let result = self.charge_units_inner(charge);
            #[cfg(feature = "meter-profile")]
            self.profile_charge_finish(profile_started);
            return result;
        }
        permitting(|funding| Meter::incomplete_only(self.charge_units_funded(charge, funding)))
    }

    #[implements("FR-418-AC-2", "FR-418-AC-9", "FR-421-AC-2")]
    pub(crate) fn charge_units_funded<E>(
        &mut self,
        charge: UnitsCharge,
        funding: &mut Funding<'_, E>,
    ) -> Result<(), Failure<E>> {
        let native = Charge {
            point: charge.point,
            storage: ChargeStorage::Common(CommonCharge {
                sizes: CommonRequests {
                    first: charge.first,
                    second: charge.second,
                },
                work_units: charge.work,
                result_units: charge.results,
            }),
        };
        self.charge_funded(native, funding)
    }

    #[implements("FR-418-AC-2", "FR-418-AC-9")]
    pub(super) fn charge_units_inner(&mut self, charge: UnitsCharge) -> Result<(), Incomplete> {
        let point = charge.point;
        if let Some(consumed) = self.injected_denial(point) {
            return Err(Incomplete {
                limit_kind: LimitKind::WorkUnits,
                limit: consumed,
                consumed,
                next_charge: Integer::from(charge.work),
                charge_point: point,
            });
        }
        self.with_work_scope(|meter| meter.charge_units_checked(charge))
    }

    fn charge_units_checked(&mut self, charge: UnitsCharge) -> Result<(), Incomplete> {
        let point = charge.point;
        let mut sizes = [None; LimitKind::COUNT];
        let mut first_fail: Option<(LimitKind, u64)> = None;
        #[cfg(feature = "test-support")]
        let mut record = AdmittedCharge::new(point);
        let mut observe = |request: Option<(LimitKind, u64)>| {
            if let Some((kind, amount)) = request {
                if amount <= kind.limit(&self.counters.limits) {
                    let slot = &mut sizes[kind.index()];
                    *slot = Some(slot.map_or(amount, |previous: u64| previous.max(amount)));
                    #[cfg(feature = "test-support")]
                    record.observe(kind, amount);
                } else if first_fail.is_none_or(|(first_kind, _)| kind.index() < first_kind.index())
                {
                    first_fail = Some((kind, amount));
                }
            }
        };
        observe(charge.first);
        observe(charge.second);
        if let Some((kind, amount)) = first_fail {
            return Err(self.incomplete(kind, Integer::from(amount), point));
        }
        let cumulative = |kind: LimitKind, addition: u64| {
            self.counters.consumed[kind.index()]
                .checked_add(addition)
                .filter(|total| *total <= kind.limit(&self.counters.limits))
                .ok_or_else(|| self.incomplete(kind, Integer::from(addition), point))
        };
        let work = cumulative(LimitKind::WorkUnits, charge.work)?;
        let results = cumulative(LimitKind::ResultUnits, charge.results)?;
        self.commit_charge(
            point,
            sizes,
            work,
            results,
            self.counters.consumed[LimitKind::ProjectionBytes.index()],
            #[cfg(feature = "test-support")]
            record,
        );
        Ok(())
    }

    /// The `equality.plan` charge of a plan with exactly one pair, in `u64`
    /// arithmetic: the same denial, reservation, size and consumption as
    /// [`Meter::charge_plan`] with `pairs = 1`, which needs 3 remaining work
    /// units and 1 remaining result unit and consumes one work unit.
    #[implements("FR-418-AC-2", "FR-418-AC-9", "FR-421-AC-2")]
    pub(crate) fn charge_plan_one_pair(&mut self) -> Result<(), Incomplete> {
        permitting(|funding| Meter::incomplete_only(self.charge_plan_one_pair_funded(funding)))
    }

    #[implements("FR-418-AC-2", "FR-418-AC-9", "FR-421-AC-2")]
    pub(crate) fn charge_plan_one_pair_funded<E>(
        &mut self,
        funding: &mut Funding<'_, E>,
    ) -> Result<(), Failure<E>> {
        #[cfg(feature = "meter-profile")]
        let profile_started = self.profile_charge_start();
        let result = (|| {
            funding.work(1)?;
            let request = self.capture_plan_funded(&Integer::from(PLAN_PAIRS), funding)?;
            let result = self.charge_plan_one_pair_inner();
            self.record_capture(request, result.is_ok());
            self.flush_log_funded(funding)?;
            result.map_err(Into::into)
        })();
        #[cfg(feature = "meter-profile")]
        self.profile_charge_finish(profile_started);
        result
    }

    fn charge_plan_one_pair_inner(&mut self) -> Result<(), Incomplete> {
        let point = ChargePoint::EqualityPlan;
        if let Some(consumed) = self.injected_denial(point) {
            return Err(Incomplete {
                limit_kind: LimitKind::WorkUnits,
                limit: consumed,
                consumed,
                next_charge: Integer::from(PLAN_RESERVATION),
                charge_point: point,
            });
        }
        self.with_work_scope(Self::charge_plan_one_pair_checked)
    }

    fn charge_plan_one_pair_checked(&mut self) -> Result<(), Incomplete> {
        let point = ChargePoint::EqualityPlan;
        let kind = LimitKind::ValueOccurrences;
        if PLAN_PAIRS > kind.limit(&self.counters.limits) {
            return Err(self.incomplete(kind, Integer::from(PLAN_PAIRS), point));
        }
        let remaining = |kind: LimitKind| {
            kind.limit(&self.counters.limits)
                .saturating_sub(self.counters.consumed[kind.index()])
        };
        if PLAN_RESERVATION > remaining(LimitKind::WorkUnits) {
            return Err(self.incomplete(
                LimitKind::WorkUnits,
                Integer::from(PLAN_RESERVATION),
                point,
            ));
        }
        if remaining(LimitKind::ResultUnits) < 1 {
            return Err(self.incomplete(LimitKind::ResultUnits, Integer::one(), point));
        }
        let mut sizes = [None; LimitKind::COUNT];
        sizes[kind.index()] = Some(PLAN_PAIRS);
        self.capture_charge(
            &sizes,
            self.counters.consumed[LimitKind::WorkUnits.index()] + 1,
            self.counters.consumed[LimitKind::ResultUnits.index()],
            self.counters.consumed[LimitKind::ProjectionBytes.index()],
        );
        let slot = &mut self.counters.consumed[kind.index()];
        *slot = (*slot).max(PLAN_PAIRS);
        let work = &mut self.counters.consumed[LimitKind::WorkUnits.index()];
        *work += 1;
        self.admit(
            point,
            #[cfg(feature = "test-support")]
            AdmittedCharge {
                value_occurrences: Some(PLAN_PAIRS),
                ..AdmittedCharge::new(point)
            },
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use core::num::NonZeroU64;

    use ix_trace_rs::trace;

    use super::*;

    fn limits(work: u64, results: u64, occurrences: u64) -> ScalarLimits {
        ScalarLimits {
            integer_bits: u64::MAX,
            decimal_digits: u64::MAX,
            scale_expansion: u64::MAX,
            text_input_bytes: u64::MAX,
            text_scalars: u64::MAX,
            normalized_scalars: u64::MAX,
            unit_edges: u64::MAX,
            value_occurrences: occurrences,
            work_units: work,
            result_units: results,
            projection_bytes: u64::MAX,
        }
    }

    type Observed = (Result<(), Incomplete>, Vec<u64>, u64, Vec<ChargeEvent>);

    fn observe(mut meter: Meter, f: impl Fn(&mut Meter) -> Result<(), Incomplete>) -> Observed {
        meter.enable_charge_capture(8, 16);
        let result = f(&mut meter);
        let counters = LimitKind::ALL.iter().map(|k| meter.consumed(*k)).collect();
        let events = match meter.disable_charge_capture() {
            Some(Ok(capture)) => capture.events().to_vec(),
            _ => panic!("capture missing or truncated"),
        };
        (result, counters, meter.admission_count(), events)
    }

    #[trace("TC-944", "FR-397-AC-6")]
    #[test]
    fn the_equality_schedule_requests_are_native_common_charges() {
        // Each request the equality schedule makes (the constructors it calls) equals a `Common` (all-`u64`)
        // `Charge`, never the `General` arbitrary-precision storage.
        let plan_form = Charge::new(ChargePoint::EqualityPlanForm)
            .exact_size(LimitKind::ValueOccurrences, Integer::one())
            .work(Integer::from(2_u64));
        let pair = Charge::new(ChargePoint::EqualityPair);
        let retain = Charge::new(ChargePoint::EqualityResultRetain).results(1);
        for (charge, native) in [
            (plan_form, UnitsCharge::equality_plan_form()),
            (pair, UnitsCharge::equality_pair()),
            (retain, UnitsCharge::equality_result_retain()),
        ] {
            let common = UnitsCharge::from_charge(&charge).expect("common storage");
            assert_eq!(common.point, native.point);
            assert_eq!(common.first, native.first);
            assert_eq!(common.second, native.second);
            assert_eq!(common.work, native.work);
            assert_eq!(common.results, native.results);
        }
    }

    #[trace("TC-944", "FR-397-AC-7")]
    #[test]
    fn one_pair_plan_in_u64_equals_the_integer_plan_charge() {
        for work in 0..=5 {
            for results in 0..=2 {
                for occurrences in 0..=2 {
                    let l = limits(work, results, occurrences);
                    assert_eq!(
                        observe(Meter::new(l), Meter::charge_plan_one_pair),
                        observe(Meter::new(l), |m| m.charge_plan(&Integer::one())),
                        "{work} {results} {occurrences}"
                    );
                }
            }
        }
        let denial = InjectedDenial {
            point: ChargePoint::EqualityPlan,
            occurrence: NonZeroU64::MIN,
        };
        let build = || Meter::new(limits(9, 9, 9)).with_injected_denial(denial);
        assert_eq!(
            observe(build(), Meter::charge_plan_one_pair),
            observe(build(), |m| m.charge_plan(&Integer::one()))
        );
    }
}
