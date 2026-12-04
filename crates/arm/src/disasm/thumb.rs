//! Thumb-state disassembly. The decode follows `crate::thumb`.

use super::{CONDITIONS, imm, reg, register_list};
use crate::Model;

const ALU: [&str; 16] = [
    "ands", "eors", "lsls", "lsrs", "asrs", "adcs", "sbcs", "rors", "tst", "negs", "cmp", "cmn",
    "orrs", "muls", "bics", "mvns",
];

/// One disassembled Thumb instruction.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ThumbDisassembly {
    /// The instruction text.
    pub text: String,
    /// Its size in bytes: 4 for a BL/BLX pair, else 2.
    pub size: u32,
}

/// Disassembles the Thumb instruction `op` at `addr` as `model` decodes
/// it. `next` is the halfword after it, so a BL/BLX pair prints as one
/// instruction with its target.
#[must_use]
pub fn disassemble_thumb(model: Model, addr: u32, op: u16, next: u16) -> ThumbDisassembly {
    let v5 = model == Model::Arm9;
    let (op, next) = (u32::from(op), u32::from(next));
    let pc = addr.wrapping_add(4);
    // A BL/BLX prefix followed by its suffix.
    let suffix = next >> 11;
    if op >> 11 == 0b11110 && (suffix == 0b11111 || (suffix == 0b11101 && v5 && next & 1 == 0)) {
        let high = (((op << 21) as i32) >> 9) as u32;
        let target = pc.wrapping_add(high).wrapping_add((next & 0x7FF) * 2);
        let text = if suffix == 0b11111 {
            format!("bl 0x{target:08X}")
        } else {
            format!("blx 0x{:08X}", target & !3)
        };
        return ThumbDisassembly { text, size: 4 };
    }
    ThumbDisassembly { text: single(op, pc, v5), size: 2 }
}

fn single(op: u32, pc: u32, v5: bool) -> String {
    let (rd, rs, ro) = (reg(op & 7), reg((op >> 3) & 7), reg((op >> 6) & 7));
    let r8 = reg((op >> 8) & 7);
    let undefined = || format!("undefined 0x{op:04X}");
    match op >> 11 {
        0b00011 => {
            let name = if op & (1 << 9) != 0 { "subs" } else { "adds" };
            if op & (1 << 10) != 0 {
                format!("{name} {rd}, {rs}, {}", imm((op >> 6) & 7, false))
            } else {
                format!("{name} {rd}, {rs}, {ro}")
            }
        }
        0b00000..=0b00010 => {
            let name = ["lsls", "lsrs", "asrs"][((op >> 11) & 3) as usize];
            match ((op >> 11) & 3, (op >> 6) & 31) {
                (0, 0) => format!("movs {rd}, {rs}"),
                (_, 0) => format!("{name} {rd}, {rs}, #32"),
                (_, n) => format!("{name} {rd}, {rs}, #{n}"),
            }
        }
        0b00100..=0b00111 => {
            let name = ["movs", "cmp", "adds", "subs"][((op >> 11) & 3) as usize];
            format!("{name} {r8}, {}", imm(op & 0xFF, false))
        }
        0b01000 if op & (1 << 10) == 0 => format!("{} {rd}, {rs}", ALU[((op >> 6) & 0xF) as usize]),
        0b01000 => {
            let (hd, hs) = (reg(op & 7 | (op >> 4) & 8), reg((op >> 3) & 0xF));
            match (op >> 8) & 3 {
                0 => format!("add {hd}, {hs}"),
                1 => format!("cmp {hd}, {hs}"),
                2 => format!("mov {hd}, {hs}"),
                _ if op & (1 << 7) == 0 => format!("bx {hs}"),
                _ if v5 => format!("blx {hs}"),
                _ => undefined(),
            }
        }
        0b01001 => format!("ldr {r8}, [0x{:08X}]", (pc & !3).wrapping_add((op & 0xFF) * 4)),
        0b01010 | 0b01011 => {
            let names = if op & (1 << 9) == 0 {
                ["str", "strb", "ldr", "ldrb"]
            } else {
                ["strh", "ldrsb", "ldrh", "ldrsh"]
            };
            format!("{} {rd}, [{rs}, {ro}]", names[((op >> 10) & 3) as usize])
        }
        0b01100..=0b01111 => {
            let byte = op & (1 << 12) != 0;
            let name = match (op & (1 << 11) != 0, byte) {
                (true, true) => "ldrb",
                (true, false) => "ldr",
                (false, true) => "strb",
                (false, false) => "str",
            };
            let offset = ((op >> 6) & 31) << if byte { 0 } else { 2 };
            format!("{name} {rd}, [{rs}, {}]", imm(offset, false))
        }
        0b10000 | 0b10001 => {
            let name = if op & (1 << 11) != 0 { "ldrh" } else { "strh" };
            format!("{name} {rd}, [{rs}, {}]", imm(((op >> 6) & 31) * 2, false))
        }
        0b10010 | 0b10011 => {
            let name = if op & (1 << 11) != 0 { "ldr" } else { "str" };
            format!("{name} {r8}, [sp, {}]", imm((op & 0xFF) * 4, false))
        }
        0b10100 => format!("adr {r8}, {}", imm((op & 0xFF) * 4, false)),
        0b10101 => format!("add {r8}, sp, {}", imm((op & 0xFF) * 4, false)),
        0b10110 | 0b10111 => match (op >> 8) & 0xF {
            0x0 => format!("add sp, {}", imm((op & 0x7F) * 4, op & 0x80 != 0)),
            0x4 | 0x5 => format!("push {}", register_list(op & 0xFF | (op & 0x100) << 6)),
            0xC | 0xD => format!("pop {}", register_list(op & 0xFF | (op & 0x100) << 7)),
            0xE if v5 => format!("bkpt 0x{:X}", op & 0xFF),
            _ => undefined(),
        },
        0b11000 | 0b11001 => {
            let load = op & (1 << 11) != 0;
            // LDMIA with the base in the list does not write back.
            let bang = if load && op & (1 << ((op >> 8) & 7)) != 0 { "" } else { "!" };
            let name = if load { "ldmia" } else { "stmia" };
            format!("{name} {r8}{bang}, {}", register_list(op & 0xFF))
        }
        0b11010 | 0b11011 => match (op >> 8) & 0xF {
            0xE => undefined(),
            0xF => format!("swi 0x{:X}", op & 0xFF),
            cond => {
                let target = pc.wrapping_add((i32::from(op as u8 as i8) * 2) as u32);
                format!("b{} 0x{target:08X}", CONDITIONS[cond as usize])
            }
        },
        0b11100 => format!("b 0x{:08X}", pc.wrapping_add((((op << 21) as i32) >> 20) as u32)),
        0b11110 => {
            // A prefix without its suffix: it only sets LR.
            let offset = (((op << 21) as i32) >> 9) as u32;
            format!("add lr, pc, #0x{offset:X}")
        }
        0b11111 => format!("bl lr, #0x{:X}", (op & 0x7FF) * 2),
        _ if v5 && op & 1 == 0 => format!("blx lr, #0x{:X}", (op & 0x7FF) * 2),
        _ => undefined(),
    }
}
