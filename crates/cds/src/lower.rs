//! The second pass: CDS's statements as ARM or Thumb instructions
//! (whichever `arm`/`thumb` selects at that point). Plain instructions and
//! directives pass through.
//!
//! - `setreg rX, value` / `li`: the smallest form (mov/mvn, mov + orr in
//!   ARM, movs in Thumb), else `ldr rX, =value`; `la rX, :label`.
//! - `load.w|h|b|sh|sb rX, mem[off] base`, `store.w|h|b rX, mem[off] base`.
//! - `mem[.b|.h|.w][off] base OP value`, OP one of `= += -= *= |= &= ^=
//!   <<= >>=`.
//! - `pointer[.b|.h|.w] base + off ... + off = value`: skipped when a
//!   pointer on the way is 0.
//! - `if rX OP value` ... `else` ... `endif` (`== != < > <= >=` signed,
//!   `<u >u <=u >=u` unsigned), `while` ... `endwhile`, `repeat N` ...
//!   `endrepeat`.
//! - `function name(a, b) { ... }` (arguments r0-r3, `return [value]`,
//!   result in r0), `extern function name(a) at ADDRESS [arm|thumb]`, and
//!   calls `name(arg, ...)`: bl, or blx between modes.
//!
//! Scratch registers are r12 and r11 in ARM code, r7 and r6 in Thumb code;
//! a statement that uses one says so with a CDS0003 warning.

use std::collections::{BTreeSet, HashMap};
use std::sync::LazyLock;

use nds_arm::asm::{encode_immediate, try_register};
use regex::Regex;

use crate::preprocess::{Line, Raw, error, warning};
use crate::text::{replace_identifiers, split_arguments, try_number};

static FUNCTION: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^function\s+([A-Za-z_]\w*)\s*\(([^)]*)\)\s*(\{)?$").unwrap());
static EXTERN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)^extern\s+function\s+([A-Za-z_]\w*)\s*\(([^)]*)\)\s+at\s+(\S+)(?:\s+(arm|thumb))?$",
    )
    .unwrap()
});
static CALL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^([A-Za-z_]\w*)\s*\((.*)\)$").unwrap());
static MEM: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)^mem(?:\.(b|h|w))?\[(.+?)\]\s+(\S+)\s*(=|\+=|-=|\*=|\|=|&=|\^=|<<=|>>=|/=)\s*(.+)$",
    )
    .unwrap()
});
static LOAD_STORE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^(load|store)(?:\.(w|h|b|sh|sb))?\s+([^,]+),\s*mem\[(.+?)\]\s+(\S+)$").unwrap()
});
static POINTER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^pointer(?:\.(b|h|w))?\s+(.+?)\s*=\s*(.+)$").unwrap());

/// Comparison, its condition, and the condition for "false".
const COMPARISONS: [(&str, &str, &str); 10] = [
    ("<=u", "ls", "hi"),
    (">=u", "cs", "cc"),
    ("<u", "cc", "cs"),
    (">u", "hi", "ls"),
    ("==", "eq", "ne"),
    ("!=", "ne", "eq"),
    ("<=", "le", "gt"),
    (">=", "ge", "lt"),
    ("<", "lt", "ge"),
    (">", "gt", "le"),
];

#[derive(Clone)]
struct Function {
    name: String,
    target: String,
    thumb: bool,
    arguments: usize,
    parameters: Vec<String>,
}

#[derive(PartialEq, Eq)]
enum Kind {
    If,
    While,
    Repeat,
    Function,
}

struct Block {
    kind: Kind,
    line: Line,
    else_label: String,
    end: String,
    start: String,
    counter: String,
    has_else: bool,
    function: Option<Function>,
    /// A function's body, collected and then wrapped.
    body: Vec<Line>,
}

pub(crate) struct Lowering<'a> {
    diagnostics: &'a mut Vec<Raw>,
    arm_v5: bool,
    functions: HashMap<String, Function>,
    thumb: bool,
    unique: usize,
}

impl<'a> Lowering<'a> {
    pub(crate) fn new(diagnostics: &'a mut Vec<Raw>, arm_v5: bool) -> Self {
        Self { diagnostics, arm_v5, functions: HashMap::new(), thumb: false, unique: 0 }
    }

    fn label(&mut self, what: &str) -> String {
        self.unique += 1;
        format!("__cds{}_{what}", self.unique)
    }

    fn scratch(&self, index: usize) -> &'static str {
        match (self.thumb, index) {
            (true, 0) => "r7",
            (true, _) => "r6",
            (false, 0) => "r12",
            (false, _) => "r11",
        }
    }

    fn clobbers(&mut self, line: &Line, register: &str, why: &str) {
        warning(self.diagnostics, line, "CDS0003", format!("Uses {register} {why}."));
    }

    pub(crate) fn run(&mut self, lines: Vec<Line>) -> Vec<Line> {
        self.collect_functions(&lines);
        self.thumb = false;
        let mut output: Vec<Line> = Vec::new();
        let mut blocks: Vec<Block> = Vec::new();

        for original in lines {
            // Inside a function, the parameter names stand for r0-r3.
            let function = blocks.iter().rev().find(|b| b.kind == Kind::Function);
            let line = match function.and_then(|b| b.function.as_ref()) {
                Some(f) => original.with(substitute_parameters(&f.parameters, &original.text)),
                None => original,
            };
            let mut emit: Vec<Line> = Vec::new();
            let consumed = self.statement(&line, &mut blocks, &mut emit);
            if !consumed {
                emit.push(line.clone());
            }
            // A function's body is collected until its closing brace.
            let sink = match blocks.iter_mut().rev().find(|b| b.kind == Kind::Function) {
                Some(b) => &mut b.body,
                None => &mut output,
            };
            sink.extend(emit);
        }
        for open in &blocks {
            let message = match (&open.kind, &open.function) {
                (Kind::Function, Some(f)) => format!("function {} is not closed with }}.", f.name),
                (Kind::If, _) => "if is not closed (endif).".into(),
                (Kind::While, _) => "while is not closed (endwhile).".into(),
                _ => "repeat is not closed (endrepeat).".into(),
            };
            error(self.diagnostics, &open.line, "CDS0031", message);
        }
        output
    }

    /// Lowers one line into `emit`; false when it passes through as it is.
    fn statement(&mut self, line: &Line, blocks: &mut Vec<Block>, emit: &mut Vec<Line>) -> bool {
        let text = line.text.as_str();
        let lower = text.to_lowercase();
        let word = lower.split([' ', '\t', '(']).next().unwrap_or("").to_owned();
        let add = |emit: &mut Vec<Line>, t: String| emit.push(line.with(t));

        if lower == "arm" || lower == "thumb" {
            self.thumb = lower == "thumb";
        }
        if let Some(fh) = FUNCTION.captures(text) {
            let f = self.functions[&fh[1]].clone();
            let end = self.label("ret");
            blocks.push(Block {
                kind: Kind::Function,
                line: line.clone(),
                else_label: String::new(),
                end,
                start: String::new(),
                counter: String::new(),
                has_else: false,
                function: Some(f),
                body: Vec::new(),
            });
            return true;
        }
        if text == "{"
            && blocks.last().is_some_and(|b| b.kind == Kind::Function && b.body.is_empty())
        {
            return true;
        }
        if EXTERN.is_match(text) {
            return true;
        }
        if text == "}" {
            if !blocks.last().is_some_and(|b| b.kind == Kind::Function) {
                error(self.diagnostics, line, "CDS0031", "} without a function.".into());
                return true;
            }
            let block = blocks.pop().expect("a function block");
            self.wrap_function(block, emit);
            return true;
        }

        match word.as_str() {
            "setreg" | "li" | "la" => {
                let args = split_arguments(&text[word.len()..]);
                if args.len() != 2 {
                    error(
                        self.diagnostics,
                        line,
                        "CDS0001",
                        format!("{word} needs a register and a value."),
                    );
                } else {
                    self.set_register(line, emit, &args[0], &args[1]);
                }
                return true;
            }
            "return" => {
                let Some(end) =
                    blocks.iter().rev().find(|b| b.kind == Kind::Function).map(|b| b.end.clone())
                else {
                    error(self.diagnostics, line, "CDS0031", "return outside a function.".into());
                    return true;
                };
                let value = text[6..].trim();
                if !value.is_empty() {
                    self.mov(line, emit, "r0", value);
                }
                add(emit, format!("b :{end}"));
                return true;
            }
            "if" => {
                let (else_label, end) = (self.label("else"), self.label("endif"));
                self.branch(line, emit, text[2..].trim(), &else_label, true);
                blocks.push(Block {
                    kind: Kind::If,
                    line: line.clone(),
                    else_label,
                    end,
                    start: String::new(),
                    counter: String::new(),
                    has_else: false,
                    function: None,
                    body: Vec::new(),
                });
                return true;
            }
            "else" => {
                match blocks.last_mut().filter(|b| b.kind == Kind::If) {
                    None => error(self.diagnostics, line, "CDS0031", "else without if.".into()),
                    Some(b) => {
                        b.has_else = true;
                        add(emit, format!("b :{}", b.end));
                        add(emit, format!("{}:", b.else_label));
                    }
                }
                return true;
            }
            "endif" => {
                if !blocks.last().is_some_and(|b| b.kind == Kind::If) {
                    error(self.diagnostics, line, "CDS0031", "endif without if.".into());
                    return true;
                }
                let b = blocks.pop().expect("an if block");
                if !b.has_else {
                    add(emit, format!("{}:", b.else_label));
                }
                add(emit, format!("{}:", b.end));
                return true;
            }
            "while" => {
                let (start, end) = (self.label("while"), self.label("endwhile"));
                add(emit, format!("{start}:"));
                self.branch(line, emit, text[5..].trim(), &end, true);
                blocks.push(Block {
                    kind: Kind::While,
                    line: line.clone(),
                    else_label: String::new(),
                    end,
                    start,
                    counter: String::new(),
                    has_else: false,
                    function: None,
                    body: Vec::new(),
                });
                return true;
            }
            "endwhile" => {
                if !blocks.last().is_some_and(|b| b.kind == Kind::While) {
                    error(self.diagnostics, line, "CDS0031", "endwhile without while.".into());
                    return true;
                }
                let b = blocks.pop().expect("a while block");
                add(emit, format!("b :{}", b.start));
                add(emit, format!("{}:", b.end));
                return true;
            }
            "repeat" => {
                let n = match try_number(&text[6..]) {
                    Some(n) if (1..=0xFF_FFFF).contains(&n) => n,
                    _ => {
                        let message = "repeat needs a constant count from 1 to 16777215.".into();
                        error(self.diagnostics, line, "CDS0001", message);
                        1
                    }
                };
                let (start, end) = (self.label("repeat"), self.label("endrepeat"));
                let counter = self.scratch(0).to_owned();
                self.clobbers(
                    line,
                    &counter,
                    "as the repeat counter (don't change it in the loop)",
                );
                self.set_register(line, emit, &counter, &n.to_string());
                add(emit, format!("{start}:"));
                blocks.push(Block {
                    kind: Kind::Repeat,
                    line: line.clone(),
                    else_label: String::new(),
                    end,
                    start,
                    counter,
                    has_else: false,
                    function: None,
                    body: Vec::new(),
                });
                return true;
            }
            "endrepeat" => {
                if !blocks.last().is_some_and(|b| b.kind == Kind::Repeat) {
                    error(self.diagnostics, line, "CDS0031", "endrepeat without repeat.".into());
                    return true;
                }
                let b = blocks.pop().expect("a repeat block");
                let c = &b.counter;
                add(
                    emit,
                    if self.thumb { format!("subs {c}, #1") } else { format!("subs {c}, {c}, #1") },
                );
                self.conditional_jump(emit, line, "ne", &b.start);
                return true;
            }
            _ => {}
        }

        if let Some(ls) = LOAD_STORE.captures(text) {
            let size = ls.get(2).map_or("w".into(), |m| m.as_str().to_lowercase());
            let load = ls[1].eq_ignore_ascii_case("load");
            if !load && (size == "sh" || size == "sb") {
                error(self.diagnostics, line, "CDS0001", "store has no signed sizes.".into());
                return true;
            }
            let mnemonic = format!(
                "{}{}",
                if load { "ldr" } else { "str" },
                if size == "w" { "" } else { &size }
            );
            add(emit, format!("{mnemonic} {}, [{}, #{}]", ls[3].trim(), &ls[5], ls[4].trim()));
            return true;
        }
        if let Some(mm) = MEM.captures(text) {
            let size = mm.get(1).map_or("w".into(), |m| m.as_str().to_lowercase());
            self.memory(line, emit, &size, mm[2].trim(), &mm[3], &mm[4], mm[5].trim());
            return true;
        }
        if let Some(pm) = POINTER.captures(text) {
            let size = pm.get(1).map_or("w".into(), |m| m.as_str().to_lowercase());
            self.pointer_chain(line, emit, &size, &pm[2], pm[3].trim());
            return true;
        }
        if let Some(cm) = CALL.captures(text) {
            if let Some(f) = self.functions.get(&cm[1]).cloned() {
                self.call(line, emit, &f, &split_arguments(&cm[2]));
                return true;
            }
        }
        false
    }

    fn collect_functions(&mut self, lines: &[Line]) {
        let mut thumb = false;
        for line in lines {
            let lower = line.text.to_lowercase();
            if lower == "arm" || lower == "thumb" {
                thumb = lower == "thumb";
            }
            if let Some(fh) = FUNCTION.captures(&line.text) {
                let parameters = split_arguments(&fh[2]);
                if parameters.len() > 4 {
                    error(
                        self.diagnostics,
                        line,
                        "CDS0032",
                        "Functions take up to 4 arguments (r0-r3).".into(),
                    );
                }
                let name = fh[1].to_owned();
                if self.functions.contains_key(&name) {
                    error(
                        self.diagnostics,
                        line,
                        "CDS0021",
                        format!("function {name} is defined twice."),
                    );
                }
                let f = Function {
                    target: format!(":{name}"),
                    name: name.clone(),
                    thumb,
                    arguments: parameters.len(),
                    parameters,
                };
                self.functions.insert(name, f);
            } else if let Some(eh) = EXTERN.captures(&line.text) {
                let mut target = eh[3].to_owned();
                let address = try_number(&target);
                let odd = address.is_some_and(|a| a & 1 != 0);
                let target_thumb =
                    eh.get(4).map_or(odd, |m| m.as_str().eq_ignore_ascii_case("thumb"));
                if odd {
                    target = format!("0x{:08X}", address.unwrap_or(0) & !1);
                }
                let f = Function {
                    name: eh[1].to_owned(),
                    target,
                    thumb: target_thumb,
                    arguments: split_arguments(&eh[2]).len(),
                    parameters: Vec::new(),
                };
                self.functions.insert(eh[1].to_owned(), f);
            }
        }
    }

    /// `name: push {used callee-saved registers, lr}` ... `pop {..., pc}`.
    fn wrap_function(&mut self, block: Block, emit: &mut Vec<Line>) {
        let f = block.function.expect("a function");
        if f.thumb != self.thumb {
            let message =
                format!("function {} switches between arm and thumb inside its body.", f.name);
            error(self.diagnostics, &block.line, "CDS0031", message);
        }
        let top = if f.thumb { 7 } else { 11 };
        let mut saved = BTreeSet::new();
        for l in &block.body {
            for r in registers_named(&l.text.to_lowercase()) {
                if (4..=top).contains(&r) {
                    saved.insert(r);
                }
            }
        }
        let list: Vec<String> = saved.iter().map(|r| format!("r{r}")).collect();
        let list = list.join(", ");
        let (push, pop) = if list.is_empty() {
            ("lr".into(), "pc".into())
        } else {
            (format!("{list}, lr"), format!("{list}, pc"))
        };
        let at = &block.line;
        emit.push(at.with(format!("{}:", f.name)));
        emit.push(at.with(format!("push {{{push}}}")));
        emit.extend(block.body);
        emit.push(at.with(format!("{}:", block.end)));
        emit.push(at.with(format!("pop {{{pop}}}")));
    }

    fn call(&mut self, line: &Line, emit: &mut Vec<Line>, f: &Function, args: &[String]) {
        if args.len() != f.arguments {
            let message =
                format!("{} takes {} argument(s), got {}.", f.name, f.arguments, args.len());
            error(self.diagnostics, line, "CDS0032", message);
        }
        for (i, arg) in args.iter().enumerate().take(4) {
            // Arguments are set in order: one can't read a register an earlier one overwrote.
            if let Some(source) = try_register(arg).map(|r| r as usize) {
                if source < i && try_register(&args[source]) != Some(source as u32) {
                    let message = format!(
                        "Argument {} reads r{source}, which argument {} has already set. Reorder the registers.",
                        i + 1,
                        source + 1
                    );
                    error(self.diagnostics, line, "CDS0032", message);
                }
                if source == i {
                    continue;
                }
            }
            self.mov(line, emit, &format!("r{i}"), arg);
        }
        let target = &f.target;
        if f.thumb == self.thumb {
            emit.push(line.with(format!("bl {target}")));
        } else if self.arm_v5 {
            emit.push(line.with(format!("blx {target}")));
        } else if self.thumb {
            let message = format!(
                "Calling ARM code ({}) from Thumb needs the ARM9's blx; on the ARM7 call it from ARM code.",
                f.name
            );
            error(self.diagnostics, line, "CDS0033", message);
        } else {
            // ARMv4: no blx to an address. lr = the instruction after bx, then bx to target | 1.
            let scratch = self.scratch(0);
            self.clobbers(line, scratch, "for the call to Thumb code");
            emit.push(line.with(format!("ldr {scratch}, ={target} + 1")));
            emit.push(line.with("mov lr, pc"));
            emit.push(line.with(format!("bx {scratch}")));
        }
    }

    fn mov(&mut self, line: &Line, emit: &mut Vec<Line>, destination: &str, value: &str) {
        if let Some(source) = try_register(value) {
            let d = try_register(destination).unwrap_or(0);
            if d == source {
                return;
            }
            // Thumb's low-to-low mov must not use the high-register form (unpredictable before ARMv6).
            emit.push(line.with(if self.thumb && d < 8 && source < 8 {
                format!("adds {destination}, {value}, #0")
            } else {
                format!("mov {destination}, {value}")
            }));
            return;
        }
        self.set_register(line, emit, destination, value);
    }

    fn set_register(&mut self, line: &Line, emit: &mut Vec<Line>, register: &str, value: &str) {
        let value = value.trim().trim_start_matches('#');
        let Some(number) = try_number(value) else {
            emit.push(line.with(format!("ldr {register}, ={value}")));
            return;
        };
        let v = number as u32;
        if self.thumb {
            let low = try_register(register).is_some_and(|r| r < 8);
            emit.push(line.with(if v <= 0xFF && low {
                format!("movs {register}, #{v}")
            } else {
                format!("ldr {register}, =0x{v:X}")
            }));
            return;
        }
        if encode_immediate(v).is_some() {
            emit.push(line.with(format!("mov {register}, #0x{v:X}")));
            return;
        }
        if encode_immediate(!v).is_some() {
            emit.push(line.with(format!("mvn {register}, #0x{:X}", !v)));
            return;
        }
        // Two rotated 8-bit chunks: mov the one, orr the other.
        for shift in (0..32).step_by(2) {
            let low = v & 0xFFu32.rotate_right(shift);
            let high = v & !low;
            if low != 0 && encode_immediate(low).is_some() && encode_immediate(high).is_some() {
                emit.push(line.with(format!("mov {register}, #0x{high:X}")));
                emit.push(line.with(format!("orr {register}, {register}, #0x{low:X}")));
                return;
            }
        }
        emit.push(line.with(format!("ldr {register}, =0x{v:X}")));
    }

    /// cmp, then a jump to `label` when the condition is false (`negate`)
    /// or true.
    fn branch(
        &mut self,
        line: &Line,
        emit: &mut Vec<Line>,
        condition: &str,
        label: &str,
        negate: bool,
    ) {
        for (op, cond, inverse) in COMPARISONS {
            let Some(at) = condition.find(op).filter(|&at| at > 0) else { continue };
            let (left, right) = (condition[..at].trim(), condition[at + op.len()..].trim());
            if try_register(left).is_none() {
                let message = format!("The left side of \"{condition}\" must be a register.");
                error(self.diagnostics, line, "CDS0001", message);
                return;
            }
            self.compare(line, emit, left, right);
            self.conditional_jump(emit, line, if negate { inverse } else { cond }, label);
            return;
        }
        // "if r0" = "if r0 != 0".
        if try_register(condition).is_some() {
            self.compare(line, emit, condition, "0");
            self.conditional_jump(emit, line, if negate { "eq" } else { "ne" }, label);
            return;
        }
        let message = format!("\"{condition}\" is not a condition (register OP value).");
        error(self.diagnostics, line, "CDS0001", message);
    }

    fn compare(&mut self, line: &Line, emit: &mut Vec<Line>, register: &str, value: &str) {
        if try_register(value).is_some() {
            emit.push(line.with(format!("cmp {register}, {value}")));
            return;
        }
        let small = try_number(value.trim_start_matches('#')).filter(|&n| {
            if self.thumb {
                (0..=255).contains(&n) && try_register(register).is_some_and(|r| r < 8)
            } else {
                encode_immediate(n as u32).is_some() || encode_immediate((-n) as u32).is_some()
            }
        });
        if let Some(n) = small {
            emit.push(line.with(format!("cmp {register}, #{n}")));
            return;
        }
        let scratch = self.scratch(1);
        self.clobbers(line, scratch, "for the comparison value");
        self.set_register(line, emit, scratch, value);
        emit.push(line.with(format!("cmp {register}, {scratch}")));
    }

    /// A conditional jump that reaches anywhere: Thumb's conditional branch
    /// reaches only ±256 bytes, so it hops over a `b`.
    fn conditional_jump(&mut self, emit: &mut Vec<Line>, line: &Line, cond: &str, label: &str) {
        if !self.thumb {
            emit.push(line.with(format!("b{cond} :{label}")));
            return;
        }
        let skip = self.label("skip");
        let inverse = COMPARISONS
            .iter()
            .find_map(|&(_, c, i)| match () {
                () if c == cond => Some(i),
                () if i == cond => Some(c),
                () => None,
            })
            .unwrap_or("al");
        emit.push(line.with(format!("b{inverse} :{skip}")));
        emit.push(line.with(format!("b :{label}")));
        emit.push(line.with(format!("{skip}:")));
    }

    #[allow(clippy::too_many_arguments)]
    fn memory(
        &mut self,
        line: &Line,
        emit: &mut Vec<Line>,
        size: &str,
        offset: &str,
        base: &str,
        op: &str,
        value: &str,
    ) {
        let suffix = if size == "w" { "" } else { size };
        let s1 = self.scratch(0);
        self.clobbers(line, s1, "for the memory value");
        let address = format!("[{base}, #{offset}]");
        if op == "/=" {
            let message =
                "The ARM CPUs have no divide instruction: use the DS divider (04000280h) or SWI 9.";
            error(self.diagnostics, line, "CDS0001", message.into());
            return;
        }
        if op == "=" {
            self.mov(line, emit, s1, value);
            emit.push(line.with(format!("str{suffix} {s1}, {address}")));
            return;
        }
        emit.push(line.with(format!("ldr{suffix} {s1}, {address}")));
        let operation = match op {
            "+=" => "add",
            "-=" => "sub",
            "*=" => "mul",
            "|=" => "orr",
            "&=" => "and",
            "^=" => "eor",
            "<<=" => "lsl",
            _ => "lsr",
        };
        let mut operand = value.to_owned();
        let mut register = try_register(value).is_some();
        let number = try_number(value.trim_start_matches('#'));
        let shift = operation == "lsl" || operation == "lsr";
        let immediate_ok = number.is_some_and(|n| {
            shift
                || if self.thumb {
                    (operation == "add" || operation == "sub") && (0..=255).contains(&n)
                } else {
                    operation != "mul" && encode_immediate(n as u32).is_some()
                }
        });
        if !register && !immediate_ok {
            let s2 = self.scratch(1);
            self.clobbers(line, s2, "for the operand");
            self.set_register(line, emit, s2, value);
            operand = s2.to_owned();
            register = true;
        }
        let n = number.unwrap_or(0);
        let text = if self.thumb {
            if !register {
                if shift {
                    format!("{operation}s {s1}, {s1}, #{n}")
                } else {
                    format!("{operation}s {s1}, #{n}")
                }
            } else if operation == "add" || operation == "sub" {
                format!("{operation}s {s1}, {s1}, {operand}")
            } else if operation == "mul" {
                format!("muls {s1}, {operand}")
            } else {
                format!("{operation}s {s1}, {operand}")
            }
        } else if operation == "mul" {
            format!("mul {s1}, {operand}, {s1}")
        } else if shift {
            if register {
                format!("mov {s1}, {s1}, {operation} {operand}")
            } else {
                format!("mov {s1}, {s1}, {operation} #{n}")
            }
        } else if register {
            format!("{operation} {s1}, {s1}, {operand}")
        } else {
            format!("{operation} {s1}, {s1}, #{n}")
        };
        emit.push(line.with(text));
        emit.push(line.with(format!("str{suffix} {s1}, {address}")));
    }

    /// `*(...*(*(*base + off1) + off2)... + offN) = value`, skipping the
    /// write when a pointer on the way is 0.
    fn pointer_chain(
        &mut self,
        line: &Line,
        emit: &mut Vec<Line>,
        size: &str,
        chain: &str,
        value: &str,
    ) {
        let parts: Vec<&str> = chain.split('+').map(str::trim).filter(|p| !p.is_empty()).collect();
        if parts.len() < 2 {
            let message =
                "pointer needs a base and at least one offset: pointer $02100000 + $10 = 5.";
            error(self.diagnostics, line, "CDS0001", message.into());
            return;
        }
        let (s1, s2) = (self.scratch(0), self.scratch(1));
        self.clobbers(line, &format!("{s1} and {s2}"), "for the pointer chain");
        let end = self.label("pointer");
        self.set_register(line, emit, s1, parts[0]);
        emit.push(line.with(format!("ldr {s1}, [{s1}]")));
        for (i, part) in parts.iter().enumerate().skip(1) {
            emit.push(line.with(format!("cmp {s1}, #0")));
            self.conditional_jump(emit, line, "eq", &end);
            let last = i == parts.len() - 1;
            let Some(mut off) = try_number(part) else {
                error(
                    self.diagnostics,
                    line,
                    "CDS0001",
                    format!("Pointer offset \"{part}\" is not a number."),
                );
                return;
            };
            let fits = if self.thumb {
                (0..=124).contains(&off) && off % 4 == 0
            } else {
                off > -4096 && off < 4096
            };
            if !fits {
                self.set_register(line, emit, s2, part);
                emit.push(line.with(if self.thumb {
                    format!("adds {s1}, {s1}, {s2}")
                } else {
                    format!("add {s1}, {s1}, {s2}")
                }));
                off = 0;
            }
            if !last {
                emit.push(line.with(format!("ldr {s1}, [{s1}, #{off}]")));
                continue;
            }
            self.mov(line, emit, s2, value);
            let suffix = if size == "w" { "" } else { size };
            emit.push(line.with(format!("str{suffix} {s2}, [{s1}, #{off}]")));
        }
        emit.push(line.with(format!("{end}:")));
    }
}

/// Parameter names as r0-r3.
fn substitute_parameters(parameters: &[String], text: &str) -> String {
    replace_identifiers(text, false, |id| {
        parameters.iter().position(|p| p == id).map(|i| format!("r{i}"))
    })
}

/// The registers a (lowercase) line names as `rN`, `fp`, `sl` or `sb`.
fn registers_named(text: &str) -> Vec<u32> {
    let mut out = Vec::new();
    let mut prev: Option<char> = None;
    let mut word = String::new();
    let mut flush = |word: &mut String, before: Option<char>| {
        let named = matches!(word.as_str(), "fp" | "sl" | "sb")
            || (word.len() >= 2
                && word.len() <= 3
                && word.starts_with('r')
                && word[1..].bytes().all(|b| b.is_ascii_digit()));
        if named && before != Some('$') {
            if let Some(r) = try_register(word) {
                out.push(r);
            }
        }
        word.clear();
    };
    let mut before = None;
    for c in text.chars() {
        if c.is_alphanumeric() || c == '_' {
            if word.is_empty() {
                before = prev;
            }
            word.push(c);
        } else if !word.is_empty() {
            flush(&mut word, before);
        }
        prev = Some(c);
    }
    if !word.is_empty() {
        flush(&mut word, before);
    }
    out
}
