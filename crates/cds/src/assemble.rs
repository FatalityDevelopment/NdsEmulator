//! The last passes: the first sizes every line with the labels unknown,
//! the second encodes with every label known, through [`nds_arm::asm`].
//!
//! Directives: `address $02100000` (where the following code goes; ends the
//! current literal pool), `arm` / `thumb`, `cpu arm9|arm7`, `hexcode` /
//! `halfcode` / `bytecode v, ...`, `string "text"` (zero-terminated, padded
//! to 4 bytes), `align n`, `pool`, `name:` labels; the cheats `freeze
//! [byte|half|word] address = value`, `cond mem[address] OP value` ...
//! `endcond` and `timer N` ... `endtimer`; a line of two 8-digit hex words
//! (an Action Replay DS code, kept as written); and the sidecars `assert`,
//! `breakpoint`, `watchpoint`, `log` / `print`.

use std::collections::{BTreeMap, HashMap};
use std::sync::LazyLock;

use nds_arm::Model;
use nds_arm::asm::{Context, assemble_arm, assemble_thumb};
use regex::Regex;

use crate::preprocess::{Line, Raw, error, warning};
use crate::text::try_number;
use crate::{Access, AssertOp, Code, Sidecar};

static LABEL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^:?([A-Za-z_][\w.]*):(?:\s+(.*))?$").unwrap());
static FREEZE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^(?:(byte|half|word)\s+)?(\S+)\s*=\s*(\S+)$").unwrap());
static CONDITION: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(?:mem\[\s*(\S+?)\s*\]|(\S+))\s*(==|!=|<|>)\s*(\S+)$").unwrap());
static RAW_CODE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^([0-9A-Fa-f]{8})[\s:]+([0-9A-Fa-f]{8})$").unwrap());

/// What the second pass made.
#[derive(Default)]
pub(crate) struct Output {
    /// Patch bytes by address, with the line that wrote each.
    pub(crate) bytes: BTreeMap<u32, (u8, Line)>,
    /// Cheat-engine codes from `freeze`, `cond`, `timer` and code lines, in
    /// source order.
    pub(crate) cheats: Vec<(u32, u32, Line)>,
    pub(crate) sidecars: Vec<(Sidecar, Line)>,
    pub(crate) labels: HashMap<String, u32>,
}

struct CheatBlock {
    kind: &'static str,
    line: Line,
    codes: Vec<(u32, u32, Line)>,
}

pub(crate) struct Pass<'a> {
    lines: &'a [Line],
    external: &'a HashMap<String, u32>,
    model: Model,
    /// The first pass's labels and pools (for the second pass).
    sizes: Option<&'a Pass<'a>>,
    diagnostics: Vec<Raw>,
    pub(crate) labels: HashMap<String, u32>,
    /// Where each literal pool lands (first pass).
    pool_starts: Vec<u32>,
    pending: Vec<u32>,
    pool: usize,
    address: Option<u32>,
    thumb: bool,
    block: Option<CheatBlock>,
    pub(crate) output: Output,
}

impl<'a> Pass<'a> {
    pub(crate) fn new(
        lines: &'a [Line],
        external: &'a HashMap<String, u32>,
        model: Model,
        sizes: Option<&'a Pass<'a>>,
    ) -> Self {
        Self {
            lines,
            external,
            model,
            sizes,
            diagnostics: Vec::new(),
            labels: HashMap::new(),
            pool_starts: Vec::new(),
            pending: Vec::new(),
            pool: 0,
            address: None,
            thumb: false,
            block: None,
            output: Output::default(),
        }
    }

    fn last(&self) -> bool {
        self.sizes.is_some()
    }

    /// Diagnostics are reported once, by the second pass.
    fn error(&mut self, line: &Line, code: &'static str, message: String) {
        if self.last() {
            error(&mut self.diagnostics, line, code, message);
        }
    }

    fn warn(&mut self, line: &Line, code: &'static str, message: String) {
        if self.last() {
            warning(&mut self.diagnostics, line, code, message);
        }
    }

    pub(crate) fn run(mut self) -> (Self, Vec<Raw>) {
        for line in self.lines {
            let mut text = line.text.clone();
            while !directive_with_colon(&text) {
                let Some(m) = LABEL.captures(&text) else { break };
                self.define_label(line, &m[1]);
                text = m.get(2).map_or(String::new(), |r| r.as_str().trim().to_owned());
            }
            if !text.is_empty() {
                self.statement(line, &text);
            }
        }
        let end = self.lines.last().cloned().unwrap_or(Line {
            file: String::new(),
            line: 1,
            origin: 1,
            text: String::new(),
        });
        self.flush_pool(&end);
        if let Some(open) = self.block.take() {
            self.error(
                &open.line,
                "CDS0031",
                format!("{} is not closed (end{}).", open.kind, open.kind),
            );
        }
        let diagnostics = std::mem::take(&mut self.diagnostics);
        if self.last() {
            self.output.labels = self.labels.clone();
        }
        (self, diagnostics)
    }

    fn define_label(&mut self, line: &Line, name: &str) {
        let Some(address) = self.address else {
            self.error(
                line,
                "CDS0016",
                format!("Label {name} comes before the first address directive."),
            );
            return;
        };
        if self.labels.contains_key(name) {
            self.error(line, "CDS0021", format!("Label {name} is defined twice."));
            return;
        }
        self.labels.insert(name.to_owned(), address);
    }

    fn resolve(&self, name: &str) -> Option<u32> {
        let bare = name.trim_start_matches(':');
        let table = self.sizes.map_or(&self.labels, |s| &s.labels);
        table.get(bare).copied().or_else(|| self.external.get(&bare.to_lowercase()).copied())
    }

    fn statement(&mut self, line: &Line, text: &str) {
        if let Some(m) = RAW_CODE.captures(text) {
            let a = u32::from_str_radix(&m[1], 16).unwrap_or(0);
            let b = u32::from_str_radix(&m[2], 16).unwrap_or(0);
            self.cheat(a, b, line);
            return;
        }
        let word = text.split([' ', '\t']).next().unwrap_or("").to_lowercase();
        let rest = text[word.len()..].trim();
        match word.as_str() {
            "address" => {
                if let Some(address) = self.hex(line, rest) {
                    self.flush_pool(line);
                    self.address = Some(address);
                    self.check_alignment(line);
                }
            }
            "arm" | "thumb" => {
                self.thumb = word == "thumb";
                self.check_alignment(line);
            }
            "cpu" => {} // read before lowering
            "hexcode" | "halfcode" | "bytecode" => {
                let size = match word.as_str() {
                    "hexcode" => 4,
                    "halfcode" => 2,
                    _ => 1,
                };
                for part in rest.split(',').map(str::trim).filter(|p| !p.is_empty()) {
                    let Some(value) = self.hex(line, part) else { continue };
                    if size < 4 && value >> (size * 8) != 0 {
                        self.error(
                            line,
                            "CDS0014",
                            format!("{part} doesn't fit in {size} byte(s)."),
                        );
                        continue;
                    }
                    self.emit(line, &value.to_le_bytes()[..size as usize], false);
                }
            }
            "string" => {
                if let Some(s) = self.string(line, rest) {
                    // Latin-1: characters past U+00FF become '?'.
                    let mut bytes: Vec<u8> =
                        s.chars().map(|c| u8::try_from(c).unwrap_or(b'?')).collect();
                    bytes.push(0);
                    while bytes.len() % 4 != 0 {
                        bytes.push(0);
                    }
                    self.emit(line, &bytes, false);
                }
            }
            "align" => match try_number(rest) {
                Some(n) if (1..=4096).contains(&n) && n & (n - 1) == 0 => {
                    let n = n as u32;
                    if let Some(a) = self.address.filter(|a| a % n != 0) {
                        self.emit(line, &vec![0; (n - a % n) as usize], false);
                    }
                }
                _ => self.error(line, "CDS0001", "align takes a power of two.".into()),
            },
            "pool" => self.flush_pool(line),
            "freeze" => self.freeze(line, rest),
            "cond" => self.open_block(line, "cond", rest),
            "timer" => self.open_block(line, "timer", rest),
            "endcond" => self.close_block(line, "cond"),
            "endtimer" => self.close_block(line, "timer"),
            "assert" | "breakpoint" | "watchpoint" | "log" | "print" => {
                self.sidecar(line, &word, rest);
            }
            _ => self.instruction(line, text),
        }
    }

    fn instruction(&mut self, line: &Line, text: &str) {
        let Some(address) = self.address else {
            let message =
                "Code before the first address directive: start with address $02xxxxxx.".into();
            self.error(line, "CDS0016", message);
            return;
        };
        let mut pending = std::mem::take(&mut self.pending);
        let result = {
            let resolve = |name: &str| self.resolve(name);
            let base = self.sizes.and_then(|s| s.pool_starts.get(self.pool).copied());
            let fallback = address;
            let mut literal = |value: u32| {
                pending.push(value);
                let index = (pending.len() - 1) as u32;
                base.map_or(fallback, |start| start.wrapping_add(index * 4))
            };
            let mut ctx = Context {
                model: self.model,
                resolve: Some(&resolve),
                allow_unresolved: !self.last(),
                literal: Some(&mut literal),
            };
            if self.thumb {
                assemble_thumb(text, address, &mut ctx)
            } else {
                assemble_arm(text, address, &mut ctx)
            }
        };
        self.pending = pending;
        match result {
            Ok(bytes) => self.emit(line, &bytes, false),
            Err(e) => {
                let message = e.0;
                let code = if message.contains("out of range") || message.contains("away") {
                    "CDS0019"
                } else if message.contains("ARMv5") {
                    "CDS0033"
                } else if message.contains("Unknown label") {
                    "CDS0022"
                } else {
                    "CDS0002"
                };
                self.error(line, code, format!("{text}: {message}"));
                // Keep the size, so later labels stay where they are.
                let size = if self.thumb && !text.to_lowercase().starts_with("bl") { 2 } else { 4 };
                self.emit(line, &vec![0; size], true);
            }
        }
    }

    fn flush_pool(&mut self, line: &Line) {
        if self.pending.is_empty() {
            if !self.last() {
                self.pool_starts.push(0);
            }
            self.pool += 1;
            return;
        }
        if let Some(a) = self.address.filter(|a| a % 4 != 0) {
            // Thumb: a nop.
            let pad: Vec<u8> =
                if self.thumb { vec![0xC0, 0x46] } else { vec![0; (4 - a % 4) as usize] };
            self.emit(line, &pad, false);
        }
        if !self.last() {
            self.pool_starts.push(self.address.unwrap_or(0));
        }
        for value in std::mem::take(&mut self.pending) {
            self.emit(line, &value.to_le_bytes(), false);
        }
        self.pool += 1;
    }

    fn check_alignment(&mut self, line: &Line) {
        let size = if self.thumb { 2 } else { 4 };
        if let Some(a) = self.address.filter(|a| a % size != 0) {
            let (kind, mode) = if self.thumb { ("halfword", "Thumb") } else { ("word", "ARM") };
            self.error(
                line,
                "CDS0015",
                format!("0x{a:08X} is not {kind}-aligned for {mode} code."),
            );
        }
    }

    fn emit(&mut self, line: &Line, bytes: &[u8], placeholder: bool) {
        let Some(address) = self.address else {
            self.error(line, "CDS0016", "Data before the first address directive.".into());
            return;
        };
        if self.last() && !placeholder {
            for (i, &b) in bytes.iter().enumerate() {
                let at = address.wrapping_add(i as u32);
                if self.output.bytes.contains_key(&at) {
                    self.warn(line, "CDS0001", format!("Overwrites earlier code at 0x{at:08X}."));
                }
                self.output.bytes.insert(at, (b, line.clone()));
            }
        }
        self.address = Some(address.wrapping_add(bytes.len() as u32));
    }

    /// A directive value: hex with or without `$` / `0x` (at most 8
    /// digits), or a `:label`.
    fn hex(&mut self, line: &Line, text: &str) -> Option<u32> {
        let text = text.trim();
        let is_name = text.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
            && text.chars().all(|c| c.is_alphanumeric() || c == '_' || c == '.')
            && !text.chars().all(|c| c.is_ascii_hexdigit());
        if text.starts_with(':') || is_name {
            if let Some(v) = self.resolve(text) {
                return Some(v);
            }
            if !self.last() {
                return Some(self.address.unwrap_or(0));
            }
            self.error(line, "CDS0022", format!("Unknown label {text}."));
            return None;
        }
        let digits = text
            .strip_prefix('$')
            .or_else(|| text.strip_prefix("0x"))
            .or_else(|| text.strip_prefix("0X"))
            .unwrap_or(text);
        match u32::from_str_radix(digits, 16) {
            Ok(v)
                if !digits.is_empty()
                    && digits.len() <= 8
                    && digits.chars().all(|c| c.is_ascii_hexdigit()) =>
            {
                Some(v)
            }
            _ => {
                let message = if digits.len() > 8 {
                    format!("{text} has {} hex digits (at most 8).", digits.len())
                } else {
                    format!("{text} is not a hex value.")
                };
                self.error(line, "CDS0014", message);
                None
            }
        }
    }

    fn string(&mut self, line: &Line, text: &str) -> Option<String> {
        let text = text.trim();
        let Some(inner) =
            text.strip_prefix('"').and_then(|t| t.strip_suffix('"')).filter(|_| text.len() >= 2)
        else {
            self.error(line, "CDS0001", "Expected a \"quoted string\".".into());
            return None;
        };
        let mut s = String::new();
        let mut chars = inner.chars();
        while let Some(c) = chars.next() {
            if c != '\\' {
                s.push(c);
                continue;
            }
            match chars.next() {
                Some('n') => s.push('\n'),
                Some('t') => s.push('\t'),
                Some('r') => s.push('\r'),
                Some('0') => s.push('\0'),
                Some(e) => s.push(e),
                None => s.push('\\'),
            }
        }
        Some(s)
    }

    // Cheats: Action Replay DS codes, which the cheat engine runs every frame.

    fn cheat(&mut self, a: u32, b: u32, line: &Line) {
        let last = self.last();
        match &mut self.block {
            Some(block) => block.codes.push((a, b, line.clone())),
            None if last => self.output.cheats.push((a, b, line.clone())),
            None => {}
        }
    }

    fn freeze(&mut self, line: &Line, rest: &str) {
        let Some(m) = FREEZE.captures(rest) else {
            self.error(line, "CDS0040", "freeze [byte|half|word] address = value.".into());
            return;
        };
        let size = m.get(1).map_or("word".into(), |s| s.as_str().to_lowercase());
        let (Some(address), Some(value)) = (self.hex(line, &m[2]), self.hex(line, &m[3])) else {
            return;
        };
        let bytes: u32 = match size.as_str() {
            "byte" => 1,
            "half" => 2,
            _ => 4,
        };
        if bytes < 4 && value >> (bytes * 8) != 0 {
            self.error(line, "CDS0014", format!("{} doesn't fit in a {size}.", &m[3]));
            return;
        }
        if address % bytes != 0 {
            self.error(line, "CDS0015", format!("0x{address:08X} is not aligned for a {size}."));
        }
        if address > 0x0FFF_FFFF {
            self.error(
                line,
                "CDS0040",
                "Action Replay codes reach addresses below 10000000h only.".into(),
            );
            return;
        }
        // Action Replay DS: 0 writes 32 bits, 1 16 bits, 2 8 bits.
        let kind = match bytes {
            1 => 2,
            2 => 1,
            _ => 0,
        };
        self.cheat(kind << 28 | address, value, line);
    }

    fn open_block(&mut self, line: &Line, kind: &'static str, rest: &str) {
        if let Some(open) = &self.block {
            let message = format!("{kind} can't be nested inside {}.", open.kind);
            self.error(line, "CDS0040", message);
            return;
        }
        let code = if kind == "timer" {
            let n = match try_number(rest) {
                Some(n) if (1..=0x1_0000).contains(&n) && n & (n - 1) == 0 => n as u32,
                _ => {
                    let message = "timer N needs a power of two from 1 to 65536 (the Action Replay counter is masked).";
                    self.error(line, "CDS0040", message.into());
                    1
                }
            };
            (0xC500_0000, n - 1)
        } else {
            let Some(m) = CONDITION.captures(rest) else {
                self.error(line, "CDS0040", "cond mem[address] OP value, OP = == != < >.".into());
                return;
            };
            let target = m.get(1).or_else(|| m.get(2)).map_or("", |x| x.as_str()).to_owned();
            let (Some(address), Some(value)) = (self.hex(line, &target), self.hex(line, &m[4]))
            else {
                return;
            };
            if address > 0x0FFF_FFFF {
                self.error(
                    line,
                    "CDS0040",
                    "Action Replay codes reach addresses below 10000000h only.".into(),
                );
                return;
            }
            // 3: value > [address] (so memory < value), 4: value < [address], 5: ==, 6: !=.
            let kind = match &m[3] {
                "==" => 5,
                "!=" => 6,
                "<" => 3,
                _ => 4,
            };
            (kind << 28 | address, value)
        };
        self.block = Some(CheatBlock {
            kind,
            line: line.clone(),
            codes: vec![(code.0, code.1, line.clone())],
        });
    }

    fn close_block(&mut self, line: &Line, kind: &'static str) {
        if !self.block.as_ref().is_some_and(|b| b.kind == kind) {
            self.error(line, "CDS0031", format!("end{kind} without {kind}."));
            return;
        }
        let mut block = self.block.take().expect("an open block");
        if block.codes.len() == 1 {
            self.warn(line, "CDS0040", format!("{kind} block has no freeze inside."));
        }
        block.codes.push((0xD200_0000, 0, line.clone()));
        if self.last() {
            self.output.cheats.extend(block.codes);
        }
    }

    fn sidecar(&mut self, line: &Line, kind: &str, rest: &str) {
        let sidecar = match kind {
            "log" | "print" => {
                self.string(line, rest).map(|message| Sidecar::Log { message, line: 0 })
            }
            "breakpoint" => {
                if rest.is_empty() {
                    if self.address.is_none() {
                        let message =
                            "breakpoint without an address before the first address directive.";
                        self.error(line, "CDS0016", message.into());
                    }
                    self.address.map(|address| Sidecar::Breakpoint { address, line: 0 })
                } else {
                    self.hex(line, rest).map(|address| Sidecar::Breakpoint { address, line: 0 })
                }
            }
            "watchpoint" => {
                let mut parts: Vec<&str> = rest.split_whitespace().collect();
                let access = match parts.first().map(|p| p.to_lowercase()).as_deref() {
                    Some("read") => Some(Access::Read),
                    Some("write") => Some(Access::Write),
                    Some("rw") => Some(Access::ReadWrite),
                    _ => None,
                };
                if access.is_some() {
                    parts.remove(0);
                }
                let address = match parts.len() {
                    1 | 2 => self.hex(line, parts[0]),
                    _ => None,
                };
                let Some(address) = address else {
                    self.error(
                        line,
                        "CDS0001",
                        "watchpoint [read|write|rw] address [size].".into(),
                    );
                    return;
                };
                let size = parts
                    .get(1)
                    .and_then(|s| s.parse().ok())
                    .filter(|s| matches!(s, 1 | 2 | 4))
                    .unwrap_or(4);
                Some(Sidecar::Watchpoint {
                    address,
                    size,
                    access: access.unwrap_or(Access::Write),
                    line: 0,
                })
            }
            _ => {
                let Some(m) = CONDITION.captures(rest) else {
                    self.error(
                        line,
                        "CDS0001",
                        "assert mem[address] OP value, OP = == != < >.".into(),
                    );
                    return;
                };
                let target = m.get(1).or_else(|| m.get(2)).map_or("", |x| x.as_str()).to_owned();
                let (Some(address), Some(value)) = (self.hex(line, &target), self.hex(line, &m[4]))
                else {
                    return;
                };
                let op = match &m[3] {
                    "==" => AssertOp::Equal,
                    "!=" => AssertOp::NotEqual,
                    "<" => AssertOp::Less,
                    _ => AssertOp::Greater,
                };
                Some(Sidecar::Assert { address, op, value, line: 0 })
            }
        };
        if let (Some(s), true) = (sidecar, self.last()) {
            self.output.sidecars.push((s, line.clone()));
        }
    }
}

fn directive_with_colon(text: &str) -> bool {
    let lower = text.to_lowercase();
    ["log ", "print ", "string "].iter().any(|d| lower.starts_with(d))
}

/// The patch bytes as Action Replay DS writes: whole aligned words where
/// they can be, else halfwords and bytes. Each with the line of its first
/// byte, and its size.
pub(crate) fn writes(bytes: &BTreeMap<u32, (u8, Line)>) -> Vec<(u32, u32, u32, Line)> {
    let mut out = Vec::new();
    let mut done = std::collections::HashSet::new();
    for &at in bytes.keys() {
        if done.contains(&at) {
            continue;
        }
        let word = at & !3;
        let (address, size) = if (0..4).all(|i| bytes.contains_key(&word.wrapping_add(i))) {
            (word, 4)
        } else if at & 1 == 0 && bytes.contains_key(&at.wrapping_add(1)) {
            (at, 2)
        } else {
            (at, 1)
        };
        let mut value = 0u32;
        for i in (0..size).rev() {
            value = value << 8 | u32::from(bytes[&address.wrapping_add(i)].0);
        }
        for i in 0..size {
            done.insert(address.wrapping_add(i));
        }
        out.push((address, value, size, bytes[&address].1.clone()));
    }
    out
}

/// An Action Replay DS write of `size` bytes, or `None` past its reach.
pub(crate) fn write_code(address: u32, value: u32, size: u32) -> Option<Code> {
    if address > 0x0FFF_FFFF {
        return None;
    }
    let kind = match size {
        1 => 2,
        2 => 1,
        _ => 0,
    };
    Some(Code { code: kind << 28 | address, value, line: 0 })
}
