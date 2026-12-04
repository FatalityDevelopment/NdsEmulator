//! Loads and stores: LDR/STR(B), the halfword and signed transfers,
//! LDRD/STRD (ARMv5TE), SWP(B) and LDM/STM.
//!
//! Misaligned accesses follow the cores, not an abort model (the DS has no
//! alignment checking): word loads rotate the aligned word so the addressed
//! byte lands in bits 7–0; stores ignore the low address bits. The ARM7
//! rotates misaligned LDRH too and loads a signed *byte* for a misaligned
//! LDRSH; the ARM9 ignores bit 0 for both.
//!
//! Reference: GBATEK "ARM Opcodes: Memory: Single Data Transfer (LDR, STR,
//! PLD)", "... Halfword, Doubleword, and Signed Data Transfer", "... Block
//! Data Transfer (LDM, STM)", "... Single Data Swap (SWP)".

use crate::{Arm, Bus};

/// Instruction bits shared by the transfers.
mod bit {
    pub(super) const P: u32 = 1 << 24; // pre-index (add the offset before the access)
    pub(super) const U: u32 = 1 << 23; // add the offset (clear: subtract)
    pub(super) const B: u32 = 1 << 22; // byte (single transfer) / user bank (LDM/STM)
    pub(super) const W: u32 = 1 << 21; // write the address back
    pub(super) const L: u32 = 1 << 20; // load
}

/// A word load with the ARM's rotation of misaligned addresses.
fn load_word<B: Bus>(bus: &mut B, addr: u32) -> u32 {
    bus.read32(addr & !3).rotate_right((addr & 3) * 8)
}

impl Arm {
    /// Applies P/U/W: returns the address to access and writes the base
    /// back when asked. Post-indexed transfers always write back.
    fn index(&mut self, op: u32, rn: usize, offset: u32) -> (u32, Option<u32>) {
        let base = self.r[rn];
        let moved =
            if op & bit::U != 0 { base.wrapping_add(offset) } else { base.wrapping_sub(offset) };
        if op & bit::P != 0 {
            (moved, (op & bit::W != 0).then_some(moved))
        } else {
            (base, Some(moved))
        }
    }

    /// Writes the base back unless it is R15 (unpredictable; ignored).
    fn write_back(&mut self, rn: usize, value: Option<u32>) {
        if let Some(value) = value.filter(|_| rn != 15) {
            self.r[rn] = value;
        }
    }

    /// LDR, STR, LDRB, STRB (bit 25: register offset with an immediate
    /// shift). Post-indexed forms with W set (LDRT/STRT) access memory as in
    /// User mode, which only matters with memory protection: not modelled.
    #[inline(always)]
    pub(crate) fn op_single_transfer<B: Bus>(&mut self, bus: &mut B, op: u32) {
        let offset = if op & (1 << 25) != 0 { self.shifted_register(op).0 } else { op & 0xFFF };
        let (rn, rd) = (((op >> 16) & 0xF) as usize, ((op >> 12) & 0xF) as usize);
        let (addr, writeback) = self.index(op, rn, offset);
        if op & bit::L != 0 {
            let value =
                if op & bit::B != 0 { u32::from(bus.read8(addr)) } else { load_word(bus, addr) };
            // The loaded value wins over the written-back base.
            self.write_back(rn, writeback);
            self.write_result(rd, value, self.v5());
        } else {
            // A stored R15 is the instruction's address + 12.
            let value = if rd == 15 { self.r[15].wrapping_add(4) } else { self.r[rd] };
            if op & bit::B != 0 {
                bus.write8(addr, value as u8);
            } else {
                bus.write32(addr & !3, value);
            }
            self.write_back(rn, writeback);
        }
    }

    /// LDRH, STRH, LDRSB, LDRSH and (ARMv5TE) LDRD, STRD. Bit 22 selects
    /// an 8-bit split immediate offset; bits 6–5 the kind.
    #[inline(always)]
    pub(crate) fn op_halfword_transfer<B: Bus>(&mut self, bus: &mut B, op: u32, pc: u32) {
        let offset = if op & (1 << 22) != 0 {
            ((op >> 4) & 0xF0) | (op & 0xF)
        } else {
            self.r[(op & 0xF) as usize]
        };
        let (rn, rd) = (((op >> 16) & 0xF) as usize, ((op >> 12) & 0xF) as usize);
        let load = op & bit::L != 0;
        let kind = (op >> 5) & 3;
        if !load && kind != 1 {
            // LDRD (kind 2) and STRD (kind 3) store-encoded on ARMv5 only.
            if !self.v5() || rd & 1 != 0 {
                self.undefined(pc);
                return;
            }
            let (addr, writeback) = self.index(op, rn, offset);
            if kind == 2 {
                let (lo, hi) = (bus.read32(addr & !3), bus.read32(addr.wrapping_add(4) & !3));
                self.write_back(rn, writeback);
                self.r[rd] = lo;
                self.write_result(rd + 1, hi, true);
            } else {
                let hi = if rd + 1 == 15 { self.r[15].wrapping_add(4) } else { self.r[rd + 1] };
                bus.write32(addr & !3, self.r[rd]);
                bus.write32(addr.wrapping_add(4) & !3, hi);
                self.write_back(rn, writeback);
            }
            return;
        }
        let (addr, writeback) = self.index(op, rn, offset);
        if !load {
            let value = if rd == 15 { self.r[15].wrapping_add(4) } else { self.r[rd] };
            bus.write16(addr & !1, value as u16);
            self.write_back(rn, writeback);
            return;
        }
        let odd = addr & 1 != 0;
        let value = match kind {
            1 => {
                let half = u32::from(bus.read16(addr & !1));
                if odd && !self.v5() { half.rotate_right(8) } else { half }
            }
            2 => bus.read8(addr) as i8 as u32,
            _ if odd && !self.v5() => bus.read8(addr) as i8 as u32,
            _ => bus.read16(addr & !1) as i16 as u32,
        };
        self.write_back(rn, writeback);
        self.write_result(rd, value, self.v5());
    }

    /// SWP and SWPB: Rd = [Rn]; [Rn] = Rm, as one locked bus access.
    pub(crate) fn op_swp<B: Bus>(&mut self, bus: &mut B, op: u32) {
        let addr = self.r[((op >> 16) & 0xF) as usize];
        let rm = self.r[(op & 0xF) as usize];
        let rd = ((op >> 12) & 0xF) as usize;
        let old = if op & bit::B != 0 {
            let old = u32::from(bus.read8(addr));
            bus.write8(addr, rm as u8);
            old
        } else {
            let old = load_word(bus, addr);
            bus.write32(addr & !3, rm);
            old
        };
        self.write_result(rd, old, false);
    }

    /// LDM and STM. Registers go lowest-numbered to the lowest address.
    ///
    /// - An empty list moves the base by 0x40; ARMv4 transfers R15 alone,
    ///   ARMv5 transfers nothing.
    /// - S bit (bit 22): with R15 loaded, the SPSR is copied to the CPSR
    ///   (exception return); otherwise the User-mode registers are used.
    /// - Base in the list, STM: ARMv4 stores the old base only if it is the
    ///   first register in the list; ARMv5 always stores the old base.
    /// - Base in the list, LDM: ARMv4 never writes back (the loaded value
    ///   stays); ARMv5 writes back if the base is the only register or not
    ///   the highest one.
    #[inline(never)]
    pub(crate) fn op_block_transfer<B: Bus>(&mut self, bus: &mut B, op: u32) {
        let rn = ((op >> 16) & 0xF) as usize;
        let list = op & 0xFFFF;
        let (list, bytes) = match list {
            0 if self.v5() => (0, 0x40),
            0 => (1 << 15, 0x40),
            _ => (list, list.count_ones() * 4),
        };
        let base = self.r[rn];
        let up = op & bit::U != 0;
        // Lowest address accessed; the P bit picks before/after per step.
        let mut addr = match (up, op & bit::P != 0) {
            (true, false) => base,
            (true, true) => base.wrapping_add(4),
            (false, false) => base.wrapping_sub(bytes).wrapping_add(4),
            (false, true) => base.wrapping_sub(bytes),
        };
        let new_base = if up { base.wrapping_add(bytes) } else { base.wrapping_sub(bytes) };
        // Writing back to R15 is unpredictable; it is ignored.
        let writeback = op & bit::W != 0 && rn != 15;
        let load = op & bit::L != 0;
        let user_bank = op & bit::B != 0 && !(load && list & (1 << 15) != 0);
        let base_in_list = list & (1 << rn) != 0;

        if load {
            let mut values = [0u32; 16];
            for i in (0..16).filter(|i| list & (1 << i) != 0) {
                values[i] = bus.read32(addr & !3);
                addr = addr.wrapping_add(4);
            }
            let keep_writeback =
                !base_in_list || (self.v5() && (list == 1 << rn || list >> rn != 1));
            if writeback && keep_writeback {
                self.r[rn] = new_base;
            }
            for i in (0..15).filter(|i| list & (1 << i) != 0) {
                if user_bank {
                    self.set_user_reg(i, values[i]);
                } else if !(writeback && keep_writeback && i == rn) {
                    self.r[i] = values[i];
                }
            }
            if list & (1 << 15) != 0 {
                if op & bit::B != 0 {
                    self.restore_cpsr();
                    let target = values[15];
                    self.branch(target);
                } else {
                    self.write_result(15, values[15], self.v5());
                }
            }
        } else {
            let lowest = list.trailing_zeros() as usize;
            let store_new_base = !self.v5() && base_in_list && lowest != rn;
            for i in (0..16).filter(|i| list & (1 << i) != 0) {
                let value = match i {
                    15 => self.r[15].wrapping_add(4),
                    _ if i == rn && store_new_base && writeback => new_base,
                    _ if user_bank => self.user_reg(i),
                    _ => self.r[i],
                };
                bus.write32(addr & !3, value);
                addr = addr.wrapping_add(4);
            }
            if writeback {
                self.r[rn] = new_base;
            }
        }
    }
}
