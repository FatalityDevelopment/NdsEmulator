//! Disassembly for debuggers: the text from `nds-arm`'s disassemblers,
//! split into mnemonic and operands, with each instruction's control flow
//! and static branch target.
//!
//! Reference: GBATEK "ARM Opcodes: Branch and Branch with Link", "THUMB
//! Opcodes: Jumps and Calls".

use nds_arm::{Model, disassemble_arm, disassemble_thumb};
use nds_system::Nds;

use crate::{Cpu, space};

/// What an instruction does to control flow.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Flow {
    /// Runs on to the next instruction.
    Normal,
    /// A conditional branch.
    Branch,
    /// A call (BL, BLX).
    Call,
    /// A return (BX LR, POP or LDM with PC, MOV PC, LR).
    Return,
    /// An unconditional jump, or a jump through a register.
    Jump,
    /// SWI.
    Syscall,
    /// Undefined.
    Invalid,
}

/// One disassembled instruction.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Instruction {
    /// Its address.
    pub address: u32,
    /// Its bytes (2 or 4).
    pub bytes: Vec<u8>,
    /// The mnemonic (`"ldr"`, `"bne"`).
    pub mnemonic: String,
    /// The operands.
    pub operands: String,
    /// Where a branch or call goes, when known statically.
    pub target: Option<u32>,
    /// Its effect on control flow.
    pub flow: Flow,
}

impl Instruction {
    /// Its size in bytes.
    #[must_use]
    pub fn size(&self) -> u32 {
        self.bytes.len() as u32
    }

    /// The whole text.
    #[must_use]
    pub fn text(&self) -> String {
        if self.operands.is_empty() {
            self.mnemonic.clone()
        } else {
            format!("{} {}", self.mnemonic, self.operands)
        }
    }
}

fn split(text: &str) -> (String, String) {
    match text.split_once(' ') {
        Some((mnemonic, operands)) => (mnemonic.into(), operands.trim().into()),
        None => (text.into(), String::new()),
    }
}

fn sign_extend(value: u32, bits: u32) -> u32 {
    (((value << (32 - bits)) as i32) >> (32 - bits)) as u32
}

/// Decodes the ARM instruction `op` at `address`.
#[must_use]
pub fn arm(model: Model, address: u32, op: u32) -> Instruction {
    let (mnemonic, operands) = split(&disassemble_arm(model, address, op));
    let (flow, target) = arm_flow(model, address, op, &mnemonic);
    Instruction { address, bytes: op.to_le_bytes().to_vec(), mnemonic, operands, target, flow }
}

fn arm_flow(model: Model, address: u32, op: u32, mnemonic: &str) -> (Flow, Option<u32>) {
    if mnemonic == "undefined" {
        return (Flow::Invalid, None);
    }
    let cond = op >> 28;
    let pc = address.wrapping_add(8);
    let offset = sign_extend(op & 0x00FF_FFFF, 24) << 2;
    if cond == 0xF {
        // BLX to Thumb (ARMv5).
        if op >> 25 == 0b111_1101 && model == Model::Arm9 {
            let target = pc.wrapping_add(offset) | (op >> 23) & 2;
            return (Flow::Call, Some(target));
        }
        return (Flow::Normal, None);
    }
    let conditional = cond != 0xE;
    if (op >> 25) & 7 == 0b101 {
        let target = Some(pc.wrapping_add(offset));
        if op & (1 << 24) != 0 {
            return (Flow::Call, target);
        }
        return (if conditional { Flow::Branch } else { Flow::Jump }, target);
    }
    if (op >> 24) & 0xF == 0xF {
        return (Flow::Syscall, None);
    }
    let rd = (op >> 12) & 0xF;
    let rn = (op >> 16) & 0xF;
    match op & 0x0FFF_FFF0 {
        0x012F_FF10 => return (if op & 0xF == 14 { Flow::Return } else { Flow::Jump }, None),
        0x012F_FF30 => return (Flow::Call, None),
        _ => {}
    }
    // LDM with PC in the list.
    if (op >> 25) & 7 == 0b100 && op & (1 << 20) != 0 && op & (1 << 15) != 0 {
        return (if rn == 13 { Flow::Return } else { Flow::Jump }, None);
    }
    // LDR PC.
    if (op >> 26) & 3 == 1 && op & (1 << 20) != 0 && rd == 15 {
        return (if rn == 13 { Flow::Return } else { Flow::Jump }, None);
    }
    // MOV PC, LR and other data processing into PC (not TST/TEQ/CMP/CMN).
    if (op >> 26) & 3 == 0 && rd == 15 && !(0x8..=0xB).contains(&((op >> 21) & 0xF)) {
        let is_multiply_or_transfer = op & 0x0200_0090 == 0x90;
        if !is_multiply_or_transfer {
            if op & 0x0FFF_FFFF == 0x01A0_F00E {
                return (Flow::Return, None);
            }
            return (Flow::Jump, None);
        }
    }
    (Flow::Normal, None)
}

/// Decodes the Thumb instruction `op` at `address`; `next` is the
/// halfword after it (a BL/BLX pair decodes as one 4-byte instruction).
#[must_use]
pub fn thumb(model: Model, address: u32, op: u16, next: u16) -> Instruction {
    let decoded = disassemble_thumb(model, address, op, next);
    let (mnemonic, operands) = split(&decoded.text);
    let mut bytes = op.to_le_bytes().to_vec();
    if decoded.size == 4 {
        bytes.extend_from_slice(&next.to_le_bytes());
    }
    let (flow, target) = thumb_flow(address, op, next, decoded.size, &mnemonic);
    Instruction { address, bytes, mnemonic, operands, target, flow }
}

fn thumb_flow(address: u32, op: u16, next: u16, size: u32, mnemonic: &str) -> (Flow, Option<u32>) {
    if mnemonic == "undefined" {
        return (Flow::Invalid, None);
    }
    let (op, next) = (u32::from(op), u32::from(next));
    let pc = address.wrapping_add(4);
    if size == 4 {
        let target = pc.wrapping_add(sign_extend(op & 0x7FF, 11) << 12) + ((next & 0x7FF) << 1);
        let blx = next >> 11 == 0b11101;
        return (Flow::Call, Some(if blx { target & !3 } else { target }));
    }
    match op >> 8 {
        0xDF => return (Flow::Syscall, None),
        0xD0..=0xDD => {
            return (Flow::Branch, Some(pc.wrapping_add(sign_extend(op & 0xFF, 8) << 1)));
        }
        0xBD => return (Flow::Return, None),
        _ => {}
    }
    if op >> 11 == 0b11100 {
        return (Flow::Jump, Some(pc.wrapping_add(sign_extend(op & 0x7FF, 11) << 1)));
    }
    match op & 0xFF80 {
        0x4700 => return (if (op >> 3) & 15 == 14 { Flow::Return } else { Flow::Jump }, None),
        0x4780 => return (Flow::Call, None),
        _ => {}
    }
    // MOV PC, Rm (hi register move into R15).
    if op & 0xFF87 == 0x4687 {
        return (if (op >> 3) & 15 == 14 { Flow::Return } else { Flow::Jump }, None);
    }
    (Flow::Normal, None)
}

/// Decodes the instruction at `address` in `cpu`'s memory, as ARM or
/// (`thumb`) Thumb.
pub fn at(nds: &mut Nds, cpu: Cpu, address: u32, thumb_state: bool) -> Instruction {
    let model = cpu.model();
    if thumb_state {
        let address = address & !1;
        let word = space::peek32(nds, cpu, address & !3);
        let (op, next) = if address & 2 == 0 {
            (word as u16, (word >> 16) as u16)
        } else {
            let after = space::peek32(nds, cpu, (address & !3).wrapping_add(4));
            ((word >> 16) as u16, after as u16)
        };
        thumb(model, address, op, next)
    } else {
        let address = address & !3;
        arm(model, address, space::peek32(nds, cpu, address))
    }
}

/// Decodes `cpu`'s next instruction.
pub fn at_pc(nds: &mut Nds, cpu: Cpu) -> Instruction {
    let arm = cpu.arm(nds);
    let (pc, thumb_state) = (arm.pc(), arm.cpsr().thumb());
    at(nds, cpu, pc, thumb_state)
}

#[cfg(test)]
mod tests {
    use super::*;

    // Encodings from llvm-mc -triple=armv5te (and thumbv5te) -show-encoding.

    #[test]
    fn arm_flow_and_targets() {
        let m = Model::Arm9;
        // bl at 0x1000 to 0x1100 (llvm-mc `bl #0xf8`): eb00003e
        let bl = arm(m, 0x1000, 0xEB00_003E);
        assert_eq!((bl.flow, bl.target, bl.mnemonic.as_str()), (Flow::Call, Some(0x1100), "bl"));
        // bne back to itself: 1afffffe
        assert_eq!(arm(m, 0x2000, 0x1AFF_FFFE).target, Some(0x2000));
        assert_eq!(arm(m, 0x2000, 0x1AFF_FFFE).flow, Flow::Branch);
        assert_eq!(arm(m, 0x2000, 0xEAFF_FFFE).flow, Flow::Jump);
        // blx to Thumb with H set: fb000000 at 0 -> 0x0A
        assert_eq!(arm(m, 0, 0xFB00_0000).target, Some(0x0A));
        assert_eq!(arm(m, 0, 0xE12F_FF1E).flow, Flow::Return, "bx lr");
        assert_eq!(arm(m, 0, 0xE12F_FF10).flow, Flow::Jump, "bx r0");
        assert_eq!(arm(m, 0, 0xE12F_FF33).flow, Flow::Call, "blx r3");
        assert_eq!(arm(m, 0, 0xE8BD_8010).flow, Flow::Return, "pop r4, pc");
        assert_eq!(arm(m, 0, 0xE49D_F004).flow, Flow::Return, "pop pc");
        assert_eq!(arm(m, 0, 0xE1A0_F00E).flow, Flow::Return, "mov pc, lr");
        assert_eq!(arm(m, 0, 0xE08F_F100).flow, Flow::Jump, "add pc, pc, r0, lsl #2");
        assert_eq!(arm(m, 0, 0xEF00_0005).flow, Flow::Syscall, "swi 5");
        assert_eq!(arm(m, 0, 0xE15F_000E).flow, Flow::Normal, "cmp pc, lr");
        assert_eq!(arm(m, 0, 0xE3A0_0001).flow, Flow::Normal, "mov r0, #1");
        assert_eq!(arm(m, 0, 0xE3A0_0001).operands, "r0, #0x1");
    }

    #[test]
    fn thumb_flow_and_targets() {
        let m = Model::Arm9;
        // bl #0x1000 at 0: f000 f800 + offset -> f001 f800
        let bl = thumb(m, 0, 0xF001, 0xF800);
        assert_eq!((bl.flow, bl.target, bl.size()), (Flow::Call, Some(0x1004), 4));
        // blx (to ARM) aligns the target: f001 e800
        assert_eq!(thumb(m, 2, 0xF001, 0xE800).target, Some(0x1004));
        assert_eq!(thumb(m, 0x10, 0xD0FE, 0).target, Some(0x10), "beq to itself");
        assert_eq!(thumb(m, 0x10, 0xE7FE, 0).flow, Flow::Jump, "b to itself");
        assert_eq!(thumb(m, 0, 0x4770, 0).flow, Flow::Return, "bx lr");
        assert_eq!(thumb(m, 0, 0x4798, 0).flow, Flow::Call, "blx r3");
        assert_eq!(thumb(m, 0, 0xBD10, 0).flow, Flow::Return, "pop r4, pc");
        assert_eq!(thumb(m, 0, 0xDF05, 0).flow, Flow::Syscall, "swi 5");
        assert_eq!(thumb(m, 0, 0x46F7, 0).flow, Flow::Return, "mov pc, lr");
        assert_eq!(thumb(m, 0, 0x2001, 0).flow, Flow::Normal, "movs r0, #1");
        assert_eq!(thumb(m, 0, 0x2001, 0).size(), 2);
    }
}
