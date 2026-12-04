//! Data processing (the barrel shifter and the 16 ALU operations) and the
//! PSR transfers MRS and MSR.
//!
//! Reference: GBATEK "ARM Opcodes: Data Processing", "ARM Opcodes: PSR
//! Transfer (MRS, MSR)".

use crate::{
    Arm,
    psr::{Psr, bits},
};

/// Shift types in bits 6–5.
mod shift {
    pub(super) const LSL: u32 = 0;
    pub(super) const LSR: u32 = 1;
    pub(super) const ASR: u32 = 2;
}

/// Adds with carry in; returns the result, carry out and signed overflow.
#[inline(always)]
pub(crate) fn add_with_carry(a: u32, b: u32, carry: bool) -> (u32, bool, bool) {
    let wide = u64::from(a) + u64::from(b) + u64::from(carry);
    let result = wide as u32;
    let overflow = (!(a ^ b) & (a ^ result)) >> 31 != 0;
    (result, wide >> 32 != 0, overflow)
}

/// `a - b - !carry`, with ARM's carry meaning "no borrow".
#[inline(always)]
pub(crate) fn sub_with_carry(a: u32, b: u32, carry: bool) -> (u32, bool, bool) {
    add_with_carry(a, !b, carry)
}

/// Shifts by an immediate amount (0–31) with ARM's special cases for 0:
/// `LSR #0` and `ASR #0` mean 32, `ROR #0` is RRX. Returns (value, carry).
#[inline(always)]
pub(crate) fn shift_by_immediate(kind: u32, value: u32, amount: u32, carry: bool) -> (u32, bool) {
    match (kind, amount) {
        (shift::LSL, 0) => (value, carry),
        (shift::LSL, n) => (value << n, (value >> (32 - n)) & 1 != 0),
        (shift::LSR, 0) => (0, value >> 31 != 0),
        (shift::LSR, n) => (value >> n, (value >> (n - 1)) & 1 != 0),
        (shift::ASR, 0) => (((value as i32) >> 31) as u32, value >> 31 != 0),
        (shift::ASR, n) => (((value as i32) >> n) as u32, (value >> (n - 1)) & 1 != 0),
        (_, 0) => ((u32::from(carry) << 31) | (value >> 1), value & 1 != 0),
        (_, n) => (value.rotate_right(n), (value >> (n - 1)) & 1 != 0),
    }
}

/// Shifts by a register's low byte (0–255). An amount of 0 leaves value and
/// carry; amounts of 32 and more shift everything out.
#[inline(always)]
pub(crate) fn shift_by_register(kind: u32, value: u32, amount: u32, carry: bool) -> (u32, bool) {
    if amount == 0 {
        return (value, carry);
    }
    match kind {
        shift::LSL => match amount {
            1..=31 => (value << amount, (value >> (32 - amount)) & 1 != 0),
            32 => (0, value & 1 != 0),
            _ => (0, false),
        },
        shift::LSR => match amount {
            1..=31 => (value >> amount, (value >> (amount - 1)) & 1 != 0),
            32 => (0, value >> 31 != 0),
            _ => (0, false),
        },
        shift::ASR => match amount {
            1..=31 => (((value as i32) >> amount) as u32, (value >> (amount - 1)) & 1 != 0),
            _ => (((value as i32) >> 31) as u32, value >> 31 != 0),
        },
        _ => match amount & 31 {
            0 => (value, value >> 31 != 0),
            n => (value.rotate_right(n), (value >> (n - 1)) & 1 != 0),
        },
    }
}

/// The data-processing opcodes in bits 24–21.
mod opcode {
    pub(super) const AND: u32 = 0x0;
    pub(super) const EOR: u32 = 0x1;
    pub(super) const SUB: u32 = 0x2;
    pub(super) const RSB: u32 = 0x3;
    pub(super) const ADD: u32 = 0x4;
    pub(super) const ADC: u32 = 0x5;
    pub(super) const SBC: u32 = 0x6;
    pub(super) const RSC: u32 = 0x7;
    pub(super) const TST: u32 = 0x8;
    pub(super) const TEQ: u32 = 0x9;
    pub(super) const CMP: u32 = 0xA;
    pub(super) const CMN: u32 = 0xB;
    pub(super) const ORR: u32 = 0xC;
    pub(super) const MOV: u32 = 0xD;
    pub(super) const BIC: u32 = 0xE;
}

impl Arm {
    /// Reads a register as an operand while an ARM instruction executes:
    /// R15 is pc + 8, or pc + 12 when the shift amount comes from a register
    /// (the extra fetch cycle).
    #[inline(always)]
    fn operand(&self, index: usize, register_shift: bool) -> u32 {
        if index == 15 && register_shift { self.r[15].wrapping_add(4) } else { self.r[index] }
    }

    /// The shifter operand of a data-processing or single-transfer
    /// instruction with a register (bit 25 clear): `Rm, <shift>`.
    #[inline(always)]
    pub(crate) fn shifted_register(&self, op: u32) -> (u32, bool) {
        let kind = (op >> 5) & 3;
        let carry = self.cpsr.c();
        if op & (1 << 4) == 0 {
            let rm = self.r[(op & 0xF) as usize];
            shift_by_immediate(kind, rm, (op >> 7) & 31, carry)
        } else {
            let rm = self.operand((op & 0xF) as usize, true);
            let amount = self.r[((op >> 8) & 0xF) as usize] & 0xFF;
            shift_by_register(kind, rm, amount, carry)
        }
    }

    /// AND/EOR/SUB/.../MVN. `immediate` is bit 25: the operand is a rotated
    /// 8-bit immediate rather than a shifted register.
    #[inline(always)]
    pub(crate) fn data_processing(&mut self, op: u32, immediate: bool) {
        let (operand, shifter_carry) = if immediate {
            let rotate = ((op >> 8) & 0xF) * 2;
            let value = (op & 0xFF).rotate_right(rotate);
            (value, if rotate == 0 { self.cpsr.c() } else { value >> 31 != 0 })
        } else {
            self.shifted_register(op)
        };
        let register_shift = !immediate && op & (1 << 4) != 0;
        let rn = self.operand(((op >> 16) & 0xF) as usize, register_shift);
        let rd = ((op >> 12) & 0xF) as usize;
        let set_flags = op & (1 << 20) != 0;
        let carry = self.cpsr.c();

        // (result, Some((carry, overflow)) for arithmetic, None for logic)
        let (result, arith) = match (op >> 21) & 0xF {
            opcode::AND | opcode::TST => (rn & operand, None),
            opcode::EOR | opcode::TEQ => (rn ^ operand, None),
            opcode::SUB | opcode::CMP => split(sub_with_carry(rn, operand, true)),
            opcode::RSB => split(sub_with_carry(operand, rn, true)),
            opcode::ADD | opcode::CMN => split(add_with_carry(rn, operand, false)),
            opcode::ADC => split(add_with_carry(rn, operand, carry)),
            opcode::SBC => split(sub_with_carry(rn, operand, carry)),
            opcode::RSC => split(sub_with_carry(operand, rn, carry)),
            opcode::ORR => (rn | operand, None),
            opcode::MOV => (operand, None),
            opcode::BIC => (rn & !operand, None),
            _ => (!operand, None),
        };
        let compare = (op >> 23) & 3 == 2;

        if set_flags {
            if rd == 15 && !compare {
                // `MOVS pc, lr` and friends: return from an exception.
                self.restore_cpsr();
            } else {
                match arith {
                    Some((c, v)) => self.cpsr.set_nzcv(result, c, v),
                    None => self.cpsr.set_nzc(result, shifter_carry),
                }
            }
        }
        if !compare {
            self.write_result(rd, result, false);
        }
    }

    /// MRS: copies CPSR (R = 0) or the current SPSR (R = 1) to Rd.
    pub(crate) fn op_mrs(&mut self, op: u32) {
        let value = if op & (1 << 22) != 0 {
            // Without an SPSR the result is unpredictable; read the CPSR.
            self.spsr().unwrap_or(self.cpsr).0
        } else {
            self.cpsr.0
        };
        self.r[((op >> 12) & 0xF) as usize] = value;
    }

    /// MSR: writes the bytes of CPSR or SPSR selected by the field mask
    /// (bits 19–16: flags, status, extension, control) from a register or a
    /// rotated immediate. User mode may only change the flags, and MSR never
    /// changes the T bit.
    pub(crate) fn op_msr(&mut self, op: u32) {
        let value = if op & (1 << 25) != 0 {
            (op & 0xFF).rotate_right(((op >> 8) & 0xF) * 2)
        } else {
            self.r[(op & 0xF) as usize]
        };
        let mut mask = 0;
        for byte in 0..4 {
            if op & (1 << (16 + byte)) != 0 {
                mask |= 0xFF << (byte * 8);
            }
        }
        // Bits that exist: NZCV (and Q on ARMv5), I, F, T, mode.
        let flags = if self.v5() { 0xF800_0000 } else { 0xF000_0000 };
        mask &= flags | 0xFF;
        if op & (1 << 22) != 0 {
            if let Some(spsr) = self.spsr() {
                self.set_spsr((spsr.0 & !mask) | (value & mask));
            }
            return;
        }
        if Psr::mode(self.cpsr) == Some(crate::Mode::User) {
            mask &= flags;
        }
        mask &= !bits::T;
        self.set_cpsr((self.cpsr.0 & !mask) | (value & mask));
    }
}

fn split((result, carry, overflow): (u32, bool, bool)) -> (u32, Option<(bool, bool)>) {
    (result, Some((carry, overflow)))
}
