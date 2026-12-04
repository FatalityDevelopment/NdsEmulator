//! Tool arguments from text, and replies as text.

use std::fmt::Write as _;

use nds_debug_server::proto::{ScanComparison, ScanValueType};

/// A number written in decimal or `0x` hex, with `_` separators allowed.
pub(crate) fn number(text: &str) -> Result<u64, String> {
    let clean = text.trim().replace('_', "");
    let parsed = match clean.strip_prefix("0x").or_else(|| clean.strip_prefix("0X")) {
        Some(hex) => u64::from_str_radix(hex, 16),
        None => clean.parse(),
    };
    parsed.map_err(|_| format!("`{text}` is not a number (decimal or 0x hex)"))
}

/// A 32-bit address written as [`number`].
pub(crate) fn address(text: &str) -> Result<u32, String> {
    let value = number(text)?;
    u32::try_from(value).map_err(|_| format!("`{text}` is not a 32-bit address"))
}

/// Bytes written as hex: `00 00 a0 e3`, `0000a0e3` or `0x0000a0e3`.
pub(crate) fn bytes(text: &str) -> Result<Vec<u8>, String> {
    let digits: String = text.chars().filter(|c| !c.is_whitespace() && *c != '_').collect();
    let digits = digits.strip_prefix("0x").unwrap_or(&digits);
    if digits.is_empty() || !digits.len().is_multiple_of(2) {
        return Err("`hex` needs whole bytes, e.g. `00 00 a0 e3`".into());
    }
    (0..digits.len())
        .step_by(2)
        .map(|k| u8::from_str_radix(&digits[k..k + 2], 16).map_err(|_| format!("bad hex `{text}`")))
        .collect()
}

/// A hex dump, 16 bytes a line, with ASCII.
pub(crate) fn hex_dump(base: u64, data: &[u8]) -> String {
    let mut out = String::new();
    for (k, line) in data.chunks(16).enumerate() {
        let _ = write!(out, "{:08x}:", base + 16 * k as u64);
        for byte in line {
            let _ = write!(out, " {byte:02x}");
        }
        out.push_str(&"   ".repeat(16 - line.len()));
        out.push_str("  |");
        out.extend(
            line.iter().map(|&b| if b.is_ascii_graphic() || b == b' ' { b as char } else { '.' }),
        );
        out.push_str("|\n");
    }
    out
}

/// A search value type by name: `u8`…`u64`, `i8`…`i64`, `f32`, `f64`,
/// `bytes` or `string` (default `u32`).
pub(crate) fn value_type(name: Option<&str>) -> Result<ScanValueType, String> {
    use ScanValueType as T;
    Ok(match name.unwrap_or("u32").to_ascii_lowercase().as_str() {
        "u8" => T::U8,
        "u16" => T::U16,
        "u32" => T::U32,
        "u64" => T::U64,
        "i8" | "s8" => T::I8,
        "i16" | "s16" => T::I16,
        "i32" | "s32" => T::I32,
        "i64" | "s64" => T::I64,
        "f32" | "float" => T::F32,
        "f64" | "double" => T::F64,
        "bytes" => T::Bytes,
        "string" | "text" => T::String,
        other => return Err(format!("unknown value type `{other}`")),
    })
}

/// A value of `value_type` written as text, as little-endian bytes:
/// numbers in decimal or `0x` hex (negative for signed types), floats as
/// decimals, `bytes` as hex, `string` as itself.
pub(crate) fn value(value_type: ScanValueType, text: &str) -> Result<Vec<u8>, String> {
    use ScanValueType as T;
    let text = text.trim();
    let int = |size: usize| -> Result<Vec<u8>, String> {
        let n = match text.strip_prefix('-') {
            Some(rest) => number(rest).map(|n| (n as i64).wrapping_neg() as u64)?,
            None => number(text)?,
        };
        Ok(n.to_le_bytes()[..size].to_vec())
    };
    let float = |text: &str| text.parse::<f64>().map_err(|_| format!("`{text}` is not a number"));
    match value_type {
        T::U8 | T::I8 => int(1),
        T::U16 | T::I16 => int(2),
        T::U32 | T::I32 | T::Unspecified => int(4),
        T::U64 | T::I64 => int(8),
        T::F32 => Ok((float(text)? as f32).to_le_bytes().to_vec()),
        T::F64 => Ok(float(text)?.to_le_bytes().to_vec()),
        T::Bytes => bytes(text),
        T::String => Ok(text.as_bytes().to_vec()),
    }
}

/// A search comparison by name (default `equal`).
pub(crate) fn comparison(name: Option<&str>) -> Result<ScanComparison, String> {
    use ScanComparison as C;
    Ok(match name.unwrap_or("equal").to_ascii_lowercase().replace(['-', ' '], "_").as_str() {
        "equal" | "==" | "=" => C::Equal,
        "not_equal" | "!=" => C::NotEqual,
        "greater" | ">" => C::Greater,
        "less" | "<" => C::Less,
        "between" => C::Between,
        "changed" => C::Changed,
        "unchanged" => C::Unchanged,
        "increased" => C::Increased,
        "decreased" => C::Decreased,
        "increased_by" => C::IncreasedBy,
        "decreased_by" => C::DecreasedBy,
        "unknown" => C::Unknown,
        other => return Err(format!("unknown comparison `{other}`")),
    })
}

/// A CPU id from a tool argument: `arm9` (the default) or `arm7`.
pub(crate) fn cpu(text: Option<&str>) -> Result<&'static str, String> {
    match text.unwrap_or("arm9").to_ascii_lowercase().as_str() {
        "arm9" | "9" => Ok("arm9"),
        "arm7" | "7" => Ok("arm7"),
        other => Err(format!("cpu is `arm9` or `arm7`, not `{other}`")),
    }
}

/// CPSR flags as text: `NZCV` letters set or `-`, the mode and the state.
pub(crate) fn psr(value: u32) -> String {
    let flags: String = [(31, 'N'), (30, 'Z'), (29, 'C'), (28, 'V'), (27, 'Q')]
        .iter()
        .map(|&(bit, c)| if value >> bit & 1 == 1 { c } else { '-' })
        .collect();
    let mode = match value & 0x1F {
        0x10 => "User",
        0x11 => "FIQ",
        0x12 => "IRQ",
        0x13 => "Supervisor",
        0x17 => "Abort",
        0x1B => "Undefined",
        0x1F => "System",
        _ => "invalid mode",
    };
    let state = if value & 0x20 != 0 { "Thumb" } else { "ARM" };
    let irq = if value & 0x80 != 0 { ", IRQs off" } else { "" };
    format!("{flags} {mode}, {state}{irq}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_addresses_and_bytes() {
        assert_eq!(number("0x0200_0000"), Ok(0x0200_0000));
        assert_eq!(number("1234"), Ok(1234));
        assert!(number("0xzz").is_err());
        assert!(address("0x1_0000_0000").is_err());
        assert_eq!(bytes("00 00 a0 e3"), Ok(vec![0, 0, 0xA0, 0xE3]));
        assert!(bytes("abc").is_err());
    }

    #[test]
    fn search_values() {
        let t = |name| value_type(Some(name)).unwrap();
        assert_eq!(value(t("u16"), "0x1234"), Ok(vec![0x34, 0x12]));
        assert_eq!(value(t("i8"), "-1"), Ok(vec![0xFF]));
        assert_eq!(value(t("f32"), "1.5"), Ok(1.5f32.to_le_bytes().to_vec()));
        assert_eq!(value(t("string"), "MARIO"), Ok(b"MARIO".to_vec()));
        assert_eq!(value(t("bytes"), "de ad"), Ok(vec![0xDE, 0xAD]));
        assert!(value(t("u32"), "x").is_err());
        assert!(value_type(Some("u24")).is_err());
        assert_eq!(comparison(Some("increased-by")), Ok(ScanComparison::IncreasedBy));
        assert!(comparison(Some("bigger")).is_err());
    }

    #[test]
    fn dumps_cpus_and_flags() {
        assert_eq!(
            hex_dump(0x10, b"DS\0"),
            format!("00000010: 44 53 00{}  |DS.|\n", "   ".repeat(13))
        );
        assert_eq!(cpu(None), Ok("arm9"));
        assert_eq!(cpu(Some("ARM7")), Ok("arm7"));
        assert!(cpu(Some("ee")).is_err());
        assert_eq!(psr(0x6000_00BF), "-ZC-- System, Thumb, IRQs off");
    }
}
