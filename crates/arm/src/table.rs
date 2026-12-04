//! The decode tables: 4096 ARM handlers indexed by opcode bits 27–20 and
//! 7–4, and 1024 Thumb handlers indexed by bits 15–6. Those bits select
//! every instruction class and its options.
//!
//! Every entry runs the same decode ([`Arm::decode_arm`] or
//! [`Arm::decode_thumb`]) with the index bits that matter for its class
//! fixed at compile time. The compiler folds the decode and the handler's
//! option checks away, so each class gets a handler specialized to its
//! opcode, flags and shift kind (a Thumb instruction to the ARM encoding
//! it translates to), with no second copy of its logic. Rare ARM classes
//! (multiplies, PSR transfers, LDM/STM, coprocessor and the ARMv5 extras)
//! share one generic entry.

use crate::{Arm, Bus};

/// A table entry: the core, the bus, the opcode and its address.
pub(crate) type Handler<B> = fn(&mut Arm, &mut B, u32, u32);

/// The ARM table index of an opcode.
#[inline(always)]
fn index(op: u32) -> usize {
    (((op >> 16) & 0xFF0) | ((op >> 4) & 0xF)) as usize
}

/// The opcode bits an index stands for.
const fn expand(index: usize) -> u32 {
    ((index as u32 & 0xFF0) << 16) | ((index as u32 & 0xF) << 4)
}

/// The opcode bits fixed in ARM index `i`'s entry, as a mask; 0 for the
/// generic entry. Bit 7 of a register-operand form is the shift amount's
/// low bit, so only bits 6–4 are fixed there.
const fn fixed_mask(i: usize) -> u32 {
    let op = expand(i);
    match (op >> 25) & 7 {
        0b000 if op & 0x90 == 0x90 => {
            // Halfword and signed transfers (bits 6–5 nonzero); multiplies
            // and SWP are generic.
            if op & 0x60 != 0 { 0x0FF0_00F0 } else { 0 }
        }
        // TST/TEQ/CMP/CMN without S: PSR transfers, BX, the ARMv5 extras.
        0b000 if op & 0x0190_0000 == 0x0100_0000 => 0,
        0b000 => 0x0FF0_0070,
        0b001 if op & 0x0190_0000 == 0x0100_0000 => 0,
        0b001 | 0b010 => 0x0FF0_0000,
        0b011 if op & 0x10 != 0 => 0,
        0b011 => 0x0FF0_0070,
        0b101 => 0x0F00_0000,
        _ => 0,
    }
}

/// The opcode bits fixed in ARM index `i`'s entry.
const fn fixed_bits(i: usize) -> u32 {
    expand(i) & fixed_mask(i)
}

/// The opcode bits fixed in Thumb index `i`'s entry (bits 15–6 of the
/// opcode), as a mask: the format and its options, not register numbers
/// or immediates.
const fn thumb_mask(i: usize) -> u32 {
    let op = (i as u32) << 6;
    match op >> 11 {
        // Format 2 (ADD/SUB: I and the operation); formats 7/8 (bit 9
        // selects 7 or 8, bits 11–10 the operation).
        0b00011 | 0b01010 | 0b01011 => 0xFE00,
        // Formats 4 and 5: the ALU operation, or the hi-register operation
        // and its H bits.
        0b01000 => 0xFFC0,
        // ADD SP/PUSH/POP/BKPT; the conditional branch's condition.
        0b10110 | 0b10111 | 0b11010 | 0b11011 => 0xFF00,
        _ => 0xF800,
    }
}

/// The opcode bits fixed in Thumb index `i`'s entry.
const fn thumb_bits(i: usize) -> u32 {
    ((i as u32) << 6) & thumb_mask(i)
}

/// An ARM entry: the decode with `BITS` (under `MASK`) known.
fn arm_entry<B: Bus, const BITS: u32, const MASK: u32>(
    arm: &mut Arm,
    bus: &mut B,
    op: u32,
    pc: u32,
) {
    arm.decode_arm(bus, (op & !MASK) | BITS, pc);
}

/// A Thumb entry: the decode with `BITS` (under `MASK`) known.
fn thumb_entry<B: Bus, const BITS: u32, const MASK: u32>(
    arm: &mut Arm,
    bus: &mut B,
    op: u32,
    pc: u32,
) {
    arm.decode_thumb(bus, (op & !MASK) | BITS, pc);
}

macro_rules! arm_entry {
    ($b:ty, $i:expr) => {
        arm_entry::<$b, { fixed_bits($i) }, { fixed_mask($i) }> as Handler<$b>
    };
}

macro_rules! thumb_entry {
    ($b:ty, $i:expr) => {
        thumb_entry::<$b, { thumb_bits($i) }, { thumb_mask($i) }> as Handler<$b>
    };
}

/// 16 entries from `$base`.
macro_rules! row {
    ($e:ident, $b:ty, $base:expr) => {
        [
            $e!($b, $base),
            $e!($b, $base + 0x1),
            $e!($b, $base + 0x2),
            $e!($b, $base + 0x3),
            $e!($b, $base + 0x4),
            $e!($b, $base + 0x5),
            $e!($b, $base + 0x6),
            $e!($b, $base + 0x7),
            $e!($b, $base + 0x8),
            $e!($b, $base + 0x9),
            $e!($b, $base + 0xA),
            $e!($b, $base + 0xB),
            $e!($b, $base + 0xC),
            $e!($b, $base + 0xD),
            $e!($b, $base + 0xE),
            $e!($b, $base + 0xF),
        ]
    };
}

/// 256 entries from `$base`.
macro_rules! block {
    ($e:ident, $b:ty, $base:expr) => {
        [
            row!($e, $b, $base),
            row!($e, $b, $base + 0x10),
            row!($e, $b, $base + 0x20),
            row!($e, $b, $base + 0x30),
            row!($e, $b, $base + 0x40),
            row!($e, $b, $base + 0x50),
            row!($e, $b, $base + 0x60),
            row!($e, $b, $base + 0x70),
            row!($e, $b, $base + 0x80),
            row!($e, $b, $base + 0x90),
            row!($e, $b, $base + 0xA0),
            row!($e, $b, $base + 0xB0),
            row!($e, $b, $base + 0xC0),
            row!($e, $b, $base + 0xD0),
            row!($e, $b, $base + 0xE0),
            row!($e, $b, $base + 0xF0),
        ]
    };
}

/// The tables for a bus type.
trait Tables: Bus + Sized {
    const ARM: [Handler<Self>; 4096];
    const THUMB: [Handler<Self>; 1024];
}

impl<B: Bus> Tables for B {
    const ARM: [Handler<Self>; 4096] = flatten([
        block!(arm_entry, B, 0x000),
        block!(arm_entry, B, 0x100),
        block!(arm_entry, B, 0x200),
        block!(arm_entry, B, 0x300),
        block!(arm_entry, B, 0x400),
        block!(arm_entry, B, 0x500),
        block!(arm_entry, B, 0x600),
        block!(arm_entry, B, 0x700),
        block!(arm_entry, B, 0x800),
        block!(arm_entry, B, 0x900),
        block!(arm_entry, B, 0xA00),
        block!(arm_entry, B, 0xB00),
        block!(arm_entry, B, 0xC00),
        block!(arm_entry, B, 0xD00),
        block!(arm_entry, B, 0xE00),
        block!(arm_entry, B, 0xF00),
    ]);
    const THUMB: [Handler<Self>; 1024] = flatten([
        block!(thumb_entry, B, 0x000),
        block!(thumb_entry, B, 0x100),
        block!(thumb_entry, B, 0x200),
        block!(thumb_entry, B, 0x300),
    ]);
}

/// Nested `[block][row][entry]` blocks, made flat.
const fn flatten<T: Copy, const BLOCKS: usize, const N: usize>(
    nested: [[[T; 16]; 16]; BLOCKS],
) -> [T; N] {
    let mut flat = [nested[0][0][0]; N];
    let mut i = 0;
    while i < N {
        flat[i] = nested[i >> 8][(i >> 4) & 0xF][i & 0xF];
        i += 1;
    }
    flat
}

/// The handler for the ARM opcode `op`.
#[inline(always)]
pub(crate) fn arm<B: Bus>(op: u32) -> Handler<B> {
    <B as Tables>::ARM[index(op)]
}

/// The handler for the Thumb opcode `op`.
#[inline(always)]
pub(crate) fn thumb<B: Bus>(op: u32) -> Handler<B> {
    <B as Tables>::THUMB[(op >> 6) as usize & 0x3FF]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn index_round_trips() {
        for i in 0..4096 {
            assert_eq!(index(expand(i)), i);
        }
    }

    #[test]
    fn thumb_masks_keep_registers_out() {
        // MOVS r3, #1: the format only, not Rd or the immediate.
        assert_eq!(thumb_mask(0x2301 >> 6), 0xF800);
        // LDR r0, [r1, r2]: bit 9 picks format 7 over 8.
        assert_eq!(thumb_mask(0x5888 >> 6), 0xFE00);
        // BEQ: the condition.
        assert_eq!(thumb_mask(0xD0FE >> 6), 0xFF00);
    }

    #[test]
    fn fixed_bits_select_one_class() {
        // ADDS r0, r1, r2, LSL r3: opcode, S and the register-shift form.
        assert_eq!(fixed_mask(index(0xE091_0312)), 0x0FF0_0070);
        // MUL, MSR, LDM, SWI: generic.
        for op in [0xE000_0291, 0xE129_F001, 0xE891_000F, 0xEF00_0000] {
            assert_eq!(fixed_mask(index(op)), 0, "{op:#010x}");
        }
        // LDRH r0, [r1]: the whole index.
        assert_eq!(fixed_mask(index(0xE1D1_00B0)), 0x0FF0_00F0);
    }
}
