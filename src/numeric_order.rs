// SPDX-License-Identifier: AGPL-3.0-or-later
//! Exact numeric ordering through the shared accounting cursor.
//!
//! One entry point orders two numbers of one exact kind under the one
//! accounting. The semantic sizes ride on the first grant of each kind's
//! schedule and result retention is one result unit with no work.

// The shared accounting stop types are large, as in `numeric.rs`.
#![allow(clippy::result_large_err)]

use ix_trace_rs::implements;

use crate::accounting_v2::{Cursor, EventDescriptor, EventKind};
use crate::decimal_order::{compare_decimals_v2, DecimalOrderV2Error, DecimalOrderV2Schedule};
use crate::numeric::{
    evaluate_integer_ordering_v2, IntegerV2Error, OrderedOperands, OrderingOperator,
};
use crate::rational::RationalV2Error;
use crate::reservation::Reservation;

/// Failure while ordering two exact numbers through the shared cursor.
#[doc(hidden)]
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum OrderNumbersV2Error {
    /// The integer ordering stopped.
    Integer(IntegerV2Error),
    /// The rational ordering stopped.
    Rational(RationalV2Error),
    /// The decimal ordering stopped.
    Decimal(DecimalOrderV2Error),
}

impl From<IntegerV2Error> for OrderNumbersV2Error {
    fn from(error: IntegerV2Error) -> Self {
        Self::Integer(error)
    }
}

impl From<RationalV2Error> for OrderNumbersV2Error {
    fn from(error: RationalV2Error) -> Self {
        Self::Rational(error)
    }
}

impl From<DecimalOrderV2Error> for OrderNumbersV2Error {
    fn from(error: DecimalOrderV2Error) -> Self {
        Self::Decimal(error)
    }
}

/// Grants of an integer ordering, including its result retention: the
/// comparison blocks of `ceil((limbs(bits) + 1) / 256)` when that pass has
/// more than 256 updates, then the retention.
fn integer_grants(
    left: &crate::integer::Integer,
    right: &crate::integer::Integer,
) -> Result<(bool, u64), IntegerV2Error> {
    let bits = left.magnitude_bits().max(right.magnitude_bits());
    let updates = bits
        .div_ceil(32)
        .max(1)
        .checked_add(1)
        .ok_or(IntegerV2Error::SizeOverflow)?;
    if updates > 256 {
        Ok((true, updates.div_ceil(256) + 1))
    } else {
        Ok((false, 1))
    }
}

/// The event the cursor must be pending at before
/// [`order_numbers_v2`] orders `operands`.
#[doc(hidden)]
#[implements("FR-418-AC-2")]
pub fn order_numbers_v2_first_event(
    operands: OrderedOperands<'_>,
) -> Result<(EventKind, Option<u64>), OrderNumbersV2Error> {
    Ok(match operands {
        OrderedOperands::Integers(left, right) => {
            if integer_grants(left, right)?.0 {
                (
                    EventKind::BulkCompute(crate::accounting_v2::BulkPhase::IntegerComparison),
                    Some(0),
                )
            } else {
                (EventKind::ResultRetention, None)
            }
        }
        OrderedOperands::Rationals(left, right) => left.order_v2_schedule(right)?.first_event(),
        OrderedOperands::Decimals(left, right) => {
            DecimalOrderV2Schedule::of(left, right).first_event()
        }
    })
}

/// Order two exact numbers through the caller's one accounting cursor.
///
/// # Event stream
///
/// The cursor is pending at [`order_numbers_v2_first_event`] of `operands`.
/// Every kind pays its semantic sizes on its first grant, then work only in a
/// bulk schedule, then one result unit with no work (`R = 1`, `W = 0`).
/// Ordering adds no routine work of its own. `pending_for(n)` is called once,
/// for the descriptor of stream ordinal `n` that follows the retention.
///
/// - `Integers`: ordinary, the pending event is `ResultRetention`; bulk
///   (more than 256 comparison updates), it is
///   `BulkCompute(IntegerComparison)` block 0, followed by one grant per
///   block and the retention. Sizes: `integer_bits`.
/// - `Rationals`: the pending event is the first event of
///   [`crate::Rational::order_v2_schedule`]. Sizes: `integer_bits` and
///   `value_occurrences`.
/// - `Decimals`: the pending event is the first event of
///   [`crate::DecimalOrderV2Schedule`]. Sizes: `integer_bits`,
///   `decimal_digits`, `scale_expansion` and `value_occurrences`.
///
/// `reservation` admits the physical blocks of the rational and decimal
/// kernels; the integer kernel admits its own and ignores it.
#[doc(hidden)]
#[implements("FR-418-AC-2", "FR-418-AC-4")]
pub fn order_numbers_v2(
    operator: OrderingOperator,
    operands: OrderedOperands<'_>,
    cursor: &mut Cursor<'_>,
    mut pending_for: impl FnMut(u64) -> EventDescriptor,
    reservation: &mut (impl Reservation + ?Sized),
) -> Result<bool, OrderNumbersV2Error> {
    let ordering = match operands {
        OrderedOperands::Integers(left, right) => {
            let (_, grants) = integer_grants(left, right)?;
            let after = cursor
                .pending()
                .stream_ordinal
                .checked_add(grants)
                .ok_or(IntegerV2Error::SizeOverflow)?;
            return Ok(evaluate_integer_ordering_v2(
                operator,
                left,
                right,
                cursor,
                pending_for(after),
            )?);
        }
        OrderedOperands::Rationals(left, right) => {
            left.compare_v2(right, cursor, pending_for, reservation)?
        }
        OrderedOperands::Decimals(left, right) => {
            compare_decimals_v2(left, right, cursor, pending_for, reservation)?
        }
    };
    Ok(operator.holds(ordering))
}
