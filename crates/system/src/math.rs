//! The ARM9's divider and square-root unit.
//!
//! | Address | Register |
//! |---|---|
//! | `0x0400_0280` | DIVCNT: bits 0–1 mode (0: 32/32, 1: 64/32, 2 and 3: 64/64), bit 14 division by zero, bit 15 busy |
//! | `0x0400_0290` | DIV_NUMER, 64-bit signed |
//! | `0x0400_0298` | DIV_DENOM, 64-bit signed |
//! | `0x0400_02A0` | DIV_RESULT, 64-bit |
//! | `0x0400_02A8` | DIVREM_RESULT, 64-bit |
//! | `0x0400_02B0` | SQRTCNT: bit 0 mode (0: 32-bit, 1: 64-bit input), bit 15 busy |
//! | `0x0400_02B4` | SQRT_RESULT, 32-bit |
//! | `0x0400_02B8` | SQRT_PARAM, 64-bit unsigned |
//!
//! Results are computed on every write, so busy always reads 0. Division by
//! zero gives remainder = numerator and quotient = ±1 with the opposite sign
//! of the numerator; in 32-bit mode the quotient's upper 32 bits are then
//! inverted, as they are for `i32::MIN / -1`.
//!
//! Reference: GBATEK "DS Maths".

/// The unit's registers.
#[derive(Clone, Debug, Default)]
pub struct Maths {
    /// DIVCNT.
    pub div_control: u16,
    /// DIV_NUMER.
    pub numerator: u64,
    /// DIV_DENOM.
    pub denominator: u64,
    /// DIV_RESULT.
    pub quotient: u64,
    /// DIVREM_RESULT.
    pub remainder: u64,
    /// SQRTCNT.
    pub sqrt_control: u16,
    /// SQRT_PARAM.
    pub sqrt_param: u64,
    /// SQRT_RESULT.
    pub sqrt_result: u32,
}

impl Maths {
    /// Recomputes the division.
    pub fn divide(&mut self) {
        let mode = self.div_control & 3;
        let denominator_zero = self.denominator == 0;
        self.div_control = (self.div_control & 3) | if denominator_zero { 0x4000 } else { 0 };
        let (quotient, remainder) = match mode {
            0 => {
                let (n, d) = (self.numerator as i32, self.denominator as i32);
                if d == 0 {
                    let q = if n < 0 { 1i64 } else { -1 };
                    ((q as u64) ^ 0xFFFF_FFFF_0000_0000, i64::from(n) as u64)
                } else if n == i32::MIN && d == -1 {
                    ((i64::from(i32::MIN) as u64) ^ 0xFFFF_FFFF_0000_0000, 0)
                } else {
                    (i64::from(n / d) as u64, i64::from(n % d) as u64)
                }
            }
            _ => {
                let n = self.numerator as i64;
                let d = if mode == 1 {
                    i64::from(self.denominator as i32)
                } else {
                    self.denominator as i64
                };
                if d == 0 {
                    (if n < 0 { 1 } else { u64::MAX }, n as u64)
                } else {
                    (n.wrapping_div(d) as u64, n.wrapping_rem(d) as u64)
                }
            }
        };
        self.quotient = quotient;
        self.remainder = remainder;
    }

    /// Recomputes the square root.
    pub fn square_root(&mut self) {
        let value = if self.sqrt_control & 1 != 0 {
            self.sqrt_param
        } else {
            self.sqrt_param & 0xFFFF_FFFF
        };
        self.sqrt_result = isqrt(value) as u32;
    }
}

/// The integer square root (floor).
#[must_use]
pub fn isqrt(value: u64) -> u64 {
    value.isqrt()
}

nds_state::fields!(Maths {
    div_control,
    numerator,
    denominator,
    quotient,
    remainder,
    sqrt_control,
    sqrt_param,
    sqrt_result,
});

#[cfg(test)]
mod tests {
    use super::Maths;

    #[test]
    fn division_modes_and_edge_cases() {
        let mut m = Maths { numerator: (-100i64) as u64, denominator: 7, ..Maths::default() };
        m.divide();
        assert_eq!(m.quotient as i64, -14);
        assert_eq!(m.remainder as i64, -2);
        m.denominator = 0;
        m.divide();
        assert_eq!(m.div_control, 0x4000);
        assert_eq!(m.quotient, 0xFFFF_FFFF_0000_0001, "32-bit: +1 with the upper half inverted");
        assert_eq!(m.remainder as i64, -100);
        m.div_control = 2;
        m.numerator = i64::MIN as u64;
        m.denominator = u64::MAX;
        m.divide();
        assert_eq!(m.quotient, i64::MIN as u64);
    }

    #[test]
    fn square_root() {
        let mut m = Maths { sqrt_param: 1_000_000, ..Maths::default() };
        m.square_root();
        assert_eq!(m.sqrt_result, 1000);
        m.sqrt_param = u64::MAX;
        m.square_root();
        assert_eq!(m.sqrt_result, 0xFFFF, "32-bit mode uses the low word");
        m.sqrt_control = 1;
        m.square_root();
        assert_eq!(m.sqrt_result, 0xFFFF_FFFF);
    }
}
