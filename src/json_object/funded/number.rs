// SPDX-License-Identifier: AGPL-3.0-or-later
//! Feature-independent binary64 folding and the bounded JCS rendering leaf.

use super::{append, Failure, Parser, Result};
use alloc::string::String;
use ix_trace_rs::implements;

impl<E> Parser<'_, '_, '_, E> {
    #[implements("FR-385-AC-8", "FR-385-AC-9", "FR-385-AC-10")]
    pub(super) fn number(&mut self) -> Result<String, E> {
        let negative = self.peek()? == Some(b'-');
        if negative {
            self.at += 1;
        }
        let first = self.take()?;
        let mut significand = match first {
            b'0'..=b'9' => u64::from(first - b'0'),
            _ => return Err(Failure::Invalid),
        };
        if first == b'0' && matches!(self.peek()?, Some(b'0'..=b'9')) {
            return Err(Failure::Invalid);
        }
        let mut exponent = 0_i64;
        let mut full = false;
        if first != b'0' {
            while let Some(digit @ b'0'..=b'9') = self.peek()? {
                self.funding.work(1)?;
                self.at += 1;
                if !full {
                    match significand
                        .checked_mul(10)
                        .and_then(|value| value.checked_add(u64::from(digit - b'0')))
                    {
                        Some(value) => significand = value,
                        None => {
                            full = true;
                            exponent += 1;
                        }
                    }
                } else {
                    exponent += 1;
                }
            }
        }
        if self.peek()? == Some(b'.') {
            self.at += 1;
            full = false;
            let mut digits = false;
            while let Some(digit @ b'0'..=b'9') = self.peek()? {
                self.funding.work(1)?;
                self.at += 1;
                digits = true;
                // The original non-float_roundtrip owner keeps a u64 prefix.
                // Once a fractional fold overflows, remaining digits are visited
                // but do not change that prefix or its decimal exponent.
                if !full {
                    match significand
                        .checked_mul(10)
                        .and_then(|value| value.checked_add(u64::from(digit - b'0')))
                    {
                        Some(value) => {
                            significand = value;
                            exponent -= 1;
                        }
                        None => full = true,
                    }
                }
            }
            if !digits {
                return Err(Failure::Invalid);
            }
        }
        if matches!(self.peek()?, Some(b'e' | b'E')) {
            self.at += 1;
            let minus = self.peek()? == Some(b'-');
            if matches!(self.peek()?, Some(b'+' | b'-')) {
                self.at += 1;
            }
            let mut exp = 0_i32;
            let mut digits = false;
            let mut overflow = false;
            while let Some(digit @ b'0'..=b'9') = self.peek()? {
                self.funding.work(1)?;
                self.at += 1;
                digits = true;
                if !overflow {
                    match exp
                        .checked_mul(10)
                        .and_then(|value| value.checked_add(i32::from(digit - b'0')))
                    {
                        Some(value) => exp = value,
                        None => {
                            if !minus && significand != 0 {
                                return Err(Failure::Invalid);
                            }
                            overflow = true;
                        }
                    }
                }
            }
            if !digits {
                return Err(Failure::Invalid);
            }
            if overflow {
                significand = 0;
                exponent = 0;
            } else if minus {
                exponent = exponent.saturating_sub(i64::from(exp));
            } else {
                exponent = exponent.saturating_add(i64::from(exp));
            }
        }
        self.funding.work(1)?;
        let mut value = significand as f64;
        loop {
            self.funding.work(1)?;
            if exponent.unsigned_abs() <= 308 {
                let power = POWERS[exponent.unsigned_abs() as usize];
                self.funding.work(1)?;
                if exponent < 0 {
                    value /= power;
                } else {
                    value *= power;
                }
                break;
            }
            if value == 0.0 {
                break;
            }
            if exponent > 0 {
                return Err(Failure::Invalid);
            }
            // Preserve sequential division, including its intermediate binary64
            // rounding. powi or Rust str parsing would change this contract.
            self.funding.work(1)?;
            value /= 1e308;
            exponent += 308;
        }
        self.funding.work(1)?;
        if !value.is_finite() {
            return Err(Failure::Invalid);
        }
        self.funding.work(1)?;
        if negative {
            value = -value;
        }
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
        self.funding.work(RENDER_WORK)?;
        let mut buffer = ryu_js::Buffer::new();
        let spelling = buffer.format_finite(value);
        let mut output = String::new();
        append(&mut output, spelling, self.funding)?;
        Ok(output)
    }
}

// Compile-time decimal literals provide the same nearest binary64 powers as
// the original default numeric owner, without runtime parsing or multiplication
// chains that would change their rounding.
const POWERS: [f64; 309] = [
    1e0, 1e1, 1e2, 1e3, 1e4, 1e5, 1e6, 1e7, 1e8, 1e9, 1e10, 1e11, 1e12, 1e13, 1e14, 1e15, 1e16,
    1e17, 1e18, 1e19, 1e20, 1e21, 1e22, 1e23, 1e24, 1e25, 1e26, 1e27, 1e28, 1e29, 1e30, 1e31, 1e32,
    1e33, 1e34, 1e35, 1e36, 1e37, 1e38, 1e39, 1e40, 1e41, 1e42, 1e43, 1e44, 1e45, 1e46, 1e47, 1e48,
    1e49, 1e50, 1e51, 1e52, 1e53, 1e54, 1e55, 1e56, 1e57, 1e58, 1e59, 1e60, 1e61, 1e62, 1e63, 1e64,
    1e65, 1e66, 1e67, 1e68, 1e69, 1e70, 1e71, 1e72, 1e73, 1e74, 1e75, 1e76, 1e77, 1e78, 1e79, 1e80,
    1e81, 1e82, 1e83, 1e84, 1e85, 1e86, 1e87, 1e88, 1e89, 1e90, 1e91, 1e92, 1e93, 1e94, 1e95, 1e96,
    1e97, 1e98, 1e99, 1e100, 1e101, 1e102, 1e103, 1e104, 1e105, 1e106, 1e107, 1e108, 1e109, 1e110,
    1e111, 1e112, 1e113, 1e114, 1e115, 1e116, 1e117, 1e118, 1e119, 1e120, 1e121, 1e122, 1e123,
    1e124, 1e125, 1e126, 1e127, 1e128, 1e129, 1e130, 1e131, 1e132, 1e133, 1e134, 1e135, 1e136,
    1e137, 1e138, 1e139, 1e140, 1e141, 1e142, 1e143, 1e144, 1e145, 1e146, 1e147, 1e148, 1e149,
    1e150, 1e151, 1e152, 1e153, 1e154, 1e155, 1e156, 1e157, 1e158, 1e159, 1e160, 1e161, 1e162,
    1e163, 1e164, 1e165, 1e166, 1e167, 1e168, 1e169, 1e170, 1e171, 1e172, 1e173, 1e174, 1e175,
    1e176, 1e177, 1e178, 1e179, 1e180, 1e181, 1e182, 1e183, 1e184, 1e185, 1e186, 1e187, 1e188,
    1e189, 1e190, 1e191, 1e192, 1e193, 1e194, 1e195, 1e196, 1e197, 1e198, 1e199, 1e200, 1e201,
    1e202, 1e203, 1e204, 1e205, 1e206, 1e207, 1e208, 1e209, 1e210, 1e211, 1e212, 1e213, 1e214,
    1e215, 1e216, 1e217, 1e218, 1e219, 1e220, 1e221, 1e222, 1e223, 1e224, 1e225, 1e226, 1e227,
    1e228, 1e229, 1e230, 1e231, 1e232, 1e233, 1e234, 1e235, 1e236, 1e237, 1e238, 1e239, 1e240,
    1e241, 1e242, 1e243, 1e244, 1e245, 1e246, 1e247, 1e248, 1e249, 1e250, 1e251, 1e252, 1e253,
    1e254, 1e255, 1e256, 1e257, 1e258, 1e259, 1e260, 1e261, 1e262, 1e263, 1e264, 1e265, 1e266,
    1e267, 1e268, 1e269, 1e270, 1e271, 1e272, 1e273, 1e274, 1e275, 1e276, 1e277, 1e278, 1e279,
    1e280, 1e281, 1e282, 1e283, 1e284, 1e285, 1e286, 1e287, 1e288, 1e289, 1e290, 1e291, 1e292,
    1e293, 1e294, 1e295, 1e296, 1e297, 1e298, 1e299, 1e300, 1e301, 1e302, 1e303, 1e304, 1e305,
    1e306, 1e307, 1e308,
];
