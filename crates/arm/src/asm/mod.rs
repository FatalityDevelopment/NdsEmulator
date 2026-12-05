//! ARM and Thumb assemblers, one instruction per call: the inverse of
//! [`crate::disassemble_arm`] / [`crate::disassemble_thumb`], for Code
//! Designer Script and the debugger.
//!
//! They read what the disassembler prints (absolute branch targets,
//! `ldr r0, [0x02000108]` for PC-relative loads, `undefined 0x...`) and the
//! usual hand-written forms: either suffix order (`addeqs` / `addseq`,
//! `ldreqb` / `ldrbeq`, `ldmeqia` / `ldmiaeq`), immediates as `#0x10`,
//! `#16`, `#-4` or `$10`, labels through [`Context::resolve`], `push`/`pop`,
//! `nop`, `lsl r0, r1, #2`, `adr`, `svc`, `ldmfd`, and `ldr r0, =value` (a
//! literal pool word from [`Context::literal`], or mov/mvn when there is
//! no pool). An ARM immediate that does not fit is retried with the
//! complementary instruction (mov/mvn, add/sub, and/bic, cmp/cmn,
//! adc/sbc). PC-relative values count from the instruction + 8 (ARM) or
//! + 4 (Thumb). [`Model::Arm7`] (ARMv4T) refuses the ARMv5 instructions.
//!
//! Ported from Px86's `ArmAssembler` / `ThumbAssembler` (Code Designer
//! NDS), whose encodings were checked against llvm-mc.
//!
//! Reference: ARM Architecture Reference Manual (ARMv5TE) A3-A7; GBATEK
//! "ARM CPU Instruction Summary" and "THUMB Instruction Set".

mod arm;
mod thumb;

pub use arm::{assemble_arm, encode_immediate};
pub use thumb::assemble_thumb;

use crate::Model;

/// Why a line did not assemble, for people.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AsmError(pub String);

impl std::fmt::Display for AsmError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for AsmError {}

type Result<T> = std::result::Result<T, AsmError>;

fn fail<T>(message: impl Into<String>) -> Result<T> {
    Err(AsmError(message.into()))
}

/// Looks a label or constant up: its value, or `None` when it is unknown.
pub type Resolve<'a> = &'a dyn Fn(&str) -> Option<u32>;

/// What the assembler needs from its caller.
pub struct Context<'a> {
    /// The CPU: [`Model::Arm7`] (ARMv4T) refuses blx, clz, q*, smla*,
    /// ldrd/strd, pld and bkpt.
    pub model: Model,
    /// A label's or constant's value, or `None` when it is unknown.
    pub resolve: Option<Resolve<'a>>,
    /// The size pass: unknown symbols count as the instruction's own
    /// address and range checks are skipped, so every instruction gets its
    /// final size before the labels are known.
    pub allow_unresolved: bool,
    /// `ldr rX, =value`: the address of the pool word that will hold the
    /// value. Without it the value must fit a mov/mvn (ARM) or 0-255
    /// (Thumb).
    pub literal: Option<&'a mut dyn FnMut(u32) -> u32>,
}

impl Context<'_> {
    /// Plain assembly for `model`: no labels, no literal pool.
    #[must_use]
    pub fn new(model: Model) -> Self {
        Self { model, resolve: None, allow_unresolved: false, literal: None }
    }

    fn require_v5(&self, what: &str) -> Result<()> {
        if self.model == Model::Arm7 {
            return fail(format!("{what} needs ARMv5 (the ARM9); the ARM7 is ARMv4T."));
        }
        Ok(())
    }
}

const CONDITIONS: [&str; 15] =
    ["eq", "ne", "cs", "cc", "mi", "pl", "vs", "vc", "hi", "ls", "ge", "lt", "gt", "le", "al"];

/// A condition suffix's code: `""` and `"al"` are 14, `"hs"`/`"lo"` are
/// accepted.
fn condition(s: &str) -> Option<u32> {
    match s {
        "" | "al" => Some(14),
        "hs" => Some(2),
        "lo" => Some(3),
        _ => CONDITIONS.iter().position(|&c| c == s).map(|i| i as u32),
    }
}

/// `mnemonic operands` split, the operands at top-level commas (not inside
/// `[]`, `{}` or `()`); the mnemonic lowercased.
fn split(line: &str) -> Result<(String, Vec<String>)> {
    let text = line.trim();
    let end = text.find(char::is_whitespace).unwrap_or(text.len());
    let mnemonic = text[..end].to_lowercase();
    let rest = text[end..].trim();
    let mut ops = Vec::new();
    if rest.is_empty() {
        return Ok((mnemonic, ops));
    }
    let (mut depth, mut start) = (0i32, 0);
    for (i, c) in rest.char_indices() {
        match c {
            '[' | '{' | '(' => depth += 1,
            ']' | '}' | ')' => depth -= 1,
            ',' if depth == 0 => {
                ops.push(rest[start..i].trim().to_owned());
                start = i + 1;
            }
            _ => {}
        }
    }
    ops.push(rest[start..].trim().to_owned());
    if ops.iter().any(String::is_empty) {
        return fail("Empty operand.");
    }
    Ok((mnemonic, ops))
}

/// The operands inside brackets (`r1, #4` of `[r1, #4]`).
fn inner(text: &str) -> Result<Vec<String>> {
    Ok(split(&format!("x {text}"))?.1)
}

/// A register's number: `r0`-`r15`, `sp`, `lr`, `pc`, `ip`, `fp`, `sl`,
/// `sb`.
#[must_use]
pub fn try_register(s: &str) -> Option<u32> {
    let r = s.trim().to_lowercase();
    match r.as_str() {
        "sp" => Some(13),
        "lr" => Some(14),
        "pc" => Some(15),
        "ip" => Some(12),
        "fp" => Some(11),
        "sl" => Some(10),
        "sb" => Some(9),
        _ if (r.len() == 2 || r.len() == 3)
            && r.starts_with('r')
            && r[1..].bytes().all(|b| b.is_ascii_digit()) =>
        {
            r[1..].parse().ok().filter(|&n| n < 16)
        }
        _ => None,
    }
}

fn register(s: &str) -> Result<u32> {
    try_register(s).map_or_else(|| fail(format!("Expected a register, got \"{s}\".")), Ok)
}

fn low_register(s: &str) -> Result<u32> {
    let r = register(s)?;
    if r > 7 {
        return fail(format!("Thumb needs a low register (r0-r7) here, got {s}."));
    }
    Ok(r)
}

/// `{r0-r3, lr}` as a bit mask.
fn register_list(text: &str) -> Result<u32> {
    let s = text.trim();
    if !s.starts_with('{') || !s.ends_with('}') {
        return fail(format!("Expected a register list like {{r0-r3, lr}}, got \"{s}\"."));
    }
    let mut mask = 0u32;
    for part in s[1..s.len() - 1].split(',').map(str::trim).filter(|p| !p.is_empty()) {
        match part.split_once('-') {
            None => mask |= 1 << register(part)?,
            Some((from, to)) => {
                let (from, to) = (register(from)?, register(to)?);
                if to < from {
                    return fail(format!("Register range {part} goes backwards."));
                }
                for r in from..=to {
                    mask |= 1 << r;
                }
            }
        }
    }
    if mask == 0 {
        return fail("Empty register list.");
    }
    Ok(mask)
}

/// A value: `#` optional; numbers (`0x`, `$`, decimal, `0b`, `'c'`),
/// labels, and `+`/`-` between terms. Wraps to 32 bits.
fn value(text: &str, address: u32, ctx: &Context<'_>) -> Result<u32> {
    let mut s = text.trim();
    if let Some(rest) = s.strip_prefix('#') {
        s = rest.trim();
    }
    if s.is_empty() {
        return fail("Missing value.");
    }
    let bytes = s.as_bytes();
    let (mut total, mut i, mut sign, mut expect_term) = (0i64, 0, 1i64, true);
    while i < bytes.len() {
        let c = bytes[i];
        if c.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if c == b'+' || c == b'-' {
            if expect_term {
                sign = if c == b'-' { -sign } else { sign };
            } else {
                sign = if c == b'-' { -1 } else { 1 };
                expect_term = true;
            }
            i += 1;
            continue;
        }
        if !expect_term {
            return fail(format!("Unexpected \"{}\" in \"{s}\".", &s[i..]));
        }
        let start = i;
        while i < bytes.len()
            && !bytes[i].is_ascii_whitespace()
            && bytes[i] != b'+'
            && bytes[i] != b'-'
        {
            i += 1;
        }
        total += sign * i64::from(term(&s[start..i], address, ctx)?);
        sign = 1;
        expect_term = false;
    }
    if expect_term {
        return fail(format!("\"{s}\" ends with an operator."));
    }
    Ok(total as u32)
}

fn term(t: &str, address: u32, ctx: &Context<'_>) -> Result<u32> {
    let lower = t.to_lowercase();
    let radix = |digits: &str, radix: u32| {
        (!digits.is_empty()).then(|| u32::from_str_radix(digits, radix).ok()).flatten()
    };
    if let Some(v) = lower.strip_prefix("0x").and_then(|d| radix(d, 16)) {
        return Ok(v);
    }
    if let Some(v) = lower.strip_prefix('$').and_then(|d| radix(d, 16)) {
        return Ok(v);
    }
    if let Some(d) = lower.strip_prefix("0b") {
        return radix(d, 2).map_or_else(|| fail(format!("Bad binary number \"{t}\".")), Ok);
    }
    if lower.starts_with(|c: char| c.is_ascii_digit()) {
        return radix(&lower, 10).map_or_else(|| fail(format!("Bad number \"{t}\".")), Ok);
    }
    let chars: Vec<char> = t.chars().collect();
    if chars.len() == 3 && chars[0] == '\'' && chars[2] == '\'' {
        return Ok(u32::from(chars[1]));
    }
    if lower == "." {
        return Ok(address);
    }
    if let Some(v) = ctx.resolve.and_then(|r| r(t)) {
        return Ok(v);
    }
    if ctx.allow_unresolved {
        return Ok(address);
    }
    fail(format!("Unknown label or value \"{t}\"."))
}

/// A plain value operand (not a register or a memory form)?
fn is_value(s: &str) -> bool {
    !s.starts_with('[') && !s.starts_with('{') && try_register(s).is_none()
}

/// The signed distance from `origin` to `target` in units of `scale`,
/// which must fit in `bits` bits.
fn branch_offset(
    target: u32,
    origin: u32,
    scale: i64,
    bits: u32,
    ctx: &Context<'_>,
    what: &str,
) -> Result<i64> {
    if ctx.allow_unresolved {
        return Ok(0);
    }
    let diff = i64::from(target.wrapping_sub(origin) as i32);
    if diff % scale != 0 {
        return fail(format!("{what} target 0x{target:08X} must be {scale}-byte aligned."));
    }
    let units = diff / scale;
    let limit = 1i64 << (bits - 1);
    if units < -limit || units >= limit {
        return fail(format!(
            "{what} target 0x{target:08X} is out of range ({}..{} bytes from 0x{origin:08X}).",
            -limit * scale,
            (limit - 1) * scale
        ));
    }
    Ok(units)
}

/// `ops` must have `n` operands (or `min`..=`n` when `min` is given).
fn count(ops: &[String], n: usize, m: &str, min: Option<usize>) -> Result<()> {
    let ok = match min {
        Some(min) => (min..=n).contains(&ops.len()),
        None => ops.len() == n,
    };
    if !ok {
        let range = min.map_or_else(|| n.to_string(), |min| format!("{min}-{n}"));
        return fail(format!(
            "{m} takes {range} operand{}, got {}.",
            if n == 1 { "" } else { "s" },
            ops.len()
        ));
    }
    Ok(())
}
