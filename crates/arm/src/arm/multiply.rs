//! Multiplies, and the ARMv5TE extras: the DSP multiplies (SMLAxy, SMLAWy,
//! SMULWy, SMLALxy, SMULxy), saturating arithmetic (QADD, QSUB, QDADD,
//! QDSUB) and CLZ.
//!
//! Flags: MULS/MLAS and the long forms set N and Z. On ARMv4 they leave C
//! with a meaningless value; we keep C unchanged, as ARMv5 defines it.
//! V is never touched. The DSP instructions only set the sticky Q flag.
//!
//! Reference: GBATEK "ARM Opcodes: Multiply and Multiply-Accumulate (MUL,
//! MLA)", "ARM Opcodes: Special ARM9 Instructions (CLZ, BKPT, LDRD, STRD)",
//! "ARM Opcodes: ... (QADD, QSUB, QDADD, QDSUB)".

use crate::{Arm, psr::bits};

/// Signed saturation to 32 bits; the bool reports whether it saturated.
fn saturate(value: i64) -> (u32, bool) {
    match i32::try_from(value) {
        Ok(v) => (v as u32, false),
        Err(_) if value < 0 => (i32::MIN as u32, true),
        Err(_) => (i32::MAX as u32, true),
    }
}

/// The low (bit clear) or high (bit set) signed halfword of `value`.
fn half(value: u32, high: bool) -> i32 {
    if high { (value as i32) >> 16 } else { i32::from(value as i16) }
}

impl Arm {
    fn reg_at(&self, op: u32, shift: u32) -> u32 {
        self.r[((op >> shift) & 0xF) as usize]
    }

    /// MUL (Rd = Rm * Rs) and MLA (Rd = Rm * Rs + Rn).
    pub(crate) fn op_mul(&mut self, op: u32) {
        let mut result = self.reg_at(op, 0).wrapping_mul(self.reg_at(op, 8));
        if op & (1 << 21) != 0 {
            result = result.wrapping_add(self.reg_at(op, 12));
        }
        self.r[((op >> 16) & 0xF) as usize] = result;
        if op & (1 << 20) != 0 {
            self.cpsr.set_nz(result);
        }
    }

    /// UMULL, UMLAL, SMULL, SMLAL: RdHi:RdLo = Rm * Rs (+ RdHi:RdLo).
    pub(crate) fn op_mull(&mut self, op: u32) {
        let (rm, rs) = (self.reg_at(op, 0), self.reg_at(op, 8));
        let (lo, hi) = (((op >> 12) & 0xF) as usize, ((op >> 16) & 0xF) as usize);
        let mut result = if op & (1 << 22) != 0 {
            (i64::from(rm as i32) * i64::from(rs as i32)) as u64
        } else {
            u64::from(rm) * u64::from(rs)
        };
        if op & (1 << 21) != 0 {
            result = result.wrapping_add((u64::from(self.r[hi]) << 32) | u64::from(self.r[lo]));
        }
        self.r[lo] = result as u32;
        self.r[hi] = (result >> 32) as u32;
        if op & (1 << 20) != 0 {
            self.cpsr.set(bits::N, result >> 63 != 0);
            self.cpsr.set(bits::Z, result == 0);
        }
    }

    /// The signed 16-bit DSP multiplies (ARMv5TE), selected by bits 22–21.
    /// x (bit 5) picks Rm's half, y (bit 6) Rs's half.
    pub(crate) fn op_dsp_multiply(&mut self, op: u32) {
        let (rm, rs) = (self.reg_at(op, 0), self.reg_at(op, 8));
        let (x, y) = (op & (1 << 5) != 0, op & (1 << 6) != 0);
        let rd = ((op >> 16) & 0xF) as usize;
        let rn = self.reg_at(op, 12);
        match (op >> 21) & 3 {
            0 => {
                // SMLAxy: Rd = Rm.x * Rs.y + Rn; Q on overflow of the add.
                let (sum, overflow) = (half(rm, x) * half(rs, y)).overflowing_add(rn as i32);
                self.r[rd] = sum as u32;
                self.set_q_if(overflow);
            }
            1 => {
                // (Rm * Rs.y) >> 16, then SMLAWy adds Rn (Q on overflow).
                let product = ((i64::from(rm as i32) * i64::from(half(rs, y))) >> 16) as i32;
                if x {
                    self.r[rd] = product as u32; // SMULWy
                } else {
                    let (sum, overflow) = product.overflowing_add(rn as i32);
                    self.r[rd] = sum as u32;
                    self.set_q_if(overflow);
                }
            }
            2 => {
                // SMLALxy: RdHi:RdLo += Rm.x * Rs.y (no flags).
                let lo = ((op >> 12) & 0xF) as usize;
                let acc = (u64::from(self.r[rd]) << 32) | u64::from(self.r[lo]);
                let result = acc.wrapping_add(i64::from(half(rm, x) * half(rs, y)) as u64);
                self.r[lo] = result as u32;
                self.r[rd] = (result >> 32) as u32;
            }
            _ => self.r[rd] = (half(rm, x) * half(rs, y)) as u32, // SMULxy
        }
    }

    /// QADD, QSUB, QDADD, QDSUB: saturating Rm ± Rn, with Rn doubled
    /// (and saturated) first for the D forms.
    pub(crate) fn op_qadd(&mut self, op: u32) {
        let rm = i64::from(self.reg_at(op, 0) as i32);
        let mut rn = i64::from(self.reg_at(op, 16) as i32);
        let mut saturated = false;
        if op & (1 << 22) != 0 {
            let (doubled, sat) = saturate(rn * 2);
            rn = i64::from(doubled as i32);
            saturated = sat;
        }
        let (result, sat) = saturate(if op & (1 << 21) != 0 { rm - rn } else { rm + rn });
        self.r[((op >> 12) & 0xF) as usize] = result;
        self.set_q_if(saturated || sat);
    }

    /// CLZ: Rd = the number of leading zero bits of Rm.
    pub(crate) fn op_clz(&mut self, op: u32) {
        self.r[((op >> 12) & 0xF) as usize] = self.reg_at(op, 0).leading_zeros();
    }

    fn set_q_if(&mut self, overflow: bool) {
        if overflow {
            self.cpsr.0 |= bits::Q;
        }
    }
}
