//! Code Designer Script (CDS) for the DS: the patch language of Code
//! Designer NDS, compiled to Action Replay DS codes the cheat engine runs
//! (`nds-ar`), as `ps2-cds` does for the PS2.
//!
//! The passes:
//!
//! 1. [`preprocess`]: comments, `include` (the built-in [`stdlib`] too),
//!    `const` / `alias`, macros, compile-time `if`, `scope`.
//! 2. [`lower`]: CDS statements (`setreg`, `mem[...]`, `pointer`, runtime
//!    `if` / `while` / `repeat`, functions and calls) as ARM or Thumb
//!    instructions.
//! 3. [`assemble`], twice: labels and literal pools first, then the bytes,
//!    through `nds_arm::asm`.
//!
//! Patch bytes become Action Replay writes (`0` 32-bit, `1` 16-bit, `2`
//! 8-bit); `freeze`, `cond` and `timer` are cheat codes of their own, and a
//! line of two 8-digit hex words is an Action Replay code kept as written.

mod assemble;
mod lower;
mod preprocess;
pub mod stdlib;
mod text;

use std::collections::HashMap;
use std::path::{Path, PathBuf};

pub use nds_arm::Model;

/// How bad a diagnostic is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Severity {
    /// The script did not compile.
    Error,
    /// It compiled, but something is likely wrong.
    Warning,
}

/// A message about a line of the script.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Diagnostic {
    /// Error or warning.
    pub severity: Severity,
    /// Its code, like `CDS0002`.
    pub code: Option<String>,
    /// The 1-based line of the source compiled (an include's or a macro
    /// call's line for what came from one).
    pub line: usize,
    /// The 1-based column.
    pub column: usize,
    /// What is wrong; prefixed with `file(line): ` when it is in an
    /// included file.
    pub message: String,
}

/// An Action Replay DS code.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Code {
    /// The first word: kind and address.
    pub code: u32,
    /// The second word.
    pub value: u32,
    /// The line of the source compiled that made it.
    pub line: usize,
}

/// A watchpoint's access.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Access {
    /// Loads.
    Read,
    /// Stores.
    Write,
    /// Both.
    ReadWrite,
}

/// An assert's comparison.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AssertOp {
    /// `==`
    Equal,
    /// `!=`
    NotEqual,
    /// `<`: memory below the value.
    Less,
    /// `>`: memory above the value.
    Greater,
}

/// What a script asks the debugger for besides its codes.
#[allow(missing_docs)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Sidecar {
    Assert { address: u32, op: AssertOp, value: u32, line: usize },
    Breakpoint { address: u32, line: usize },
    Watchpoint { address: u32, size: u32, access: Access, line: usize },
    Log { message: String, line: usize },
}

/// A patch write: `size` bytes (1, 2 or 4) of `value` at `address`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Word {
    /// Where.
    pub address: u32,
    /// What, little-endian in memory.
    pub value: u32,
    /// 1, 2 or 4.
    pub size: u32,
}

/// A compiled script.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Compiled {
    /// The CPU it is for (`cpu arm9|arm7`; ARM9 when not said).
    pub cpu: Model,
    /// The Action Replay DS codes: the patch's writes, then the cheats in
    /// source order.
    pub codes: Vec<Code>,
    /// The patch bytes, as writes.
    pub words: Vec<Word>,
    /// Asserts, breakpoints, watchpoints and logs.
    pub sidecars: Vec<Sidecar>,
    /// Errors and warnings.
    pub diagnostics: Vec<Diagnostic>,
    /// The script's own labels (`scope` ones as `Scope.label`).
    pub labels: HashMap<String, u32>,
}

impl Compiled {
    /// Whether any diagnostic is an error.
    pub fn has_errors(&self) -> bool {
        self.diagnostics.iter().any(|d| d.severity == Severity::Error)
    }

    /// The codes, one `XXXXXXXX YYYYYYYY` per line.
    pub fn code_text(&self) -> String {
        self.codes.iter().map(|c| format!("{:08X} {:08X}\n", c.code, c.value)).collect()
    }
}

/// How to compile.
#[derive(Clone, Debug, Default)]
pub struct Options {
    /// Where `include` looks first for the source compiled.
    pub base_dir: Option<PathBuf>,
    /// Labels from outside (lower-case names), such as a game's symbols.
    pub labels: HashMap<String, u32>,
}

fn read_file(path: &Path) -> Option<String> {
    std::fs::read_to_string(path).ok()
}

/// Compiles a script, reading includes from disk.
pub fn compile(source: &str, options: &Options) -> Compiled {
    compile_with(source, options, &read_file)
}

/// Compiles a script, reading includes with `read`.
pub fn compile_with(
    source: &str,
    options: &Options,
    read: &dyn Fn(&Path) -> Option<String>,
) -> Compiled {
    let mut pre = preprocess::Preprocessor::new(read, options.base_dir.as_deref());
    let lines = pre.run(source);
    let mut raw = std::mem::take(&mut pre.diagnostics);

    let mut cpu = Model::Arm9;
    if let Some(line) = lines.iter().find(|l| l.text.to_lowercase().starts_with("cpu ")) {
        match line.text[4..].trim().to_lowercase().as_str() {
            "arm9" => cpu = Model::Arm9,
            "arm7" => cpu = Model::Arm7,
            other => {
                preprocess::error(&mut raw, line, "CDS0001", format!("cpu {other}: arm9 or arm7."));
            }
        }
    }
    let lowered = lower::Lowering::new(&mut raw, cpu == Model::Arm9).run(lines);

    let external: HashMap<String, u32> =
        options.labels.iter().map(|(k, &v)| (k.to_lowercase(), v)).collect();
    let (sizes, _) = assemble::Pass::new(&lowered, &external, cpu, None).run();
    let (last, mut found) = assemble::Pass::new(&lowered, &external, cpu, Some(&sizes)).run();
    raw.append(&mut found);
    let output = last.output;

    let mut codes = Vec::new();
    let mut words = Vec::new();
    for (address, value, size, line) in assemble::writes(&output.bytes) {
        words.push(Word { address, value, size });
        match assemble::write_code(address, value, size) {
            Some(code) => codes.push(Code { line: line.origin, ..code }),
            None => {
                let message = format!(
                    "0x{address:08X}: Action Replay codes reach addresses below 10000000h only."
                );
                preprocess::error(&mut raw, &line, "CDS0040", message);
            }
        }
    }
    codes.extend(output.cheats.iter().map(|(code, value, line)| Code {
        code: *code,
        value: *value,
        line: line.origin,
    }));

    let sidecars = output
        .sidecars
        .into_iter()
        .map(|(mut s, at)| {
            match &mut s {
                Sidecar::Assert { line, .. }
                | Sidecar::Breakpoint { line, .. }
                | Sidecar::Watchpoint { line, .. }
                | Sidecar::Log { line, .. } => *line = at.origin,
            }
            s
        })
        .collect();

    let source_lines: Vec<&str> = source.lines().collect();
    let mut diagnostics: Vec<Diagnostic> = raw
        .into_iter()
        .map(|r| {
            let line = r.at.origin.max(1);
            let column = source_lines
                .get(line - 1)
                .and_then(|t| t.find(|c: char| !c.is_whitespace()))
                .map_or(1, |byte| source_lines[line - 1][..byte].chars().count() + 1);
            let message = if r.at.file.is_empty() {
                r.message
            } else {
                format!("{}({}): {}", r.at.file, r.at.line, r.message)
            };
            Diagnostic {
                severity: if r.error { Severity::Error } else { Severity::Warning },
                code: Some(r.code.to_owned()),
                line,
                column,
                message,
            }
        })
        .collect();
    diagnostics.sort_by_key(|d| d.line);
    diagnostics.dedup();

    Compiled { cpu, codes, words, sidecars, diagnostics, labels: output.labels }
}

/// Compiles a file: includes are relative to its folder.
pub fn compile_file(path: &Path, labels: HashMap<String, u32>) -> std::io::Result<Compiled> {
    let source = std::fs::read_to_string(path)?;
    let options = Options { base_dir: path.parent().map(Path::to_path_buf), labels };
    Ok(compile(&source, &options))
}

impl Compiled {
    /// The result as Studio's `/api/console/cds` reads it: `errors`,
    /// `cpu`, `codes`, `words`, `sidecars`, `diagnostics`.
    pub fn to_json(&self) -> serde_json::Value {
        use serde_json::json;
        let hex = |v: u32| format!("{v:08X}");
        let codes: Vec<_> = self
            .codes
            .iter()
            .map(|c| json!({"code": hex(c.code), "value": hex(c.value), "line": c.line}))
            .collect();
        let words: Vec<_> = self
            .words
            .iter()
            .map(|w| json!({"address": hex(w.address), "word": hex(w.value), "size": w.size}))
            .collect();
        let sidecars: Vec<_> = self
            .sidecars
            .iter()
            .map(|s| match s {
                Sidecar::Assert { address, op, value, line } => json!({
                    "kind": "assert", "address": hex(*address), "equal": *op == AssertOp::Equal,
                    "op": match op {
                        AssertOp::Equal => "==",
                        AssertOp::NotEqual => "!=",
                        AssertOp::Less => "<",
                        AssertOp::Greater => ">",
                    },
                    "value": hex(*value), "line": line,
                }),
                Sidecar::Breakpoint { address, line } => {
                    json!({"kind": "breakpoint", "address": hex(*address), "line": line})
                }
                Sidecar::Watchpoint { address, size, access, line } => json!({
                    "kind": "watchpoint", "address": hex(*address), "size": size,
                    "access": match access {
                        Access::Read => "read",
                        Access::Write => "write",
                        Access::ReadWrite => "readwrite",
                    },
                    "line": line,
                }),
                Sidecar::Log { message, line } => {
                    json!({"kind": "log", "message": message, "line": line})
                }
            })
            .collect();
        let diagnostics: Vec<_> = self
            .diagnostics
            .iter()
            .map(|d| {
                json!({
                    "severity": match d.severity {
                        Severity::Error => "error",
                        Severity::Warning => "warning",
                    },
                    "code": d.code, "line": d.line, "column": d.column, "message": d.message,
                })
            })
            .collect();
        json!({
            "errors": self.has_errors(),
            "cpu": match self.cpu { Model::Arm9 => "arm9", Model::Arm7 => "arm7" },
            "codes": codes, "words": words, "sidecars": sidecars, "diagnostics": diagnostics,
        })
    }
}

/// Labels from a folder of Studio label sets (`*.json`: `setName`,
/// `space`, `entries` of `{name, address}`): the sets for the DS's CPUs
/// (space `arm9`, `arm7`, or none / Studio's default `ee`). Names are
/// lower-case.
pub fn load_labels(dir: &Path) -> HashMap<String, u32> {
    let mut labels = HashMap::new();
    let Ok(entries) = std::fs::read_dir(dir) else { return labels };
    let mut files: Vec<PathBuf> = entries
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("json")))
        .collect();
    files.sort();
    for file in files {
        let Some(set) = std::fs::read_to_string(&file)
            .ok()
            .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
        else {
            continue;
        };
        let space = set.get("space").and_then(|s| s.as_str()).unwrap_or("");
        let name = set.get("setName").and_then(|s| s.as_str()).unwrap_or("");
        if !matches!(space, "" | "ee" | "arm9" | "arm7") || name.starts_with("IOP: ") {
            continue;
        }
        let Some(list) = set.get("entries").and_then(|e| e.as_array()) else { continue };
        for entry in list {
            let name = entry.get("name").and_then(|n| n.as_str()).unwrap_or("").trim();
            let address = entry.get("address").and_then(|a| a.as_str()).unwrap_or("").trim();
            if name.is_empty() || address.contains(':') {
                continue;
            }
            let digits = address
                .strip_prefix("0x")
                .or_else(|| address.strip_prefix("0X"))
                .or_else(|| address.strip_prefix('$'))
                .unwrap_or(address);
            if let Ok(a) = u32::from_str_radix(digits, 16) {
                labels.insert(name.to_lowercase(), a);
            }
        }
    }
    labels
}
