//! ARM-state disassembly. The decode follows `crate::arm` step for step.

use super::{CONDITIONS, imm, reg, register_list};
use crate::Model;

const ALU: [&str; 16] = [
    "and", "eor", "sub", "rsb", "add", "adc", "sbc", "rsc", "tst", "teq", "cmp", "cmn", "orr",
    "mov", "bic", "mvn",
];
const SHIFTS: [&str; 4] = ["lsl", "lsr", "asr", "ror"];

/// Disassembles the ARM instruction `op` at `addr` as `model` decodes it.
#[must_use]
pub fn disassemble_arm(model: Model, addr: u32, op: u32) -> String {
    let v5 = model == Model::Arm9;
    let cond = CONDITIONS[(op >> 28) as usize];
    let pc = addr.wrapping_add(8);
    if op >> 28 == 0xF && v5 {
        return unconditional(op, pc);
    }
    let undefined = || format!("undefined 0x{op:08X}");
    match (op >> 25) & 7 {
        0b000 => group_000(op, cond, v5).unwrap_or_else(undefined),
        0b001 if op & 0x01B0_0000 == 0x0120_0000 => msr(op, cond),
        0b001 if op & 0x0190_0000 == 0x0100_0000 => undefined(),
        0b001 => data_processing(op, cond),
        0b011 if op & 0x10 != 0 => undefined(),
        0b010 | 0b011 => single_transfer(op, cond, pc),
        0b100 => block_transfer(op, cond),
        0b101 => {
            let link = if op & (1 << 24) != 0 { "l" } else { "" };
            format!("b{link}{cond} 0x{:08X}", pc.wrapping_add(branch_offset(op)))
        }
        0b110 => {
            let name = if op & (1 << 20) != 0 { "ldc" } else { "stc" };
            let long = if op & (1 << 22) != 0 { "l" } else { "" };
            let address = coprocessor_address(op);
            format!("{name}{long}{cond} p{}, c{}, {address}", (op >> 8) & 0xF, (op >> 12) & 0xF)
        }
        _ if op & (1 << 24) != 0 => format!("swi{cond} 0x{:X}", op & 0xFF_FFFF),
        _ if op & 0x10 != 0 => {
            let name = if op & (1 << 20) != 0 { "mrc" } else { "mcr" };
            format!(
                "{name}{cond} p{}, {}, {}, c{}, c{}, {}",
                (op >> 8) & 0xF,
                (op >> 21) & 7,
                // MRC into R15 sets the condition flags.
                if op & 0x0010_F000 == 0x0010_F000 { "APSR_nzcv" } else { reg(op >> 12) },
                (op >> 16) & 0xF,
                op & 0xF,
                (op >> 5) & 7
            )
        }
        _ => format!(
            "cdp{cond} p{}, {}, c{}, c{}, c{}, {}",
            (op >> 8) & 0xF,
            (op >> 20) & 0xF,
            (op >> 12) & 0xF,
            (op >> 16) & 0xF,
            op & 0xF,
            (op >> 5) & 7
        ),
    }
}

fn branch_offset(op: u32) -> u32 {
    (((op << 8) as i32) >> 6) as u32
}

/// Condition `0b1111` on the ARM9: BLX immediate and PLD.
fn unconditional(op: u32, pc: u32) -> String {
    if op & 0x0E00_0000 == 0x0A00_0000 {
        let target = pc.wrapping_add(branch_offset(op)) | ((op >> 23) & 2);
        format!("blx 0x{target:08X}")
    } else if op & 0x0D70_F000 == 0x0550_F000 {
        format!("pld {}", address_mode(op, 0))
    } else {
        format!("undefined 0x{op:08X}")
    }
}

/// Bits 27–25 = 000. `None` for an undefined encoding.
fn group_000(op: u32, cond: &str, v5: bool) -> Option<String> {
    let (rn, rd, rs, rm) = (reg(op >> 16), reg(op >> 12), reg(op >> 8), reg(op));
    let s = if op & (1 << 20) != 0 { "s" } else { "" };
    if op & 0x90 == 0x90 {
        return match (op >> 5) & 3 {
            0 if op & 0x0FC0_0000 == 0 => Some(if op & (1 << 21) != 0 {
                format!("mla{s}{cond} {rn}, {rm}, {rs}, {rd}")
            } else {
                format!("mul{s}{cond} {rn}, {rm}, {rs}")
            }),
            0 if op & 0x0F80_0000 == 0x0080_0000 => {
                let sign = if op & (1 << 22) != 0 { "s" } else { "u" };
                let kind = if op & (1 << 21) != 0 { "mlal" } else { "mull" };
                Some(format!("{sign}{kind}{s}{cond} {rd}, {rn}, {rm}, {rs}"))
            }
            0 if op & 0x0FB0_0F00 == 0x0100_0000 => {
                let b = if op & (1 << 22) != 0 { "b" } else { "" };
                Some(format!("swp{b}{cond} {rd}, {rm}, [{rn}]"))
            }
            0 => None,
            _ => halfword_transfer(op, cond, v5),
        };
    }
    if op & 0x0190_0000 != 0x0100_0000 {
        return Some(data_processing(op, cond));
    }
    let x = if op & (1 << 5) != 0 { "t" } else { "b" };
    let y = if op & (1 << 6) != 0 { "t" } else { "b" };
    match op & 0x0060_00F0 {
        0x0000_0000 | 0x0040_0000 => Some(format!("mrs{cond} {rd}, {}", psr_name(op))),
        0x0020_0000 | 0x0060_0000 => Some(msr(op, cond)),
        0x0020_0010 => Some(format!("bx{cond} {rm}")),
        0x0020_0030 if v5 => Some(format!("blx{cond} {rm}")),
        0x0060_0010 if v5 => Some(format!("clz{cond} {rd}, {rm}")),
        0x0000_0050 | 0x0020_0050 | 0x0040_0050 | 0x0060_0050 if v5 => {
            let name = ["qadd", "qsub", "qdadd", "qdsub"][((op >> 21) & 3) as usize];
            Some(format!("{name}{cond} {rd}, {rm}, {rn}"))
        }
        0x0020_0070 if v5 => Some(format!("bkpt 0x{:X}", (op >> 4) & 0xFFF0 | op & 0xF)),
        bits if v5 && bits & 0x90 == 0x80 => Some(match (op >> 21) & 3 {
            // Rd is in bits 19–16 here and the accumulator in bits 15–12.
            0 => format!("smla{x}{y}{cond} {rn}, {rm}, {rs}, {rd}"),
            1 if op & (1 << 5) == 0 => format!("smlaw{y}{cond} {rn}, {rm}, {rs}, {rd}"),
            1 => format!("smulw{y}{cond} {rn}, {rm}, {rs}"),
            2 => format!("smlal{x}{y}{cond} {rd}, {rn}, {rm}, {rs}"),
            _ => format!("smul{x}{y}{cond} {rn}, {rm}, {rs}"),
        }),
        _ => None,
    }
}

fn psr_name(op: u32) -> &'static str {
    if op & (1 << 22) != 0 { "spsr" } else { "cpsr" }
}

fn rotated_immediate(op: u32) -> u32 {
    (op & 0xFF).rotate_right(((op >> 8) & 0xF) * 2)
}

fn msr(op: u32, cond: &str) -> String {
    let fields: String = [(19, 'f'), (18, 's'), (17, 'x'), (16, 'c')]
        .iter()
        .filter(|(bit, _)| op & (1 << bit) != 0)
        .map(|&(_, c)| c)
        .collect();
    let source =
        if op & (1 << 25) != 0 { imm(rotated_immediate(op), false) } else { reg(op).to_owned() };
    format!("msr{cond} {}_{fields}, {source}", psr_name(op))
}

/// `Rm`, `Rm, lsl #n`, `Rm, lsr Rs`, `Rm, rrx`.
fn shifted_register(op: u32) -> String {
    let (rm, kind) = (reg(op), SHIFTS[((op >> 5) & 3) as usize]);
    if op & 0x10 != 0 {
        return format!("{rm}, {kind} {}", reg(op >> 8));
    }
    match ((op >> 5) & 3, (op >> 7) & 31) {
        (0, 0) => rm.to_owned(),
        (3, 0) => format!("{rm}, rrx"),
        (_, 0) => format!("{rm}, {kind} #32"),
        (_, n) => format!("{rm}, {kind} #{n}"),
    }
}

fn data_processing(op: u32, cond: &str) -> String {
    let opcode = (op >> 21) & 0xF;
    let operand =
        if op & (1 << 25) != 0 { imm(rotated_immediate(op), false) } else { shifted_register(op) };
    let compare = (8..=0xB).contains(&opcode);
    let s = if op & (1 << 20) != 0 && !compare { "s" } else { "" };
    let name = ALU[opcode as usize];
    match opcode {
        _ if compare => format!("{name}{cond} {}, {operand}", reg(op >> 16)),
        0xD | 0xF => format!("{name}{s}{cond} {}, {operand}", reg(op >> 12)),
        _ => format!("{name}{s}{cond} {}, {}, {operand}", reg(op >> 12), reg(op >> 16)),
    }
}

/// The address operand of LDR/STR. `pc` is the instruction's address + 8,
/// used to show PC-relative literals as their address.
fn address_mode(op: u32, pc: u32) -> String {
    let (rn, pre, up, writeback) =
        ((op >> 16) & 0xF, op & (1 << 24) != 0, op & (1 << 23) != 0, op & (1 << 21) != 0);
    let offset = if op & (1 << 25) == 0 {
        let offset = op & 0xFFF;
        if rn == 15 && pre && !writeback && pc != 0 {
            let target = if up { pc.wrapping_add(offset) } else { pc.wrapping_sub(offset) };
            return format!("[0x{target:08X}]");
        }
        if offset == 0 { String::new() } else { format!(", {}", imm(offset, !up)) }
    } else {
        format!(", {}{}", if up { "" } else { "-" }, shifted_register(op & !0x10))
    };
    indexed(reg(rn), &offset, pre, writeback)
}

fn indexed(rn: &str, offset: &str, pre: bool, writeback: bool) -> String {
    if pre {
        format!("[{rn}{offset}]{}", if writeback { "!" } else { "" })
    } else {
        format!("[{rn}]{offset}")
    }
}

fn single_transfer(op: u32, cond: &str, pc: u32) -> String {
    let name = if op & (1 << 20) != 0 { "ldr" } else { "str" };
    let b = if op & (1 << 22) != 0 { "b" } else { "" };
    // Post-indexed with W set: the User-mode access forms.
    let t = if op & 0x0120_0000 == 0x0020_0000 { "t" } else { "" };
    format!("{name}{b}{t}{cond} {}, {}", reg(op >> 12), address_mode(op, pc))
}

fn halfword_transfer(op: u32, cond: &str, v5: bool) -> Option<String> {
    let load = op & (1 << 20) != 0;
    let name = match ((op >> 5) & 3, load) {
        (1, true) => "ldrh",
        (2, true) => "ldrsb",
        (3, true) => "ldrsh",
        (1, false) => "strh",
        (2, false) if v5 => "ldrd",
        (3, false) if v5 => "strd",
        _ => return None,
    };
    let up = op & (1 << 23) != 0;
    let offset = if op & (1 << 22) != 0 {
        let offset = ((op >> 4) & 0xF0) | (op & 0xF);
        if offset == 0 { String::new() } else { format!(", {}", imm(offset, !up)) }
    } else {
        format!(", {}{}", if up { "" } else { "-" }, reg(op))
    };
    let address = indexed(reg(op >> 16), &offset, op & (1 << 24) != 0, op & (1 << 21) != 0);
    let rd = (op >> 12) & 0xF;
    if name.ends_with('d') {
        if rd & 1 != 0 {
            return None;
        }
        return Some(format!("{name}{cond} {}, {}, {address}", reg(rd), reg(rd + 1)));
    }
    Some(format!("{name}{cond} {}, {address}", reg(rd)))
}

fn block_transfer(op: u32, cond: &str) -> String {
    let (load, writeback) = (op & (1 << 20) != 0, op & (1 << 21) != 0);
    let mode = match (op & (1 << 23) != 0, op & (1 << 24) != 0) {
        (true, false) => "ia",
        (true, true) => "ib",
        (false, false) => "da",
        (false, true) => "db",
    };
    let list = register_list(op & 0xFFFF);
    let caret = if op & (1 << 22) != 0 { "^" } else { "" };
    let rn = (op >> 16) & 0xF;
    // PUSH and POP are aliases only without the S bit.
    match (rn, load, mode, writeback && caret.is_empty()) {
        (13, true, "ia", true) => format!("pop{cond} {list}"),
        (13, false, "db", true) => format!("push{cond} {list}"),
        _ => {
            let name = if load { "ldm" } else { "stm" };
            let bang = if writeback { "!" } else { "" };
            format!("{name}{mode}{cond} {}{bang}, {list}{caret}", reg(rn))
        }
    }
}

fn coprocessor_address(op: u32) -> String {
    let offset = (op & 0xFF) * 4;
    let up = op & (1 << 23) != 0;
    let pre = op & (1 << 24) != 0;
    let writeback = op & (1 << 21) != 0;
    if !pre && !writeback {
        return format!("[{}], {{0x{:X}}}", reg(op >> 16), op & 0xFF);
    }
    let offset = if offset == 0 { String::new() } else { format!(", {}", imm(offset, !up)) };
    indexed(reg(op >> 16), &offset, pre, writeback)
}
