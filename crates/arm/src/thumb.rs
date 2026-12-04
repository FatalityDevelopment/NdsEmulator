//! Thumb-state (16-bit) instructions.
//!
//! Most Thumb instructions are short forms of ARM ones with the same
//! semantics, as the ARM ARM defines them. Those are translated into their
//! ARM encoding and run by the ARM handlers, so flags, shifter edge cases
//! and misaligned-access rules exist once. While a Thumb instruction runs,
//! R15 reads as its address + 4, which the ARM handlers see unchanged.
//!
//! Executed directly, because they have no ARM twin: PC-relative loads
//! and address generation (PC is word-aligned first), SP adjustment,
//! LDMIA/STMIA (their own base-in-list rules), branches, BL/BLX pairs, SWI
//! and BKPT.
//!
//! | Bits 15–11 | Format (GBATEK numbering) |
//! |---|---|
//! | `000xx` | 1: LSL/LSR/ASR #imm; `00011`: 2: ADD/SUB |
//! | `001xx` | 3: MOV/CMP/ADD/SUB #imm8 |
//! | `01000` | 4: ALU operations; 5: hi-register ADD/CMP/MOV, BX/BLX |
//! | `01001` | 6: LDR Rd, [PC, #imm] |
//! | `0101x` | 7/8: loads and stores with a register offset |
//! | `011xx` | 9: LDR/STR(B) with an immediate offset |
//! | `1000x` | 10: LDRH/STRH with an immediate offset |
//! | `1001x` | 11: SP-relative LDR/STR |
//! | `1010x` | 12: ADD Rd, PC/SP, #imm |
//! | `1011x` | 13: ADD SP, #imm; 14: PUSH/POP; BKPT |
//! | `1100x` | 15: LDMIA/STMIA |
//! | `1101x` | 16: conditional branch; 17: SWI |
//! | `11100` | 18: B |
//! | `11101`/`11110`/`11111` | 19: BLX/BL suffix, BL prefix |
//!
//! Reference: GBATEK "THUMB Instruction Set" and its "THUMB Opcodes"
//! sections.

use crate::{Arm, Bus, Exception};

/// The "always" condition, for translated ARM encodings.
const AL: u32 = 0xE000_0000;
/// ARM data-processing S bit.
const S: u32 = 1 << 20;
/// ARM transfer bits: pre-index, add offset.
const PRE_UP: u32 = (1 << 24) | (1 << 23);

/// ARM data-processing opcodes for format 3 (MOV, CMP, ADD, SUB).
const IMM8_OPS: [u32; 4] = [0xD, 0xA, 0x4, 0x2];

fn low(op: u32, shift: u32) -> u32 {
    (op >> shift) & 7
}

impl Arm {
    /// Executes one Thumb instruction. `pc` is its address; `r[15]` is pc + 4.
    #[inline(always)]
    pub(crate) fn execute_thumb<B: Bus>(&mut self, bus: &mut B, op: u32, pc: u32) {
        crate::table::thumb::<B>(op)(self, bus, op, pc);
    }

    /// Runs a Thumb instruction. The table's entries call it with their
    /// index bits constant, which folds this decode and the translated ARM
    /// encoding's.
    #[inline(always)]
    pub(crate) fn decode_thumb<B: Bus>(&mut self, bus: &mut B, op: u32, pc: u32) {
        let (rd, rs) = (low(op, 0), low(op, 3));
        match op >> 11 {
            // Format 2: ADDS/SUBS Rd, Rs, Rn / #imm3.
            0b00011 => {
                let opcode = if op & (1 << 9) != 0 { 0x2 } else { 0x4 };
                let operand = if op & (1 << 10) != 0 { (1 << 25) | low(op, 6) } else { low(op, 6) };
                self.data_processing_op(AL | opcode << 21 | S | rs << 16 | rd << 12 | operand);
            }
            // Format 1: MOVS Rd, Rs, <shift> #imm5.
            0b00000..=0b00010 => {
                let kind = (op >> 11) & 3;
                let imm5 = (op >> 6) & 31;
                self.data_processing_op(AL | 0xD << 21 | S | rd << 12 | imm5 << 7 | kind << 5 | rs);
            }
            // Format 3: MOVS/CMP/ADDS/SUBS Rd, #imm8.
            0b00100..=0b00111 => {
                let rd = low(op, 8);
                let opcode = IMM8_OPS[((op >> 11) & 3) as usize];
                self.data_processing_op(
                    AL | 1 << 25 | opcode << 21 | S | rd << 16 | rd << 12 | (op & 0xFF),
                );
            }
            0b01000 if op & (1 << 10) == 0 => self.thumb_alu(op),
            0b01000 => self.thumb_hi_register(op, pc),
            // Format 6: LDR Rd, [PC, #imm8 * 4] with PC word-aligned.
            0b01001 => {
                let addr = (self.r[15] & !3).wrapping_add((op & 0xFF) * 4);
                self.r[low(op, 8) as usize] = bus.read32(addr);
            }
            // Format 7: STR/STRB/LDR/LDRB Rd, [Rb, Ro].
            0b01010 | 0b01011 if op & (1 << 9) == 0 => {
                let (load, byte) = ((op >> 11) & 1, (op >> 10) & 1);
                let arm = AL | 3 << 25 | PRE_UP | byte << 22 | load << 20;
                self.op_single_transfer(bus, arm | rs << 16 | rd << 12 | low(op, 6));
            }
            // Format 8: STRH/LDSB/LDRH/LDSH Rd, [Rb, Ro].
            0b01010 | 0b01011 => {
                let (load, sh) = match (op >> 10) & 3 {
                    0 => (0, 1),
                    1 => (1, 2),
                    2 => (1, 1),
                    _ => (1, 3),
                };
                let arm = AL | PRE_UP | load << 20 | 1 << 7 | sh << 5 | 1 << 4;
                self.op_halfword_transfer(bus, arm | rs << 16 | rd << 12 | low(op, 6), pc);
            }
            // Format 9: STR/LDR (offset * 4) and STRB/LDRB (offset) with #imm5.
            0b01100..=0b01111 => {
                let byte = (op >> 12) & 1;
                let offset = ((op >> 6) & 31) << if byte == 0 { 2 } else { 0 };
                let arm = AL | 1 << 26 | PRE_UP | byte << 22 | ((op >> 11) & 1) << 20;
                self.op_single_transfer(bus, arm | rs << 16 | rd << 12 | offset);
            }
            // Format 10: STRH/LDRH Rd, [Rb, #imm5 * 2].
            0b10000 | 0b10001 => {
                let offset = ((op >> 6) & 31) * 2;
                let arm = AL | PRE_UP | 1 << 22 | ((op >> 11) & 1) << 20 | 0xB << 4;
                let split = (offset >> 4) << 8 | (offset & 0xF);
                self.op_halfword_transfer(bus, arm | rs << 16 | rd << 12 | split, pc);
            }
            // Format 11: STR/LDR Rd, [SP, #imm8 * 4].
            0b10010 | 0b10011 => {
                let arm = AL | 1 << 26 | PRE_UP | ((op >> 11) & 1) << 20 | 13 << 16;
                self.op_single_transfer(bus, arm | low(op, 8) << 12 | ((op & 0xFF) * 4));
            }
            // Format 12: ADD Rd, PC/SP, #imm8 * 4 (PC word-aligned; no flags).
            0b10100 | 0b10101 => {
                let base = if op & (1 << 11) != 0 { self.r[13] } else { self.r[15] & !3 };
                self.r[low(op, 8) as usize] = base.wrapping_add((op & 0xFF) * 4);
            }
            0b10110 | 0b10111 => self.thumb_misc(bus, op, pc),
            0b11000 | 0b11001 => self.thumb_ldmia_stmia(bus, op),
            0b11010 | 0b11011 => match (op >> 8) & 0xF {
                0xE => self.undefined(pc),
                0xF => self.raise(Exception::SoftwareInterrupt, pc.wrapping_add(2)),
                cond if self.cpsr.condition(cond) => {
                    let offset = (i32::from(op as u8 as i8) * 2) as u32;
                    self.branch(self.r[15].wrapping_add(offset));
                }
                _ => {}
            },
            // Format 18: B with an 11-bit signed halfword offset.
            0b11100 => {
                let offset = (((op << 21) as i32) >> 20) as u32;
                self.branch(self.r[15].wrapping_add(offset));
            }
            // Format 19, first half: LR = PC + (offset << 12).
            0b11110 => {
                let offset = (((op << 21) as i32) >> 9) as u32;
                self.r[14] = self.r[15].wrapping_add(offset);
            }
            // Second half: BL (stay in Thumb) or BLX (ARMv5, to ARM).
            0b11111 | 0b11101 => {
                let exchange = op >> 11 == 0b11101;
                if exchange && (!self.v5() || op & 1 != 0) {
                    self.undefined(pc);
                    return;
                }
                let target = self.r[14].wrapping_add((op & 0x7FF) * 2);
                self.r[14] = pc.wrapping_add(2) | 1;
                if exchange {
                    self.branch_exchange(target & !3);
                } else {
                    self.branch(target);
                }
            }
            _ => unreachable!("op is a 16-bit value"),
        }
    }

    /// Runs a translated ARM data-processing or multiply encoding.
    #[inline(always)]
    fn data_processing_op(&mut self, arm: u32) {
        self.data_processing(arm, arm & (1 << 25) != 0);
    }

    /// Format 4: the 16 two-register ALU operations, all setting flags.
    #[inline(always)]
    fn thumb_alu(&mut self, op: u32) {
        let (rd, rs) = (low(op, 0), low(op, 3));
        // `Rd := Rd <op> Rs` as an ARM data-processing instruction.
        let dp = |opcode: u32| AL | opcode << 21 | S | rd << 16 | rd << 12 | rs;
        // `MOVS Rd, Rd, <shift> Rs`.
        let shift = |kind: u32| AL | 0xD << 21 | S | rd << 12 | rs << 8 | kind << 5 | 1 << 4 | rd;
        let arm = match (op >> 6) & 0xF {
            0x2 => shift(0),
            0x3 => shift(1),
            0x4 => shift(2),
            0x7 => shift(3),
            0x9 => AL | 1 << 25 | 0x3 << 21 | S | rs << 16 | rd << 12, // NEG = RSBS Rd, Rs, #0
            0xD => {
                // MUL: MULS Rd, Rs, Rd.
                self.op_mul(AL | S | rd << 16 | rd << 8 | 0x90 | rs);
                return;
            }
            opcode => dp(opcode),
        };
        self.data_processing_op(arm);
    }

    /// Format 5: ADD/CMP/MOV with a high register, and BX/BLX.
    #[inline(always)]
    fn thumb_hi_register(&mut self, op: u32, pc: u32) {
        let rd = low(op, 0) | (op >> 4) & 8;
        let rs = (op >> 3) & 0xF;
        match (op >> 8) & 3 {
            0 => self.data_processing_op(AL | 0x4 << 21 | rd << 16 | rd << 12 | rs),
            1 => self.data_processing_op(AL | 0xA << 21 | S | rd << 16 | rs),
            2 => self.data_processing_op(AL | 0xD << 21 | rd << 12 | rs),
            _ => {
                let target = self.r[rs as usize];
                if op & (1 << 7) != 0 {
                    if !self.v5() {
                        self.undefined(pc);
                        return;
                    }
                    self.r[14] = pc.wrapping_add(2) | 1;
                }
                self.branch_exchange(target);
            }
        }
    }

    /// Bits 15–12 = `1011`: ADD SP, PUSH, POP and (ARMv5) BKPT.
    #[inline(always)]
    fn thumb_misc<B: Bus>(&mut self, bus: &mut B, op: u32, pc: u32) {
        let list = op & 0xFF;
        match (op >> 8) & 0xF {
            // Format 13: ADD SP, #±imm7 * 4.
            0x0 => {
                let offset = (op & 0x7F) * 4;
                self.r[13] = if op & (1 << 7) != 0 {
                    self.r[13].wrapping_sub(offset)
                } else {
                    self.r[13].wrapping_add(offset)
                };
            }
            // Format 14: PUSH {list, LR?} = STMDB SP!; POP {list, PC?} = LDMIA SP!.
            0x4 | 0x5 => self.op_block_transfer(bus, AL | 0x092D_0000 | list | (op & 0x100) << 6),
            0xC | 0xD => self.op_block_transfer(bus, AL | 0x08BD_0000 | list | (op & 0x100) << 7),
            0xE if self.v5() => self.raise(Exception::PrefetchAbort, pc.wrapping_add(4)),
            _ => self.undefined(pc),
        }
    }

    /// Format 15: LDMIA/STMIA Rb!, {list}.
    ///
    /// LDMIA writes back unless Rb is in the list. STMIA with Rb in the list
    /// stores the old base if Rb is the first register (ARMv4) or always
    /// (ARMv5), otherwise the new one. An empty list moves Rb by 0x40;
    /// ARMv4 also transfers R15 (stored as the address + 6).
    fn thumb_ldmia_stmia<B: Bus>(&mut self, bus: &mut B, op: u32) {
        let rb = low(op, 8) as usize;
        let list = op & 0xFF;
        let load = op & (1 << 11) != 0;
        let mut addr = self.r[rb];
        if list == 0 {
            if !self.v5() {
                if load {
                    let target = bus.read32(addr & !3);
                    self.branch(target);
                } else {
                    bus.write32(addr & !3, self.r[15].wrapping_add(2));
                }
            }
            self.r[rb] = addr.wrapping_add(0x40);
            return;
        }
        let new_base = addr.wrapping_add(list.count_ones() * 4);
        if load {
            for i in (0..8).filter(|i| list & (1 << i) != 0) {
                self.r[i] = bus.read32(addr & !3);
                addr = addr.wrapping_add(4);
            }
            if list & (1 << rb) == 0 {
                self.r[rb] = new_base;
            }
        } else {
            let first = list.trailing_zeros() as usize == rb;
            for i in (0..8).filter(|i| list & (1 << i) != 0) {
                let value = if i == rb && !self.v5() && !first { new_base } else { self.r[i] };
                bus.write32(addr & !3, value);
                addr = addr.wrapping_add(4);
            }
            self.r[rb] = new_base;
        }
    }
}
