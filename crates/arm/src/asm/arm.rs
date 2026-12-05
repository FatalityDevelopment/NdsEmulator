//! ARM state: one instruction, one word.

use super::{
    Context, Result, branch_offset, condition, count, fail, inner, is_value, register,
    register_list, split, try_register, value,
};

const ALU: [&str; 16] = [
    "and", "eor", "sub", "rsb", "add", "adc", "sbc", "rsc", "tst", "teq", "cmp", "cmn", "orr",
    "mov", "bic", "mvn",
];
const SHIFTS: [&str; 4] = ["lsl", "lsr", "asr", "ror"];

/// Assembles one ARM instruction at `address`: its 4 bytes, little-endian.
///
/// # Errors
///
/// When the line is not an instruction the CPU has, or an operand does not
/// fit its field.
pub fn assemble_arm(line: &str, address: u32, ctx: &mut Context<'_>) -> Result<Vec<u8>> {
    let (mnemonic, ops) = split(line)?;
    if mnemonic.is_empty() {
        return fail("Empty line.");
    }
    Ok(encode(&mnemonic, ops, address, ctx)?.to_le_bytes().to_vec())
}

/// The 12-bit operand field of a rotated 8-bit immediate, or `None` when
/// the value cannot be one.
#[must_use]
pub fn encode_immediate(value: u32) -> Option<u32> {
    (0..16).find_map(|rot: u32| {
        let imm = value.rotate_left(rot * 2);
        (imm <= 0xFF).then_some(rot << 8 | imm)
    })
}

/// `m` as `name` + a condition + one of `suffixes`, in either order: the
/// condition and the suffix.
fn matches<'s>(m: &str, name: &str, suffixes: &[&'s str]) -> Option<(u32, &'s str)> {
    let rest = m.strip_prefix(name)?;
    let all: &[&'s str] = if suffixes.is_empty() { &[""] } else { suffixes };
    for &s in all {
        if let Some(c) = rest.strip_prefix(s).and_then(condition) {
            return Some((c, s));
        }
        if let Some(c) = rest.strip_suffix(s).and_then(condition) {
            return Some((c, s));
        }
    }
    None
}

fn reg(ops: &[String], i: usize) -> Result<u32> {
    ops.get(i).map_or_else(|| fail("Missing operand."), |o| register(o))
}

fn s_bit(sfx: &str) -> u32 {
    if sfx == "s" { 1 << 20 } else { 0 }
}

fn encode(m: &str, mut ops: Vec<String>, address: u32, ctx: &mut Context<'_>) -> Result<u32> {
    if m == "undefined" {
        count(&ops, 1, m, None)?;
        return value(&ops[0], address, ctx);
    }
    if m == "nop" {
        count(&ops, 0, m, None)?;
        return Ok(0xE1A0_0000);
    }

    // Branches first: "bl", "bls", "blt" and "blx" share prefixes.
    if let Some((cond, _)) = matches(m, "bx", &[]) {
        count(&ops, 1, m, None)?;
        return Ok(cond << 28 | 0x012F_FF10 | reg(&ops, 0)?);
    }
    if let Some((cond, _)) = matches(m, "blx", &[]) {
        count(&ops, 1, m, None)?;
        ctx.require_v5("blx")?;
        if let Some(rm) = try_register(&ops[0]) {
            return Ok(cond << 28 | 0x012F_FF30 | rm);
        }
        if cond != 14 {
            return fail("blx to an address can't be conditional.");
        }
        let target = value(&ops[0], address, ctx)?;
        let halves = branch_offset(target, address.wrapping_add(8), 2, 25, ctx, "blx")?;
        return Ok(0xFA00_0000 | ((halves & 1) as u32) << 24 | ((halves >> 1) as u32 & 0xFF_FFFF));
    }
    if let Some((cond, _)) = matches(m, "bl", &[]).or_else(|| matches(m, "b", &[])) {
        count(&ops, 1, m, None)?;
        let link = m.starts_with("bl") && matches(m, "bl", &[]).is_some();
        let target = value(&ops[0], address, ctx)?;
        let what = if link { "bl" } else { "b" };
        let words = branch_offset(target, address.wrapping_add(8), 4, 24, ctx, what)?;
        let base = if link { 0x0B00_0000 } else { 0x0A00_0000 };
        return Ok(cond << 28 | base | (words as u32 & 0xFF_FFFF));
    }
    if let Some((cond, _)) = matches(m, "swi", &[]).or_else(|| matches(m, "svc", &[])) {
        count(&ops, 1, m, None)?;
        let n = value(&ops[0], address, ctx)?;
        if n > 0xFF_FFFF {
            return fail("swi number must fit in 24 bits.");
        }
        return Ok(cond << 28 | 0x0F00_0000 | n);
    }
    if m == "bkpt" {
        count(&ops, 1, m, None)?;
        ctx.require_v5("bkpt")?;
        let n = value(&ops[0], address, ctx)?;
        if n > 0xFFFF {
            return fail("bkpt number must fit in 16 bits.");
        }
        return Ok(0xE120_0070 | (n >> 4) << 8 | n & 0xF);
    }
    if let Some((cond, _)) = matches(m, "clz", &[]) {
        count(&ops, 2, m, None)?;
        ctx.require_v5("clz")?;
        return Ok(cond << 28 | 0x016F_0F10 | reg(&ops, 0)? << 12 | reg(&ops, 1)?);
    }
    const Q: [&str; 4] = ["qadd", "qsub", "qdadd", "qdsub"];
    for q in (0..4u32).rev() {
        let Some((cond, _)) = matches(m, Q[q as usize], &[]) else { continue };
        count(&ops, 3, m, None)?;
        ctx.require_v5(Q[q as usize])?;
        return Ok(cond << 28
            | 0x0100_0050
            | q << 21
            | reg(&ops, 2)? << 16
            | reg(&ops, 0)? << 12
            | reg(&ops, 1)?);
    }
    if let Some(word) = dsp_multiply(m, &ops, ctx)? {
        return Ok(word);
    }
    if let Some((cond, sfx)) = matches(m, "mla", &["", "s"]) {
        count(&ops, 4, m, None)?;
        return Ok(cond << 28
            | 0x0020_0090
            | s_bit(sfx)
            | reg(&ops, 0)? << 16
            | reg(&ops, 3)? << 12
            | reg(&ops, 2)? << 8
            | reg(&ops, 1)?);
    }
    for (name, bits) in [("umull", 0), ("umlal", 1 << 21), ("smull", 1 << 22), ("smlal", 3 << 21)] {
        let Some((cond, sfx)) = matches(m, name, &["", "s"]) else { continue };
        count(&ops, 4, m, None)?;
        return Ok(cond << 28
            | 0x0080_0090
            | bits
            | s_bit(sfx)
            | reg(&ops, 1)? << 16
            | reg(&ops, 0)? << 12
            | reg(&ops, 3)? << 8
            | reg(&ops, 2)?);
    }
    if let Some((cond, sfx)) = matches(m, "mul", &["", "s"]) {
        count(&ops, 3, m, None)?;
        return Ok(cond << 28
            | 0x90
            | s_bit(sfx)
            | reg(&ops, 0)? << 16
            | reg(&ops, 2)? << 8
            | reg(&ops, 1)?);
    }
    if let Some((cond, sfx)) = matches(m, "swp", &["b", ""]) {
        count(&ops, 3, m, None)?;
        let Some(base) = ops[2].strip_prefix('[').and_then(|o| o.strip_suffix(']')) else {
            return fail("swp needs [rn] as its third operand.");
        };
        let byte = if sfx == "b" { 1 << 22 } else { 0 };
        return Ok(cond << 28
            | 0x0100_0090
            | byte
            | register(base)? << 16
            | reg(&ops, 0)? << 12
            | reg(&ops, 1)?);
    }
    if let Some((cond, _)) = matches(m, "mrs", &[]) {
        count(&ops, 2, m, None)?;
        return Ok(cond << 28 | 0x010F_0000 | psr(&ops[1])?.0 << 22 | reg(&ops, 0)? << 12);
    }
    if let Some((cond, _)) = matches(m, "msr", &[]) {
        count(&ops, 2, m, None)?;
        let (r, mask) = psr(&ops[0])?;
        if let Some(rm) = try_register(&ops[1]) {
            return Ok(cond << 28 | 0x0120_F000 | r << 22 | mask << 16 | rm);
        }
        let Some(imm) = encode_immediate(value(&ops[1], address, ctx)?) else {
            return fail(format!("{} is not an 8-bit rotated immediate.", ops[1]));
        };
        return Ok(cond << 28 | 0x0320_F000 | r << 22 | mask << 16 | imm);
    }
    if let Some((cond, _)) = matches(m, "mrc", &[]).or_else(|| matches(m, "mcr", &[])) {
        count(&ops, 6, m, Some(5))?;
        let load = if m.starts_with("mrc") { 1 << 20 } else { 0 };
        let opc2 = if ops.len() == 6 { small(&ops[5], 7, address, ctx)? } else { 0 };
        return Ok(cond << 28
            | 0x0E00_0010
            | small(&ops[1], 7, address, ctx)? << 21
            | load
            | cop_reg(&ops[3], 'c')? << 16
            | reg(&ops, 2)? << 12
            | cop_reg(&ops[0], 'p')? << 8
            | opc2 << 5
            | cop_reg(&ops[4], 'c')?);
    }
    if let Some((cond, _)) = matches(m, "cdp", &[]) {
        count(&ops, 6, m, Some(5))?;
        let opc2 = if ops.len() == 6 { small(&ops[5], 7, address, ctx)? } else { 0 };
        return Ok(cond << 28
            | 0x0E00_0000
            | small(&ops[1], 15, address, ctx)? << 20
            | cop_reg(&ops[3], 'c')? << 16
            | cop_reg(&ops[2], 'c')? << 12
            | cop_reg(&ops[0], 'p')? << 8
            | opc2 << 5
            | cop_reg(&ops[4], 'c')?);
    }
    if m == "pld" {
        count(&ops, 1, m, None)?;
        ctx.require_v5("pld")?;
        let (word, post) = addressing(&ops[0], false, address, ctx)?;
        if post || word & 1 << 21 != 0 {
            return fail("pld takes a pre-indexed address without writeback.");
        }
        return Ok(0xF450_F000 | word);
    }

    // Block transfers.
    if let Some((cond, _)) = matches(m, "push", &[]).or_else(|| matches(m, "pop", &[])) {
        count(&ops, 1, m, None)?;
        let pop = m.starts_with("pop");
        let list = register_list(ops[0].trim_end_matches('^'))?;
        let user = if ops[0].ends_with('^') { 1 << 22 } else { 0 };
        return Ok(cond << 28 | if pop { 0x08BD_0000 } else { 0x092D_0000 } | user | list);
    }
    for load in [true, false] {
        let modes = ["ia", "ib", "da", "db", "fd", "ed", "fa", "ea", ""];
        let Some((cond, sfx)) = matches(m, if load { "ldm" } else { "stm" }, &modes) else {
            continue;
        };
        // The stack forms: full/empty, descending/ascending.
        let mode = match (sfx, load) {
            ("" | "fd", true) | ("" | "ea", false) => "ia",
            ("ed", true) | ("fa", false) => "ib",
            ("fa", true) | ("ed", false) => "da",
            ("ea", true) | ("fd", false) => "db",
            _ => sfx,
        };
        count(&ops, 2, m, None)?;
        let write_back = if ops[0].ends_with('!') { 1 << 21 } else { 0 };
        let rn = register(ops[0].trim_end_matches('!'))?;
        let caret = if ops[1].ends_with('^') { 1 << 22 } else { 0 };
        let list = register_list(ops[1].trim_end_matches('^'))?;
        let pu = match mode {
            "ia" => 0x0080_0000,
            "ib" => 0x0180_0000,
            "da" => 0,
            _ => 0x0100_0000,
        };
        let l = if load { 1 << 20 } else { 0 };
        return Ok(cond << 28 | 0x0800_0000 | pu | caret | write_back | l | rn << 16 | list);
    }

    // Loads and stores.
    if let Some(word) = load_store(m, &mut ops, address, ctx)? {
        return Ok(word);
    }

    // Shift aliases: lsl r0, r1, #2 = mov r0, r1, lsl #2.
    for shift in ["lsl", "lsr", "asr", "ror", "rrx"] {
        let Some((cond, sfx)) = matches(m, shift, &["", "s"]) else { continue };
        if shift == "rrx" {
            count(&ops, 2, m, None)?;
            return Ok(cond << 28 | 0x01A0_0060 | s_bit(sfx) | reg(&ops, 0)? << 12 | reg(&ops, 1)?);
        }
        count(&ops, 3, m, Some(2))?;
        let rm = if ops.len() == 3 { &ops[1] } else { &ops[0] };
        let amount = &ops[ops.len() - 1];
        let operand = [rm.clone(), format!("{shift} {amount}")];
        return Ok(cond << 28
            | 0x01A0_0000
            | s_bit(sfx)
            | register(&ops[0])? << 12
            | shifted_register(&operand, 0, address, ctx)?);
    }

    if let Some((cond, _)) = matches(m, "adr", &[]) {
        count(&ops, 2, m, None)?;
        let target = value(&ops[1], address, ctx)?;
        let diff = if ctx.allow_unresolved {
            0
        } else {
            i64::from(target.wrapping_sub(address.wrapping_add(8)) as i32)
        };
        let Some(imm) = encode_immediate(diff.unsigned_abs() as u32) else {
            return fail(format!(
                "adr target 0x{target:08X} is too far or not encodable; use ldr {}, ={}.",
                ops[0], ops[1]
            ));
        };
        let base = if diff < 0 { 0x024F_0000 } else { 0x028F_0000 };
        return Ok(cond << 28 | base | reg(&ops, 0)? << 12 | imm);
    }

    // Data processing.
    for (opcode, name) in ALU.iter().enumerate() {
        let Some((cond, sfx)) = matches(m, name, &["", "s"]) else { continue };
        return alu(opcode as u32, cond, sfx == "s", &ops, address, ctx, m);
    }

    if m.starts_with("ldc") || m.starts_with("stc") {
        return fail("ldc/stc are not supported (the DS has no coprocessor that uses them).");
    }
    fail(format!("Unknown ARM instruction \"{m}\"."))
}

fn alu(
    opcode: u32,
    cond: u32,
    mut s: bool,
    ops: &[String],
    address: u32,
    ctx: &Context<'_>,
    m: &str,
) -> Result<u32> {
    let compare = (8..=0xB).contains(&opcode);
    let mov = opcode == 0xD || opcode == 0xF;
    let (mut rd, mut rn) = (0, 0);
    let first;
    if compare {
        if ops.len() < 2 {
            return fail(format!("{m} needs a register and an operand."));
        }
        rn = register(&ops[0])?;
        s = true;
        first = 1;
    } else if mov {
        if ops.len() < 2 {
            return fail(format!("{m} needs a register and an operand."));
        }
        rd = register(&ops[0])?;
        first = 1;
    } else {
        if ops.len() < 2 {
            return fail(format!("{m} needs registers and an operand."));
        }
        rd = register(&ops[0])?;
        // "add r0, #1" / "add r0, r1" = "add r0, r0, ...".
        let two = ops.len() == 2 || (ops.len() == 3 && is_shift(&ops[2]));
        rn = if two { rd } else { register(&ops[1])? };
        first = if two { 1 } else { 2 };
    }
    let word = cond << 28 | u32::from(s) << 20 | rn << 16 | rd << 12;
    if ops.len() == first + 1 && is_value(&ops[first]) {
        let v = value(&ops[first], address, ctx)?;
        if let Some(imm) = encode_immediate(v) {
            return Ok(word | 1 << 25 | opcode << 21 | imm);
        }
        // The complementary instruction with the inverted or negated value.
        let alt = match opcode {
            0xD => Some((0xF, !v)),
            0xF => Some((0xD, !v)),
            0x0 => Some((0xE, !v)),
            0xE => Some((0x0, !v)),
            0x4 => Some((0x2, v.wrapping_neg())),
            0x2 => Some((0x4, v.wrapping_neg())),
            0xA => Some((0xB, v.wrapping_neg())),
            0xB => Some((0xA, v.wrapping_neg())),
            0x5 => Some((0x6, !v)),
            0x6 => Some((0x5, !v)),
            _ => None,
        };
        if let Some((other, imm)) = alt.and_then(|(o, a)| encode_immediate(a).map(|i| (o, i))) {
            return Ok(word | 1 << 25 | other << 21 | imm);
        }
        if ctx.allow_unresolved {
            return Ok(word | 1 << 25 | opcode << 21);
        }
        return fail(format!(
            "#0x{v:X} can't be encoded as an ARM immediate (an 8-bit value rotated by an even \
             amount). Use ldr rX, =value or build it with mov + orr."
        ));
    }
    Ok(word | opcode << 21 | shifted_register(ops, first, address, ctx)?)
}

fn is_shift(op: &str) -> bool {
    let lower = op.trim().to_lowercase();
    lower == "rrx" || SHIFTS.iter().any(|s| lower.starts_with(&format!("{s} ")))
}

/// `rm`, `rm, lsl #n`, `rm, lsl rs` or `rm, rrx` (operands from `first`)
/// as bits 11-0.
fn shifted_register(ops: &[String], first: usize, address: u32, ctx: &Context<'_>) -> Result<u32> {
    let rm = register(&ops[first])?;
    if ops.len() == first + 1 {
        return Ok(rm);
    }
    if ops.len() != first + 2 {
        return fail("Too many operands.");
    }
    let shift = ops[first + 1].trim().to_lowercase();
    if shift == "rrx" {
        return Ok(rm | 3 << 5);
    }
    let Some(kind) = SHIFTS.iter().position(|n| shift.starts_with(n)).filter(|_| shift.len() >= 4)
    else {
        return fail(format!(
            "Expected a shift (lsl, lsr, asr, ror, rrx), got \"{}\".",
            ops[first + 1]
        ));
    };
    let kind = kind as u32;
    let amount_text = shift[3..].trim();
    if let Some(rs) = try_register(amount_text) {
        return Ok(rm | kind << 5 | 1 << 4 | rs << 8);
    }
    let amount = value(amount_text, address, ctx)?;
    match amount {
        0 if kind == 0 => Ok(rm),
        0 => fail(format!("{} #0 is not valid; leave the shift out.", SHIFTS[kind as usize])),
        32 if kind == 1 || kind == 2 => Ok(rm | kind << 5),
        32.. => fail(format!("Shift amount {amount} is out of range.")),
        _ => Ok(rm | kind << 5 | amount << 7),
    }
}

fn load_store(
    m: &str,
    ops: &mut Vec<String>,
    address: u32,
    ctx: &mut Context<'_>,
) -> Result<Option<u32>> {
    for load in [true, false] {
        let suffixes = ["bt", "sh", "sb", "b", "t", "h", "d", ""];
        let Some((cond, sfx)) = matches(m, if load { "ldr" } else { "str" }, &suffixes) else {
            continue;
        };
        if !load && (sfx == "sh" || sfx == "sb") {
            return fail(format!("{m}: there is no signed store."));
        }
        if ops.len() < 2 {
            return fail(format!("{m} needs a register and an address."));
        }
        let rd = reg(ops, 0)?;
        // "ldrd r0, r1, [r2]": the second register is implied (rd + 1).
        if sfx == "d" {
            if let Some(second) = try_register(&ops[1]) {
                if second != rd + 1 {
                    return fail(format!("{m}: the second register must be r{}.", rd + 1));
                }
                ops.remove(1);
            }
        }
        // A post-indexed offset ("[r1], #4", "[r1], -r2, lsl #2") was split at its commas.
        if ops.len() > 2 {
            let rest = ops[1..].join(", ");
            ops.truncate(1);
            ops.push(rest);
        }
        let l = if load { 1 << 20 } else { 0 };
        if matches!(sfx, "sh" | "sb" | "h" | "d") {
            if sfx == "d" {
                ctx.require_v5(m)?;
                if rd & 1 != 0 || rd == 14 {
                    return fail(format!("{m} needs an even first register below lr."));
                }
            }
            let sh = match sfx {
                "h" => 1,
                "sb" => 2,
                "sh" => 3,
                _ if load => 2,
                _ => 3,
            };
            let l = if sfx == "d" { 0 } else { l };
            let word = halfword_addressing(&ops[1], address, ctx)?;
            return Ok(Some(cond << 28 | word | l | rd << 12 | sh << 5 | 0x90));
        }
        if let Some(literal) = ops[1].strip_prefix('=') {
            if !load || !sfx.is_empty() {
                return fail("Only ldr can load a =literal.");
            }
            let v = value(literal, address, ctx)?;
            return literal_load(cond, rd, v, address, ctx).map(Some);
        }
        let (mode, _) = addressing(&ops[1], sfx.contains('t'), address, ctx)?;
        let byte = if sfx.contains('b') { 1 << 22 } else { 0 };
        return Ok(Some(cond << 28 | 0x0400_0000 | mode | byte | l | rd << 12));
    }
    Ok(None)
}

fn literal_load(cond: u32, rd: u32, v: u32, address: u32, ctx: &mut Context<'_>) -> Result<u32> {
    let Some(allocate) = ctx.literal.as_mut() else {
        if let Some(imm) = encode_immediate(v) {
            return Ok(cond << 28 | 0x03A0_0000 | rd << 12 | imm);
        }
        if let Some(imm) = encode_immediate(!v) {
            return Ok(cond << 28 | 0x03E0_0000 | rd << 12 | imm);
        }
        return fail(format!("=0x{v:X} needs a literal pool here."));
    };
    let slot = allocate(v);
    let diff = if ctx.allow_unresolved {
        0
    } else {
        i64::from(slot.wrapping_sub(address.wrapping_add(8)) as i32)
    };
    if diff.abs() >= 4096 {
        return fail(format!(
            "The literal pool at 0x{slot:08X} is more than 4 KB away; place a pool closer."
        ));
    }
    let up = if diff >= 0 { 1 << 23 } else { 0 };
    Ok(cond << 28 | 0x051F_0000 | up | rd << 12 | diff.unsigned_abs() as u32)
}

/// The bracketed part of an address operand and what follows it.
fn brackets(text: &str) -> Result<(Vec<String>, &str)> {
    if !text.starts_with('[') {
        return fail(format!("Expected an address like [r0, #4], got \"{text}\"."));
    }
    let Some(close) = text.find(']') else {
        return fail(format!("Missing ] in \"{text}\"."));
    };
    let parts = inner(&text[1..close])?;
    if parts.is_empty() {
        return fail(format!("Bad address \"{text}\"."));
    }
    Ok((parts, text[close + 1..].trim()))
}

/// Word/byte addressing (bits 25-16 and 11-0 with P/U/W): `[rn]`,
/// `[rn, #±imm]{!}`, `[rn, ±rm{, shift}]{!}`, `[rn], #±imm`,
/// `[rn], ±rm{, shift}`, or `[address]` (PC-relative). `translate`
/// (ldrt/strt) forces post-indexing with W set. Also says whether it is
/// post-indexed.
fn addressing(text: &str, translate: bool, address: u32, ctx: &Context<'_>) -> Result<(u32, bool)> {
    let text = text.trim();
    let (parts, after) = brackets(text)?;
    let mut write_back = after == "!";
    if parts.len() == 1 && try_register(&parts[0]).is_none() {
        // [label]: PC-relative.
        if !after.is_empty() {
            return fail("A PC-relative address can't have writeback or a post offset.");
        }
        let target = value(&parts[0], address, ctx)?;
        let diff = if ctx.allow_unresolved {
            0
        } else {
            i64::from(target.wrapping_sub(address.wrapping_add(8)) as i32)
        };
        if diff.abs() >= 4096 {
            return fail(format!(
                "0x{target:08X} is more than 4 KB from this instruction; use ldr rX, =address \
                 first."
            ));
        }
        let up = if diff >= 0 { 1 << 23 } else { 0 };
        return Ok((0x0100_0000 | up | 15 << 16 | diff.unsigned_abs() as u32, false));
    }
    let rn = register(&parts[0])?;
    let (offset, post) = if let Some(rest) = after.strip_prefix(',') {
        if parts.len() != 1 {
            return fail(format!("Bad address \"{text}\"."));
        }
        (inner(rest)?, true)
    } else if after.is_empty() || write_back {
        (parts[1..].to_vec(), false)
    } else {
        return fail(format!("Unexpected \"{after}\" after the address."));
    };
    let mut pre = !post;
    if translate {
        if pre && !offset.is_empty() {
            return fail("ldrt/strt only take post-indexed addresses: [rn], #offset.");
        }
        pre = false;
        write_back = true;
    } else if post {
        write_back = false;
    }
    let word = u32::from(pre) << 24 | u32::from(write_back) << 21 | rn << 16;
    let Some(first) = offset.first() else {
        return Ok((word | 1 << 23, post));
    };
    let minus = first.starts_with('-');
    let r = first.trim_start_matches(['-', '+']).trim();
    if try_register(r).is_some() {
        let mut shift_ops = vec![r.to_owned()];
        shift_ops.extend_from_slice(&offset[1..]);
        let shifted = shifted_register(&shift_ops, 0, address, ctx)?;
        if shifted & 0x10 != 0 {
            return fail("Address offsets can't be shifted by a register.");
        }
        let up = if minus { 0 } else { 1 << 23 };
        return Ok((word | 1 << 25 | up | shifted, post));
    }
    if offset.len() != 1 {
        return fail(format!("Bad address offset in \"{text}\"."));
    }
    let v = value(first, address, ctx)? as i32;
    if v <= -4096 || v >= 4096 {
        return fail(format!("Offset {v} is out of range (-4095..4095)."));
    }
    let up = if v >= 0 { 1 << 23 } else { 0 };
    Ok((word | up | v.unsigned_abs(), post))
}

/// Halfword, signed and doubleword addressing: an 8-bit immediate or a
/// register, no shifts (bits 24-16, 11-8 and 3-0).
fn halfword_addressing(text: &str, address: u32, ctx: &Context<'_>) -> Result<u32> {
    let text = text.trim();
    let (parts, after) = brackets(text)?;
    let write_back = after == "!";
    let split = |abs: u32| (abs & 0xF0) << 4 | abs & 0xF;
    if parts.len() == 1 && try_register(&parts[0]).is_none() {
        let target = value(&parts[0], address, ctx)?;
        let diff = if ctx.allow_unresolved {
            0
        } else {
            i64::from(target.wrapping_sub(address.wrapping_add(8)) as i32)
        };
        if diff.abs() >= 256 {
            return fail(format!("0x{target:08X} is more than 255 bytes away."));
        }
        let up = if diff >= 0 { 1 << 23 } else { 0 };
        return Ok(0x0140_0000 | up | 15 << 16 | split(diff.unsigned_abs() as u32));
    }
    let rn = register(&parts[0])?;
    let post = after.starts_with(',');
    let offset = if post { inner(&after[1..])? } else { parts[1..].to_vec() };
    if !post && !after.is_empty() && !write_back {
        return fail(format!("Unexpected \"{after}\" after the address."));
    }
    let word = u32::from(!post) << 24 | u32::from(write_back && !post) << 21 | rn << 16;
    let Some(first) = offset.first() else {
        return Ok(word | 1 << 23 | 1 << 22);
    };
    if offset.len() != 1 {
        return fail("Halfword addresses can't use a shifted register.");
    }
    let minus = first.starts_with('-');
    if let Some(rm) = try_register(first.trim_start_matches(['-', '+']).trim()) {
        return Ok(word | if minus { 0 } else { 1 << 23 } | rm);
    }
    let v = value(first, address, ctx)? as i32;
    if v <= -256 || v >= 256 {
        return fail(format!("Offset {v} is out of range (-255..255)."));
    }
    let up = if v >= 0 { 1 << 23 } else { 0 };
    Ok(word | up | 1 << 22 | split(v.unsigned_abs()))
}

/// The ARMv5TE DSP multiplies: smla<x><y>, smlal<x><y>, smlaw<y>,
/// smulw<y>, smul<x><y>.
fn dsp_multiply(m: &str, ops: &[String], ctx: &Context<'_>) -> Result<Option<u32>> {
    let xy = ["bb", "tb", "bt", "tt"];
    let xy_bits = |s: &str| {
        let b = s.as_bytes();
        u32::from(b[0] == b't') << 5 | u32::from(b[1] == b't') << 6
    };
    let y_bit = |s: &str| u32::from(s == "t") << 6;
    if let Some((cond, sfx)) = matches(m, "smlal", &xy) {
        count(ops, 4, m, None)?;
        ctx.require_v5(m)?;
        return Ok(Some(
            cond << 28
                | 0x0140_0080
                | reg(ops, 1)? << 16
                | reg(ops, 0)? << 12
                | reg(ops, 3)? << 8
                | xy_bits(sfx)
                | reg(ops, 2)?,
        ));
    }
    if let Some((cond, sfx)) = matches(m, "smla", &xy) {
        count(ops, 4, m, None)?;
        ctx.require_v5(m)?;
        return Ok(Some(
            cond << 28
                | 0x0100_0080
                | reg(ops, 0)? << 16
                | reg(ops, 3)? << 12
                | reg(ops, 2)? << 8
                | xy_bits(sfx)
                | reg(ops, 1)?,
        ));
    }
    if let Some((cond, sfx)) = matches(m, "smlaw", &["b", "t"]) {
        count(ops, 4, m, None)?;
        ctx.require_v5(m)?;
        return Ok(Some(
            cond << 28
                | 0x0120_0080
                | reg(ops, 0)? << 16
                | reg(ops, 3)? << 12
                | reg(ops, 2)? << 8
                | y_bit(sfx)
                | reg(ops, 1)?,
        ));
    }
    if let Some((cond, sfx)) = matches(m, "smulw", &["b", "t"]) {
        count(ops, 3, m, None)?;
        ctx.require_v5(m)?;
        return Ok(Some(
            cond << 28
                | 0x0120_00A0
                | reg(ops, 0)? << 16
                | reg(ops, 2)? << 8
                | y_bit(sfx)
                | reg(ops, 1)?,
        ));
    }
    if let Some((cond, sfx)) = matches(m, "smul", &xy) {
        count(ops, 3, m, None)?;
        ctx.require_v5(m)?;
        return Ok(Some(
            cond << 28
                | 0x0160_0080
                | reg(ops, 0)? << 16
                | reg(ops, 2)? << 8
                | xy_bits(sfx)
                | reg(ops, 1)?,
        ));
    }
    Ok(None)
}

fn small(text: &str, max: u32, address: u32, ctx: &Context<'_>) -> Result<u32> {
    let v = value(text, address, ctx)?;
    if v > max {
        return fail(format!("{text} must be 0-{max}."));
    }
    Ok(v)
}

/// `p15` / `c7` (or a bare number).
fn cop_reg(text: &str, prefix: char) -> Result<u32> {
    let t = text.trim().to_lowercase();
    let digits = t.strip_prefix(prefix).filter(|d| !d.is_empty()).unwrap_or(&t);
    match digits.parse::<u32>() {
        Ok(n) if n < 16 && digits.bytes().all(|b| b.is_ascii_digit()) => Ok(n),
        _ => fail(format!("Expected {prefix}0-{prefix}15, got \"{text}\".")),
    }
}

/// `cpsr`, `spsr`, `cpsr_fc`, `cpsr_all`, `cpsr_flg`: the R bit and the
/// field mask (fsxc).
fn psr(text: &str) -> Result<(u32, u32)> {
    let t = text.trim().to_lowercase();
    let r = if t.starts_with("spsr") {
        1
    } else if t.starts_with("cpsr") {
        0
    } else {
        return fail(format!("Expected cpsr or spsr, got \"{text}\"."));
    };
    if t.len() == 4 {
        return Ok((r, 9)); // "cpsr" alone means the control and flags fields
    }
    let fields = t[4..].trim_start_matches('_');
    let mask = match fields {
        "all" => 9,
        "flg" => 8,
        "ctl" => 1,
        _ => {
            let mut mask = 0;
            for c in fields.chars() {
                mask |= match c {
                    'f' => 8,
                    's' => 4,
                    'x' => 2,
                    'c' => 1,
                    _ => return fail(format!("Bad PSR field \"{text}\".")),
                };
            }
            mask
        }
    };
    Ok((r, mask))
}
