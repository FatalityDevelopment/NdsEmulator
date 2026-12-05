//! Thumb state: one instruction, a halfword (two for a BL/BLX pair).
//!
//! Register-to-register mov/add without `s` assemble to the high-register
//! form (no flags), as the disassembler prints them; `movs r0, r1` is
//! `lsls r0, r1, #0`, and `cmp r0, r1` with two low registers is the ALU
//! compare. The `s` suffix is optional where the instruction always sets
//! the flags.

use super::{
    Context, Result, branch_offset, fail, inner, is_value, low_register, register, register_list,
    split, try_register, value,
};

const ALU: [&str; 16] = [
    "and", "eor", "lsl", "lsr", "asr", "adc", "sbc", "ror", "tst", "neg", "cmp", "cmn", "orr",
    "mul", "bic", "mvn",
];
const CONDITIONS: [&str; 14] =
    ["eq", "ne", "cs", "cc", "mi", "pl", "vs", "vc", "hi", "ls", "ge", "lt", "gt", "le"];

/// Assembles one Thumb instruction at `address`: its 2 bytes (4 for
/// bl/blx to an address), little-endian.
///
/// # Errors
///
/// When the line is not an instruction the CPU has, or an operand does not
/// fit its field.
pub fn assemble_thumb(line: &str, address: u32, ctx: &mut Context<'_>) -> Result<Vec<u8>> {
    let (mnemonic, ops) = split(line)?;
    if mnemonic.is_empty() {
        return fail("Empty line.");
    }
    let halves = encode(&mnemonic, ops, address, ctx)?;
    Ok(halves.iter().flat_map(|h| h.to_le_bytes()).collect())
}

fn count(ops: &[String], n: usize, m: &str) -> Result<()> {
    if ops.len() != n {
        return fail(format!(
            "{m} takes {n} operand{}, got {}.",
            if n == 1 { "" } else { "s" },
            ops.len()
        ));
    }
    Ok(())
}

fn byte(text: &str, address: u32, ctx: &Context<'_>, m: &str) -> Result<u16> {
    let v = value(text, address, ctx)?;
    if v > 0xFF {
        return fail(format!("{m} number must fit in 8 bits."));
    }
    Ok(v as u16)
}

fn encode(m: &str, ops: Vec<String>, address: u32, ctx: &mut Context<'_>) -> Result<Vec<u16>> {
    let one = |h: u32| Ok(vec![h as u16]);
    match m {
        "undefined" => {
            count(&ops, 1, m)?;
            return one(value(&ops[0], address, ctx)? & 0xFFFF);
        }
        "nop" => {
            count(&ops, 0, m)?;
            return one(0x46C0);
        }
        "swi" | "svc" => {
            count(&ops, 1, m)?;
            return Ok(vec![0xDF00 | byte(&ops[0], address, ctx, m)?]);
        }
        "bkpt" => {
            count(&ops, 1, m)?;
            ctx.require_v5(m)?;
            return Ok(vec![0xBE00 | byte(&ops[0], address, ctx, m)?]);
        }
        "bx" => {
            count(&ops, 1, m)?;
            return one(0x4700 | register(&ops[0])? << 3);
        }
        "blx" if ops.first().is_some_and(|o| try_register(o).is_some()) => {
            count(&ops, 1, m)?;
            ctx.require_v5(m)?;
            return one(0x4780 | register(&ops[0])? << 3);
        }
        "bl" | "blx" => return long_branch(m == "blx", &ops, address, ctx),
        "b" => {
            count(&ops, 1, m)?;
            let target = value(&ops[0], address, ctx)?;
            let offset = branch_offset(target, address.wrapping_add(4), 2, 11, ctx, "b")?;
            return one(0xE000 | (offset as u32 & 0x7FF));
        }
        "push" | "pop" => {
            count(&ops, 1, m)?;
            let pop = m == "pop";
            let list = register_list(&ops[0])?;
            let extra = if pop { 0x8000 } else { 0x4000 };
            if list & !(0xFF | extra) != 0 {
                return fail(format!(
                    "Thumb {m} takes r0-r7{}.",
                    if pop { " and pc" } else { " and lr" }
                ));
            }
            let base = if pop { 0xBC00 } else { 0xB400 };
            let high = if list & extra != 0 { 0x100 } else { 0 };
            return one(base | high | list & 0xFF);
        }
        "ldmia" | "stmia" | "ldm" | "stm" | "ldmfd" | "stmea" => {
            count(&ops, 2, m)?;
            let load = m.starts_with("ld");
            let rb = low_register(ops[0].trim_end_matches('!'))?;
            let list = register_list(&ops[1])?;
            if list > 0xFF {
                return fail(format!("Thumb {m} takes r0-r7."));
            }
            return one(if load { 0xC800 } else { 0xC000 } | rb << 8 | list);
        }
        "adr" => {
            count(&ops, 2, m)?;
            let rd = low_register(&ops[0])?;
            let target = value(&ops[1], address, ctx)?;
            return one(0xA000 | rd << 8 | pc_relative(target, address, ctx, m)?);
        }
        _ => {}
    }
    if let Some(cond) = m
        .strip_prefix('b')
        .filter(|c| c.len() == 2)
        .and_then(|c| CONDITIONS.iter().position(|&x| x == c))
    {
        count(&ops, 1, m)?;
        let target = value(&ops[0], address, ctx)?;
        let offset = branch_offset(target, address.wrapping_add(4), 2, 8, ctx, m)?;
        return one(0xD000 | (cond as u32) << 8 | (offset as u32 & 0xFF));
    }
    if let Some(h) = load_store(m, &ops, address, ctx)? {
        return one(h);
    }
    one(arithmetic(m, ops, address, ctx)?)
}

fn arithmetic(m: &str, mut ops: Vec<String>, address: u32, ctx: &Context<'_>) -> Result<u32> {
    let s = (m.ends_with('s') && m.len() == 4)
        || matches!(m, "adds" | "subs" | "movs" | "negs" | "rsbs" | "muls");
    let mut name = if s { &m[..m.len() - 1] } else { m };
    let Some(last) = ops.last().cloned() else {
        return fail(format!("{m} needs operands."));
    };
    let r0 = try_register(&ops[0]);

    // sp/pc arithmetic and the high-register forms.
    if matches!(name, "add" | "sub")
        && ops.len() >= 2
        && r0 == Some(13)
        && (ops.len() == 2 || try_register(&ops[1]) == Some(13))
        && is_value(&last)
    {
        let mut v = value(&last, address, ctx)? as i32;
        if name == "sub" {
            v = v.wrapping_neg();
        }
        let magnitude = v.unsigned_abs();
        if magnitude % 4 != 0 || magnitude > 508 {
            return fail("add sp needs a multiple of 4 from -508 to 508.");
        }
        // "#-0x0" keeps its sign bit.
        let negative = v < 0 || (v == 0 && (name == "sub") != last.contains('-'));
        return Ok(0xB000 | if negative { 0x80 } else { 0 } | magnitude >> 2);
    }
    if name == "add"
        && ops.len() == 3
        && matches!(try_register(&ops[1]), Some(13 | 15))
        && is_value(&ops[2])
    {
        let rd = low_register(&ops[0])?;
        let sp = register(&ops[1])? == 13;
        let v = value(&ops[2], address, ctx)?;
        if v % 4 != 0 || v > 1020 {
            return fail(format!("add {} needs a multiple of 4 from 0 to 1020.", ops[1]));
        }
        return Ok(if sp { 0xA800 } else { 0xA000 } | rd << 8 | v >> 2);
    }
    if !s && matches!(name, "add" | "mov" | "cmp") && ops.len() == 2 {
        if let (Some(hd), Some(hs)) = (r0, try_register(&ops[1])) {
            if name != "cmp" || hd > 7 || hs > 7 {
                let op = match name {
                    "add" => 0,
                    "cmp" => 1,
                    _ => 2,
                };
                return Ok(0x4400 | op << 8 | (hd & 8) << 4 | hs << 3 | hd & 7);
            }
        }
    }

    // Shifts by an immediate: lsl/lsr/asr rd, rs, #n (and movs rd, rs = lsls #0).
    if matches!(name, "lsl" | "lsr" | "asr") && ops.len() == 3 && is_value(&ops[2]) {
        let kind = match name {
            "lsl" => 0,
            "lsr" => 1,
            _ => 2,
        };
        let amount = value(&ops[2], address, ctx)?;
        if if kind == 0 { amount > 31 } else { amount == 0 || amount > 32 } {
            return fail(format!("{m} #{amount} is out of range."));
        }
        return Ok(kind << 11
            | (amount & 0x1F) << 6
            | low_register(&ops[1])? << 3
            | low_register(&ops[0])?);
    }
    if name == "mov" && ops.len() == 2 && try_register(&ops[1]).is_some() {
        return Ok(low_register(&ops[1])? << 3 | low_register(&ops[0])?);
    }

    // Immediate forms.
    if matches!(name, "add" | "sub" | "mov" | "cmp") && is_value(&last) {
        let rd = low_register(&ops[0])?;
        let v = value(&last, address, ctx)?;
        if ops.len() == 3 && matches!(name, "add" | "sub") {
            let rs = low_register(&ops[1])?;
            if v < 8 {
                let sub = if name == "sub" { 0x200 } else { 0 };
                return Ok(0x1C00 | sub | v << 6 | rs << 3 | rd);
            }
            if rs != rd {
                return fail(format!(
                    "{m} {}, {}, #{v}: a 3-register-style immediate must be 0-7.",
                    ops[0], ops[1]
                ));
            }
        } else if ops.len() != 2 {
            return fail(format!("{m} takes 2 operands."));
        }
        if v > 0xFF {
            return fail(format!("#{v} doesn't fit in 8 bits."));
        }
        let op = match name {
            "mov" => 0,
            "cmp" => 1,
            "add" => 2,
            _ => 3,
        };
        return Ok(0x2000 | op << 11 | rd << 8 | v);
    }

    // add/sub rd, rs, rn.
    if matches!(name, "add" | "sub") && ops.len() == 3 {
        let sub = if name == "sub" { 0x200 } else { 0 };
        return Ok(0x1800
            | sub
            | low_register(&ops[2])? << 6
            | low_register(&ops[1])? << 3
            | low_register(&ops[0])?);
    }
    if name == "add" && s && ops.len() == 2 {
        let rd = low_register(&ops[0])?;
        return Ok(0x1800 | low_register(&ops[1])? << 6 | rd << 3 | rd);
    }

    // "rsbs rd, rm, #0" = neg.
    if name == "rsb" && ops.len() == 3 && is_value(&ops[2]) && value(&ops[2], address, ctx)? == 0 {
        name = "neg";
        ops.truncate(2);
    }
    // "muls rd, rm, rd".
    if name == "mul" && ops.len() == 3 {
        if register(&ops[2])? != register(&ops[0])? {
            return fail("Thumb muls needs rd, rm, rd.");
        }
        ops.truncate(2);
    }
    let Some(alu) = ALU.iter().position(|&a| a == name) else {
        return fail(format!("Unknown Thumb instruction \"{m}\"."));
    };
    count(&ops, 2, m)?;
    Ok(0x4000 | (alu as u32) << 6 | low_register(&ops[1])? << 3 | low_register(&ops[0])?)
}

fn load_store(m: &str, ops: &[String], address: u32, ctx: &mut Context<'_>) -> Result<Option<u32>> {
    if !matches!(m, "str" | "strb" | "strh" | "ldr" | "ldrb" | "ldrh" | "ldrsb" | "ldrsh") {
        return Ok(None);
    }
    count(ops, 2, m)?;
    let rd = low_register(&ops[0])?;
    let a = ops[1].trim();
    if let Some(literal) = a.strip_prefix('=') {
        if m != "ldr" {
            return fail("Only ldr can load a =literal.");
        }
        let v = value(literal, address, ctx)?;
        let Some(allocate) = ctx.literal.as_mut() else {
            if v <= 0xFF {
                return Ok(Some(0x2000 | rd << 8 | v));
            }
            return fail(format!("=0x{v:X} needs a literal pool here."));
        };
        let slot = allocate(v);
        return Ok(Some(0x4800 | rd << 8 | pc_relative(slot, address, ctx, "ldr =")?));
    }
    let Some(inside) = a.strip_prefix('[').and_then(|x| x.strip_suffix(']')) else {
        return fail(format!("Expected an address like [r0, #4], got \"{a}\"."));
    };
    let parts = inner(inside)?;
    if parts.is_empty() {
        return fail(format!("Bad address \"{a}\"."));
    }
    if parts.len() == 1 && try_register(&parts[0]).is_none() {
        if m != "ldr" {
            return fail("Only ldr can load from a PC-relative address.");
        }
        let target = value(&parts[0], address, ctx)?;
        return Ok(Some(0x4800 | rd << 8 | pc_relative(target, address, ctx, m)?));
    }
    let rb = register(&parts[0])?;
    if let Some(ro) = parts.get(1).filter(|_| parts.len() == 2).and_then(|p| try_register(p)) {
        if rb > 7 || ro > 7 {
            return fail("Register offsets need low registers.");
        }
        let names = ["str", "strh", "strb", "ldrsb", "ldr", "ldrh", "ldrb", "ldrsh"];
        let op = names.iter().position(|&n| n == m).unwrap_or(0) as u32;
        return Ok(Some(0x5000 | op << 9 | ro << 6 | rb << 3 | rd));
    }
    if parts.len() > 2 {
        return fail(format!("Bad address \"{a}\"."));
    }
    let offset = match parts.get(1) {
        Some(p) => value(p, address, ctx)?,
        None => 0,
    };
    if rb == 13 || rb == 15 {
        if !matches!(m, "ldr" | "str") || (rb == 15 && m == "str") {
            return fail(format!("{m} can't use [{}, #imm].", parts[0]));
        }
        if offset % 4 != 0 || offset > 1020 {
            return fail("The offset must be a multiple of 4 from 0 to 1020.");
        }
        let base = match (rb, m) {
            (13, "ldr") => 0x9800,
            (13, _) => 0x9000,
            _ => 0x4800,
        };
        return Ok(Some(base | rd << 8 | offset >> 2));
    }
    if rb > 7 {
        return fail("Thumb loads and stores need a low base register (or sp/pc).");
    }
    if matches!(m, "ldrsb" | "ldrsh") {
        return fail(format!("{m} only has a register offset: [rb, ro]."));
    }
    let scale = match m {
        "ldr" | "str" => 4,
        "ldrh" | "strh" => 2,
        _ => 1,
    };
    if offset % scale != 0 || offset / scale > 31 {
        return fail(format!("{m} offset must be a multiple of {scale} from 0 to {}.", 31 * scale));
    }
    let base = match m {
        "str" => 0x6000,
        "ldr" => 0x6800,
        "strb" => 0x7000,
        "ldrb" => 0x7800,
        "strh" => 0x8000,
        _ => 0x8800,
    };
    Ok(Some(base | (offset / scale) << 6 | rb << 3 | rd))
}

fn long_branch(
    exchange: bool,
    ops: &[String],
    address: u32,
    ctx: &Context<'_>,
) -> Result<Vec<u16>> {
    let m = if exchange { "blx" } else { "bl" };
    count(ops, 1, m)?;
    if exchange {
        ctx.require_v5("blx")?;
    }
    let target = value(&ops[0], address, ctx)?;
    // BLX clears bit 1 of the result, so it counts from the word-aligned PC.
    let origin = if exchange { address.wrapping_add(4) & !3 } else { address.wrapping_add(4) };
    if exchange && !ctx.allow_unresolved && target & 3 != 0 {
        return fail(format!("blx target 0x{target:08X} must be word-aligned (ARM code)."));
    }
    let halves = branch_offset(target, origin, 2, 22, ctx, m)? as u32;
    let low = if exchange { 0xE800 } else { 0xF800 };
    Ok(vec![(0xF000 | (halves >> 11) & 0x7FF) as u16, (low | halves & 0x7FF) as u16])
}

fn pc_relative(target: u32, address: u32, ctx: &Context<'_>, what: &str) -> Result<u32> {
    if ctx.allow_unresolved {
        return Ok(0);
    }
    let origin = address.wrapping_add(4) & !3;
    let diff = i64::from(target) - i64::from(origin);
    if !(0..=1020).contains(&diff) || diff % 4 != 0 {
        return fail(format!(
            "{what}: 0x{target:08X} must be word-aligned and 0-1020 bytes after 0x{origin:08X}."
        ));
    }
    Ok((diff >> 2) as u32)
}
