//! ARM-state (32-bit) instructions: decode and the simple handlers.
//!
//! Decoding goes by bits 27–25 and then by the fixed bits that set the
//! miscellaneous encodings (BX, multiplies, halfword transfers, PSR
//! transfers, the ARMv5 DSP instructions) apart from data processing.
//!
//! Reference: GBATEK "ARM Opcodes" (and its subsections); ARM Architecture
//! Reference Manual, "The ARM Instruction Set".

mod alu;
mod multiply;
mod transfer;

use crate::{Arm, ArmError, Bus, Exception};

/// Sign-extends the 24-bit branch offset and scales it to bytes.
fn branch_offset(op: u32) -> u32 {
    (((op << 8) as i32) >> 6) as u32
}

impl Arm {
    /// Executes one ARM instruction. `pc` is its address; `r[15]` is pc + 8.
    pub(crate) fn execute_arm<B: Bus>(
        &mut self,
        bus: &mut B,
        op: u32,
        pc: u32,
    ) -> Result<(), ArmError> {
        let cond = op >> 28;
        if cond == 0xF {
            return self.unconditional(op, pc);
        }
        if !self.cpsr.condition(cond) {
            return Ok(());
        }
        match (op >> 25) & 7 {
            0b000 => self.group_000(bus, op, pc),
            0b001 => {
                if op & 0x01B0_0000 == 0x0120_0000 {
                    self.op_msr(op);
                } else if op & 0x0190_0000 == 0x0100_0000 {
                    // TST/TEQ/CMP/CMN without S: the undefined MOVT/MOVW
                    // space on later cores.
                    self.undefined(pc);
                } else {
                    self.data_processing(op, true);
                }
                Ok(())
            }
            0b010 | 0b011 => {
                if op & 0x0200_0010 == 0x0200_0010 {
                    // Register offset with bit 4 set: architecturally undefined.
                    self.undefined(pc);
                } else {
                    self.op_single_transfer(bus, op);
                }
                Ok(())
            }
            0b100 => {
                self.op_block_transfer(bus, op);
                Ok(())
            }
            0b101 => {
                if op & (1 << 24) != 0 {
                    self.r[14] = pc.wrapping_add(4);
                }
                self.branch(self.r[15].wrapping_add(branch_offset(op)));
                Ok(())
            }
            0b110 => self.coprocessor(op, pc, "coprocessor data transfer (LDC/STC)"),
            _ => {
                if op & (1 << 24) != 0 {
                    self.raise(Exception::SoftwareInterrupt, pc.wrapping_add(4));
                    Ok(())
                } else if op & (1 << 4) != 0 {
                    self.coprocessor(op, pc, "coprocessor register transfer (MRC/MCR)")
                } else {
                    self.coprocessor(op, pc, "coprocessor data operation (CDP)")
                }
            }
        }
    }

    /// Condition `0b1111`: never executes on ARMv4. ARMv5 uses the space for
    /// BLX with an immediate offset and PLD; everything else is undefined.
    fn unconditional(&mut self, op: u32, pc: u32) -> Result<(), ArmError> {
        if !self.v5() {
            return Ok(());
        }
        if op & 0x0E00_0000 == 0x0A00_0000 {
            // BLX imm: H (bit 24) adds a halfword; always switches to Thumb.
            self.r[14] = pc.wrapping_add(4);
            let target = self.r[15].wrapping_add(branch_offset(op)) | ((op >> 23) & 2);
            self.branch_exchange(target | 1);
        } else if op & 0x0D70_F000 == 0x0550_F000 {
            // PLD: a cache hint; the DS has no observable effect.
        } else {
            self.undefined(pc);
        }
        Ok(())
    }

    /// Bits 27–25 = 000: data processing with a register operand and the
    /// miscellaneous encodings that hide in it.
    fn group_000<B: Bus>(&mut self, bus: &mut B, op: u32, pc: u32) -> Result<(), ArmError> {
        let v5 = self.v5();
        if op & 0x90 == 0x90 {
            // Bits 7 and 4 set: multiplies, SWP and halfword transfers.
            match (op >> 5) & 3 {
                0 if op & 0x0FC0_0000 == 0 => self.op_mul(op),
                0 if op & 0x0F80_0000 == 0x0080_0000 => self.op_mull(op),
                0 if op & 0x0FB0_0F00 == 0x0100_0000 => self.op_swp(bus, op),
                0 => self.undefined(pc),
                _ => self.op_halfword_transfer(bus, op, pc),
            }
            return Ok(());
        }
        if op & 0x0190_0000 != 0x0100_0000 {
            self.data_processing(op, false);
            return Ok(());
        }
        // TST/TEQ/CMP/CMN without S: PSR transfers, BX and ARMv5 extras.
        match op & 0x0060_00F0 {
            0x0000_0000 | 0x0040_0000 => self.op_mrs(op),
            0x0020_0000 | 0x0060_0000 => self.op_msr(op),
            0x0020_0010 => {
                let target = self.r[(op & 0xF) as usize];
                self.branch_exchange(target);
            }
            0x0020_0030 if v5 => {
                let target = self.r[(op & 0xF) as usize];
                self.r[14] = pc.wrapping_add(4);
                self.branch_exchange(target);
            }
            0x0060_0010 if v5 => self.op_clz(op),
            0x0000_0050 | 0x0020_0050 | 0x0040_0050 | 0x0060_0050 if v5 => self.op_qadd(op),
            0x0020_0070 if v5 => self.raise(Exception::PrefetchAbort, pc.wrapping_add(4)),
            x if v5 && x & 0x90 == 0x80 => self.op_dsp_multiply(op),
            _ => self.undefined(pc),
        }
        Ok(())
    }

    /// Coprocessor instructions. The ARM9's CP15 is not emulated yet; any
    /// other coprocessor is absent, so the instruction is undefined.
    fn coprocessor(&mut self, op: u32, pc: u32, what: &'static str) -> Result<(), ArmError> {
        if self.v5() && (op >> 8) & 0xF == 15 {
            return Err(self.unimplemented(pc, op, what));
        }
        self.undefined(pc);
        Ok(())
    }
}
