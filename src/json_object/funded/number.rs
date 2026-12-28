// SPDX-License-Identifier: AGPL-3.0-or-later
//! Complete decimal ratios rounded once by the shared binary64 owner.

use super::{append, Failure, LeasedString, Parser, Result};
use crate::value_funding::NumericReservation;
use crate::{Integer, IntegerParseError, OperationError};
use ix_trace_rs::implements;

struct Decimal {
    start: usize,
    end: usize,
    negative: bool,
    fraction_digits: usize,
    significant_digits: usize,
    exponent: i128,
}

impl<'a, E> Parser<'a, '_, '_, E> {
    #[implements("FR-385-AC-8", "FR-385-AC-9", "FR-385-AC-10")]
    pub(super) fn number(&mut self) -> Result<LeasedString, E> {
        let decimal = self.decimal()?;
        self.funding.poll()?;
        let exponent = decimal
            .exponent
            .saturating_sub(decimal.fraction_digits as i128);
        let order = exponent
            .saturating_add(decimal.significant_digits as i128)
            .saturating_sub(1);
        let bits = if decimal.significant_digits == 0 || order < -324 {
            // For nonzero values of decimal order below -324, magnitude is
            // below1e-324, hence strictly below half the least subnormal2^-1075.
            self.funding.poll()?;
            u64::from(decimal.negative) << 63
        } else {
            if order > 308 {
                // Every magnitude with decimal order309 or larger overflows.
                return Err(Failure::Invalid);
            }
            let coefficient = self.coefficient(&decimal)?;
            let (numerator, denominator) = if exponent == 0 {
                (coefficient, self.funding.integer_units(1)?)
            } else {
                let power = u64::try_from(exponent.unsigned_abs()).map_err(|_| {
                    OperationError::Capacity {
                        requested: usize::MAX,
                    }
                })?;
                let ten = self.funding.integer_units(10)?;
                let scale = self.funding.power(&ten, power)?;
                if exponent < 0 {
                    (coefficient, scale)
                } else {
                    (
                        self.funding.multiply(&coefficient, &scale)?,
                        self.funding.integer_units(1)?,
                    )
                }
            };
            crate::ieee::binary64_ratio_bits_funded(
                &numerator,
                &denominator,
                decimal.negative,
                self.funding,
            )?
        };
        self.funding.poll()?;
        let value = f64::from_bits(bits);
        if !value.is_finite() {
            return Err(Failure::Invalid);
        }
        self.render(value)
    }

    #[implements("FR-385-AC-11")]
    pub(super) fn canonical_number(&mut self) -> Result<&'a str, E> {
        let at = self.at;
        self.decimal()?;
        Ok(&self.text[at..self.at])
    }

    #[implements("FR-385-AC-8", "FR-385-AC-9")]
    fn decimal(&mut self) -> Result<Decimal, E> {
        let negative = self.peek()? == Some(b'-');
        if negative {
            self.at += 1;
        }
        let start = self.at;
        let first = self.take()?;
        self.funding.poll()?;
        let mut significant_digits = match first {
            b'0' => 0,
            b'1'..=b'9' => 1,
            _ => return Err(Failure::Invalid),
        };
        if first == b'0' {
            if matches!(self.peek()?, Some(b'0'..=b'9')) {
                return Err(Failure::Invalid);
            }
        } else {
            self.decimal_digits(&mut significant_digits)?;
        }
        let fraction_digits = if self.peek()? == Some(b'.') {
            self.at += 1;
            let count = self.decimal_digits(&mut significant_digits)?;
            if count == 0 {
                return Err(Failure::Invalid);
            }
            count
        } else {
            0
        };
        let end = self.at;
        let mut exponent = 0_i128;
        if matches!(self.peek()?, Some(b'e' | b'E')) {
            self.at += 1;
            let negative_exponent = self.peek()? == Some(b'-');
            if matches!(self.peek()?, Some(b'+' | b'-')) {
                self.at += 1;
            }
            let mut digits = false;
            while let Some(digit @ b'0'..=b'9') = self.peek()? {
                self.funding.poll()?;
                self.at += 1;
                digits = true;
                // A str is bounded by isize::MAX bytes. An exponent that
                // saturates i128 cannot be cancelled by all its mantissa
                // digits, so saturation cannot change a finite boundary case.
                exponent = exponent
                    .saturating_mul(10)
                    .saturating_add(i128::from(digit - b'0'));
            }
            if !digits {
                return Err(Failure::Invalid);
            }
            self.funding.poll()?;
            if negative_exponent {
                exponent = -exponent;
            }
        }
        Ok(Decimal {
            start,
            end,
            negative,
            fraction_digits,
            significant_digits,
            exponent,
        })
    }

    #[implements("FR-385-AC-8", "FR-385-AC-9")]
    fn decimal_digits(&mut self, significant: &mut usize) -> Result<usize, E> {
        let mut count = 0;
        while let Some(digit @ b'0'..=b'9') = self.peek()? {
            self.funding.poll()?;
            self.at += 1;
            count += 1;
            if *significant != 0 || digit != b'0' {
                *significant += 1;
            }
        }
        Ok(count)
    }

    #[implements("FR-385-AC-8", "FR-385-AC-9", "FR-418-AC-13")]
    fn coefficient(&mut self, decimal: &Decimal) -> Result<Integer, E> {
        let mut digits = LeasedString::new();
        for at in decimal.start..decimal.end {
            self.funding.poll()?;
            let byte = self.text.as_bytes()[at];
            if byte == b'.' || (digits.is_empty() && byte == b'0') {
                continue;
            }
            // decimal() has already validated this ASCII digit span.
            let encoded = [byte];
            let digit = core::str::from_utf8(&encoded).expect("validated ASCII decimal digit");
            append(&mut digits, digit, self.funding)?;
        }
        let mut reservation = NumericReservation {
            funding: self.funding,
            failure: None,
        };
        match Integer::parse_reserved(&digits, &mut reservation) {
            Ok(value) => Ok(value),
            Err(IntegerParseError::NonCanonical(_)) => Err(Failure::Invalid),
            Err(IntegerParseError::Reserve(error)) => {
                reservation.finish(Err(error)).map_err(Failure::Funding)
            }
        }
    }

    #[implements("FR-385-AC-8", "FR-385-AC-9", "FR-385-AC-10")]
    fn render(&mut self, value: f64) -> Result<LeasedString, E> {
        // ryu-js1.0.3 format64 is a fixed-width leaf, not an input-text parser.
        // Bound inventory for the Cargo.lock owner (casts, fixed-width arithmetic,
        // comparisons and byte accesses each count as one primitive operation):
        //
        // buffer/mod.rs + pretty/mod.rs format64 header/classification       80
        // d2s.rs d2d setup + common.rs logarithm/power-bit arithmetic        128
        // d2s_intrinsics.rs mul_shift_all_64 + three mul_shift_64 calls       48
        // d2s.rs trailing-bit conditions and post-loop rounding              32
        // d2s.rs decimal_length17 (at most16 comparisons/branches)           32
        // pretty/mantissa.rs write_mantissa_long non-loop arithmetic/copies  64
        // pretty/exponent.rs write_exponent3 (three digits, no loop)         32
        // d2s_small_table.rs optional compute_pow5/compute_inv_pow5 path      64
        // d2s.rs terminal digit-loop tests (including the two-loop path)     32
        //
        // Digit removal divides a nonzero u64 interval by10 at each successful
        // iteration: at most20 total removals, plus two terminal tests, at64
        // operations each. A power-five test has at most28 visits (5^28 exceeds
        // u64), at8 operations each; three tests bound all branch alternatives.
        // write_mantissa's u32 loop has at most two successful four-digit chunks
        // plus its terminal test, at64 operations each. format64's zero-fill and
        // inline copy/write loops use at most21+25 slots, at4 operations each.
        // No heap allocation is performed by this rendering leaf. Its fixed
        // inline scratch is covered here; append separately admits the actual
        // initialized owned output length. Changes to the consumed kernel need
        // rechecking this inventory, including its optional small-table feature.
        const RENDER_WORK: u64 = (80 + 128 + 48 + 32 + 32 + 64 + 32 + 64 + 32)
            + 22 * 64
            + 3 * 28 * 8
            + 3 * 64
            + (21 + 25) * 4;
        self.funding.poll()?;
        let mut buffer = ryu_js::Buffer::new();
        let spelling = buffer.format_finite(value);
        let mut output = LeasedString::new();
        append(&mut output, spelling, self.funding)?;
        Ok(output)
    }
}
