// SPDX-License-Identifier: AGPL-3.0-or-later
//! Owner-facing read-out of the native Decimal operations (FR-403 Behavior
//! 34). This file is outside the proof path: it allocates.

use super::operations::{
    evaluate, order, AdmittedNativeDecimalOperation, NativeDecimalLoss, NativeDecimalResult,
    NativeStop,
};
use super::{NativeDecimal, NativeDecimalType};
use crate::decimal::{DecimalLoss, DecimalRepresentation, DecimalResult, DecimalType};
use crate::integer::Integer;
use crate::numeric::OrderingOperator;
use crate::outcome::{Outcome, Stop, Undefined};
use crate::Bounds;

impl NativeDecimalType {
    /// Materialize the declared native target under bounded admission.
    pub fn to_decimal_type(
        &self,
        bounds: &Bounds,
        storage: &crate::StorageBudget,
    ) -> Result<DecimalType, Stop> {
        DecimalType::from_bounds(
            Integer::from(self.lower),
            Integer::from(self.upper),
            u64::from(self.min_scale),
            u64::from(self.max_scale),
            self.rounding,
            bounds,
            storage,
        )?
        .map_err(|_| {
            Stop::Semantic(crate::SemanticStop::Refused(
                crate::Refusal::CheckedInvariant {
                    cause: crate::CheckedInvariantCause::NativeIntegerCapacityBreach,
                },
            ))
        })
    }
    /// The owner's type of this declaration, outside the proof path.
    pub(crate) fn to_decimal_type_fixture(&self) -> DecimalType {
        DecimalType::from_native_components(
            self.lower,
            self.upper,
            self.min_scale,
            self.max_scale,
            self.rounding,
        )
    }
}

impl NativeDecimalLoss {
    /// Materialize the native factored loss after checking its retained dimensions.
    pub fn to_decimal_loss(
        &self,
        bounds: &Bounds,
        storage: &crate::StorageBudget,
    ) -> Result<DecimalLoss, Stop> {
        crate::value_funding::bounded(bounds, storage, |context| {
            crate::scalar_funding::split((|| {
                bounds.poll()?;
                let rounded = Integer::from(self.rounded.coefficient);
                let numerator = Integer::from(self.numerator);
                let cofactor = Integer::from(self.cofactor);
                bounds.check(
                    crate::LimitKind::IntegerBits,
                    rounded
                        .magnitude_bits()
                        .max(numerator.magnitude_bits())
                        .max(cofactor.magnitude_bits()),
                )?;
                bounds.check(
                    crate::LimitKind::DecimalDigits,
                    rounded.decimal_digits_funded(context)?,
                )?;
                bounds.check(crate::LimitKind::ScaleExpansion, self.twos.max(self.fives))?;
                Ok(DecimalLoss::from_factored(
                    (numerator, cofactor),
                    (self.twos, self.fives),
                    DecimalRepresentation::new(rounded, self.rounded.scale),
                    self.mode,
                ))
            })())
        })
    }
    /// The owner's `DecimalLoss`, equal under its `Eq` to the owner's own
    /// record for the same rounding step.
    pub(crate) fn to_decimal_loss_fixture(&self) -> DecimalLoss {
        DecimalLoss::from_factored(
            (Integer::from(self.numerator), Integer::from(self.cofactor)),
            (self.twos, self.fives),
            DecimalRepresentation::new(Integer::from(self.rounded.coefficient), self.rounded.scale),
            self.mode,
        )
    }
}

impl NativeDecimalResult {
    /// Materialize the retained decimal and optional exact loss under one live owner.
    pub fn to_decimal_result(
        &self,
        bounds: &Bounds,
        storage: &crate::StorageBudget,
    ) -> Result<DecimalResult, Stop> {
        let value = self.value.to_decimal(bounds, storage)?;
        let loss = self
            .loss
            .as_ref()
            .map(|loss| loss.to_decimal_loss(bounds, storage))
            .transpose()?;
        Ok(DecimalResult::from_parts(value, loss))
    }
    /// The owner's `DecimalResult`: the retained pair and the loss record.
    pub(crate) fn to_decimal_result_fixture(&self) -> DecimalResult {
        DecimalResult::from_parts(
            self.value.to_decimal_fixture(),
            self.loss
                .as_ref()
                .map(NativeDecimalLoss::to_decimal_loss_fixture),
        )
    }
}

/// Evaluate an admitted operation under the owner's admission schedule.
pub fn evaluate_native_decimal(
    operation: AdmittedNativeDecimalOperation,
    bounds: &Bounds,
    storage: &crate::StorageBudget,
) -> Outcome<NativeDecimalResult> {
    let ty = operation.ty;
    match evaluate(operation, bounds) {
        Ok(result) => Outcome::Completed(result),
        Err(NativeStop::Stop(stop)) => Outcome::Stopped(stop),
        Err(NativeStop::DivisionByZero) => Outcome::Stopped(Stop::Semantic(
            crate::SemanticStop::Undefined(Undefined::DivisionByZero),
        )),
        Err(NativeStop::Inexact) => Outcome::from_stop((|| {
            let target =
                crate::StorageBox::admitted(ty.to_decimal_type_fixture(), bounds, storage)?;
            Err(Stop::Semantic(crate::SemanticStop::Refused(
                crate::Refusal::InexactDecimal {
                    target: crate::InexactTarget::Decimal(target),
                },
            )))
        })()),
        Err(NativeStop::OutOfDomain) => Outcome::from_stop((|| {
            let target =
                crate::StorageBox::admitted(ty.to_decimal_type_fixture(), bounds, storage)?;
            Err(Stop::Semantic(crate::SemanticStop::Refused(
                crate::Refusal::DecimalOutOfDomain { target },
            )))
        })()),
    }
}

/// Order two carried Decimals by value under the owner's three-point
/// ordering schedule. No ordering is a capacity refusal.
pub fn order_native_decimals(
    operator: OrderingOperator,
    left: NativeDecimal,
    right: NativeDecimal,
    bounds: &Bounds,
) -> Outcome<bool> {
    Outcome::from_stop(order(operator, left, right, bounds))
}
