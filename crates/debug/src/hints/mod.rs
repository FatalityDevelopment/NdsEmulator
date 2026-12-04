//! Analysis hints: what each instruction of a stretch of ARM or Thumb code
//! does with the values it sees, for a disassembly's comment column
//! (`r1 = 0x04000240 VRAMCNT_A`, `r0 ← [0x02123456] = 0x00000005`,
//! `[0x04000240 VRAMCNT_A] ← r1 (= 0x83)`, `SWI 0x0B CpuSet`).
//!
//! The rows are walked in order, keeping the register values that are
//! known: set by an instruction from known inputs, or, at the row a paused
//! CPU stands on, taken from the CPU. A call clobbers r0–r3, r12 and lr, a
//! conditional instruction makes what it writes unknown, and anything not
//! decoded here, a row a branch in the listing goes to, or code reached
//! only by a jump makes everything unknown.
//! Loads read memory without side effects and never read I/O. The wording
//! follows Ps2Emulator's hints, so Code Designer's comment column reads
//! the same with either.

mod names;

use nds_system::Nds;

use crate::{
    Cpu,
    disasm::{Flow, Instruction},
    space,
};

pub use names::{io_name, swi_name};

/// How much the hints say.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum HintLevel {
    /// Nothing.
    #[default]
    None,
    /// Only hints that name a place: loads and stores, I/O registers,
    /// jumps through registers and BIOS calls.
    Addresses,
    /// Everything: values too, and the known arguments of calls.
    Full,
}

/// A paused CPU's state: the rows from its PC on start from its registers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Seed {
    /// Where it stands.
    pub pc: u32,
    /// Whether it runs Thumb code.
    pub thumb: bool,
    /// r0–r14.
    pub regs: [u32; 15],
}

impl Seed {
    /// `cpu`'s state now.
    #[must_use]
    pub fn of(nds: &Nds, cpu: Cpu) -> Self {
        let arm = cpu.arm(nds);
        Self { pc: arm.pc(), thumb: arm.cpsr().thumb(), regs: std::array::from_fn(|i| arm.reg(i)) }
    }
}

/// The hint of each of `rows` (consecutive instructions of `cpu`, all ARM
/// or all `thumb`), empty where there is nothing to say.
pub fn hints(
    nds: &mut Nds,
    cpu: Cpu,
    rows: &[Instruction],
    thumb: bool,
    seed: Option<Seed>,
    level: HintLevel,
) -> Vec<String> {
    if level == HintLevel::None {
        return vec![String::new(); rows.len()];
    }
    // Rows a branch in the listing goes to are reached with other values
    // too: nothing carries into them.
    let targets: Vec<u32> =
        rows.iter().filter(|row| row.flow != Flow::Normal).filter_map(|row| row.target).collect();
    let mut walk = Walk { nds, cpu, level, regs: [None; 16], conditional: false, left: false };
    rows.iter()
        .map(|row| {
            if targets.contains(&row.address) {
                walk.forget_all();
            }
            if let Some(seed) = seed.filter(|s| s.thumb == thumb && s.pc == row.address) {
                for (to, from) in walk.regs.iter_mut().zip(seed.regs) {
                    *to = Some(from);
                }
            }
            walk.row(row, thumb)
        })
        .collect()
}

/// Registers a call clobbers: r0–r3, r12, lr.
const CALL_CLOBBERED: [usize; 6] = [0, 1, 2, 3, 12, 14];
const SP: usize = 13;
const LR: usize = 14;
const PC: usize = 15;

struct Walk<'a> {
    nds: &'a mut Nds,
    cpu: Cpu,
    level: HintLevel,
    /// What is known of r0–r15 (r15 as the instruction reads it).
    regs: [Option<u32>; 16],
    /// The row runs only if its condition holds.
    conditional: bool,
    /// Control leaves the row other than to the next one, always.
    left: bool,
}

fn reg_name(r: usize) -> String {
    match r {
        SP => "sp".into(),
        LR => "lr".into(),
        PC => "pc".into(),
        _ => format!("r{r}"),
    }
}

fn hex(value: u32, size: u32) -> String {
    match size {
        1 => format!("0x{value:02X}"),
        2 => format!("0x{value:04X}"),
        _ => format!("0x{value:08X}"),
    }
}

fn is_io(address: u32) -> bool {
    address >> 24 == 0x04
}

/// The shift unit: `kind` 0–3 (LSL, LSR, ASR, ROR) by `amount`, an
/// immediate amount (`imm`, where 0 means 32 or RRX) or a register's.
fn shift(kind: u32, value: u32, amount: u32, imm: bool) -> Option<u32> {
    Some(match (kind, amount) {
        (_, 0) if !imm => value,
        (0, 0) => value,
        (0, 1..32) => value << amount,
        (0, _) => 0,
        (1, 0) => 0,
        (1, 1..32) => value >> amount,
        (1, _) => 0,
        (2, 0) => ((value as i32) >> 31) as u32,
        (2, 1..32) => ((value as i32) >> amount) as u32,
        (2, _) => ((value as i32) >> 31) as u32,
        (_, 0) => return None, // RRX needs the carry.
        _ => value.rotate_right(amount % 32),
    })
}

fn sign_extend(value: u32, bits: u32) -> u32 {
    (((value << (32 - bits)) as i32) >> (32 - bits)) as u32
}

fn list_text(list: u32) -> String {
    (0..16).filter(|r| list & (1 << r) != 0).map(reg_name).collect::<Vec<_>>().join(", ")
}

impl Walk<'_> {
    fn get(&self, r: usize) -> Option<u32> {
        self.regs[r]
    }

    fn set(&mut self, r: usize, value: Option<u32>) {
        if r == PC {
            self.left |= !self.conditional;
            return;
        }
        self.regs[r] = if self.conditional { None } else { value };
    }

    fn forget_all(&mut self) {
        self.regs = [None; 16];
    }

    fn full(&self) -> bool {
        self.level == HintLevel::Full
    }

    /// An address and the name of the I/O register there.
    fn place(&self, address: u32) -> String {
        match io_name(self.cpu, address) {
            Some(name) => format!("0x{address:08X} {name}"),
            None => format!("0x{address:08X}"),
        }
    }

    /// Reads `size` bytes of memory at `address` without side effects; not
    /// I/O.
    fn load(&mut self, address: u32, size: u32, signed: bool) -> Option<u32> {
        if is_io(address) {
            return None;
        }
        let aligned = address & !(size - 1);
        let space = space::find(self.cpu.id())?;
        let (bytes, unreadable) =
            space::read(self.nds, space, u64::from(aligned), size as usize, true);
        if !unreadable.is_empty() {
            return None;
        }
        let mut word = [0u8; 4];
        word[..bytes.len()].copy_from_slice(&bytes);
        let value = u32::from_le_bytes(word);
        Some(match (size, signed) {
            // ARM rotates a misaligned word into place.
            (4, _) => value.rotate_right((address & 3) * 8),
            (2, true) => sign_extend(value, 16),
            (1, true) => sign_extend(value, 8),
            _ => value,
        })
    }

    fn row(&mut self, row: &Instruction, thumb: bool) -> String {
        let pc = row.address.wrapping_add(if thumb { 4 } else { 8 });
        self.regs[PC] = Some(pc);
        self.left = false;
        let mut hint = if thumb {
            self.conditional = false;
            let op = u16::from_le_bytes([row.bytes[0], row.bytes[1]]);
            self.thumb(row, op)
        } else {
            let op = u32::from_le_bytes([row.bytes[0], row.bytes[1], row.bytes[2], row.bytes[3]]);
            self.conditional = op >> 28 != 0xE && op >> 28 != 0xF;
            self.arm(row, op)
        };
        match row.flow {
            Flow::Call => {
                if hint.is_empty() && self.full() {
                    hint = self.call_hint(row.target);
                }
                // The callee's return clobbers these, taken or not.
                for r in CALL_CLOBBERED {
                    self.regs[r] = None;
                }
            }
            Flow::Syscall => {
                for r in CALL_CLOBBERED {
                    self.regs[r] = None;
                }
            }
            Flow::Jump | Flow::Return if !self.conditional => self.left = true,
            Flow::Invalid => self.left = true,
            _ => {}
        }
        if self.left {
            // The next row is reached from elsewhere.
            self.forget_all();
        }
        self.regs[PC] = None;
        hint
    }

    /// `→ 0x02001000 (r0 = 0x00000001)`: a call's target and its known
    /// arguments.
    fn call_hint(&self, target: Option<u32>) -> String {
        let args: Vec<String> = (0..4)
            .filter_map(|r| self.get(r).map(|v| format!("{} = {}", reg_name(r), hex(v, 4))))
            .collect();
        match (target, args.is_empty()) {
            (_, true) => String::new(),
            (Some(target), false) => format!("→ 0x{target:08X} ({})", args.join(", ")),
            (None, false) => format!("({})", args.join(", ")),
        }
    }

    /// A jump or call through register `rm`.
    fn jump_hint(&self, rm: usize, call: bool) -> String {
        let Some(target) = self.get(rm) else { return String::new() };
        let mode = if target & 1 != 0 { " (Thumb)" } else { "" };
        let to = format!("→ 0x{:08X}{mode}", target & !1);
        if call && self.full() {
            let args = self.call_hint(None);
            if !args.is_empty() {
                return format!("{to} {args}");
            }
        }
        to
    }

    fn swi_hint(&self, number: u32) -> String {
        match swi_name(self.cpu, number) {
            Some(name) => format!("SWI 0x{number:02X} {name}"),
            None => format!("SWI 0x{number:02X}"),
        }
    }

    /// `rd` gets `value`, an ALU result.
    fn result(&mut self, rd: usize, value: Option<u32>) -> String {
        let conditional = self.conditional;
        self.set(rd, value);
        let Some(value) = value else { return String::new() };
        if conditional || rd == PC {
            return String::new();
        }
        let named = io_name(self.cpu, value);
        if !self.full() && named.is_none() {
            return String::new();
        }
        format!("{} = {}", reg_name(rd), self.place(value))
    }

    /// A load of `size` bytes into `rd`, or a store of `rd`'s, at
    /// `address`.
    fn transfer(
        &mut self,
        load: bool,
        rd: usize,
        address: Option<u32>,
        size: u32,
        signed: bool,
    ) -> String {
        let Some(address) = address else {
            if load {
                self.set(rd, None);
            }
            return String::new();
        };
        if load {
            let value = self.load(address, size, signed);
            self.set(rd, value);
            let mut hint = format!("{} ← [{}]", reg_name(rd), self.place(address));
            if let Some(value) = value.filter(|_| self.full()) {
                hint += &format!(" = {}", hex(value, if signed { 4 } else { size }));
            }
            hint
        } else {
            let mut hint = format!("[{}] ← {}", self.place(address), reg_name(rd));
            if let Some(value) = self.get(rd).filter(|_| self.full()) {
                let value = if size == 4 { value } else { value & ((1 << (size * 8)) - 1) };
                hint += &format!(" (= {})", hex(value, size));
            }
            hint
        }
    }

    /// LDM/STM (PUSH/POP): `rn` the base, `before`/`up` the addressing
    /// mode, `writeback`, `user` the S bit.
    #[allow(clippy::too_many_arguments, clippy::fn_params_excessive_bools)]
    fn block(
        &mut self,
        load: bool,
        rn: usize,
        list: u32,
        before: bool,
        up: bool,
        writeback: bool,
        user: bool,
    ) -> String {
        let count = list.count_ones();
        let base = self.get(rn);
        let start = base.map(|b| match (before, up) {
            (false, true) => b,
            (true, true) => b.wrapping_add(4),
            (false, false) => b.wrapping_sub(4 * count).wrapping_add(4),
            (true, false) => b.wrapping_sub(4 * count),
        });
        if load {
            let mut at = start;
            for r in (0..16).filter(|r| list & (1 << r) != 0) {
                let value = at.and_then(|a| self.load(a, 4, false));
                self.set(r, if user { None } else { value });
                at = at.map(|a| a.wrapping_add(4));
            }
        }
        if writeback && !(load && list & (1 << rn) != 0) {
            let end = base
                .map(|b| if up { b.wrapping_add(4 * count) } else { b.wrapping_sub(4 * count) });
            self.set(rn, end);
        }
        match start {
            Some(start) if count != 0 => {
                if load {
                    format!("{} ← [{}]", list_text(list), self.place(start))
                } else {
                    format!("[{}] ← {}", self.place(start), list_text(list))
                }
            }
            _ => String::new(),
        }
    }

    // ── ARM ─────────────────────────────────────────────────────────────

    fn arm(&mut self, row: &Instruction, op: u32) -> String {
        let bits = |at: u32, n: u32| (op >> at) & ((1 << n) - 1);
        let reg = |at: u32| bits(at, 4) as usize;
        if op >> 28 == 0xF {
            // ARMv5's unconditional space: BLX to an address (a call the
            // flow handles) and PLD; anything else is not decoded.
            if bits(25, 3) != 0b101 && op & 0x0D70_F000 != 0x0550_F000 {
                self.left = true;
            }
            return String::new();
        }
        match bits(25, 3) {
            0b000 => {
                if op & 0x0FC0_00F0 == 0x0000_0090 {
                    // MUL, MLA.
                    let product =
                        self.get(reg(0)).zip(self.get(reg(8))).map(|(a, b)| a.wrapping_mul(b));
                    let value = if op & (1 << 21) != 0 {
                        product.zip(self.get(reg(12))).map(|(p, n)| p.wrapping_add(n))
                    } else {
                        product
                    };
                    self.result(reg(16), value)
                } else if op & 0x0F80_00F0 == 0x0080_0090 {
                    // Long multiplies.
                    self.set(reg(12), None);
                    self.set(reg(16), None);
                    String::new()
                } else if op & 0x0FB0_0FF0 == 0x0100_0090 {
                    // SWP, SWPB.
                    self.set(reg(12), None);
                    String::new()
                } else if op & 0x90 == 0x90 {
                    self.arm_halfword(op)
                } else if bits(23, 2) == 0b10 && op & (1 << 20) == 0 {
                    self.arm_misc(op)
                } else {
                    self.arm_data(row, op)
                }
            }
            0b001 => {
                if bits(23, 2) == 0b10 && op & (1 << 20) == 0 {
                    // MSR with an immediate (or undefined).
                    String::new()
                } else {
                    self.arm_data(row, op)
                }
            }
            0b010 | 0b011 => {
                if op & (1 << 25) != 0 && op & 0x10 != 0 {
                    self.left = true;
                    return String::new();
                }
                self.arm_single(op)
            }
            0b100 => self.block(
                op & (1 << 20) != 0,
                reg(16),
                bits(0, 16),
                op & (1 << 24) != 0,
                op & (1 << 23) != 0,
                op & (1 << 21) != 0,
                op & (1 << 22) != 0,
            ),
            0b101 => String::new(), // B, BL: the flow handles them.
            0b110 => {
                // LDC, STC.
                if op & (1 << 21) != 0 {
                    self.set(reg(16), None);
                }
                String::new()
            }
            _ => {
                if op & (1 << 24) != 0 {
                    return self.swi_hint(bits(16, 8));
                }
                if op & 0x0010_0010 == 0x0010_0010 {
                    // MRC.
                    let rd = reg(12);
                    if rd != PC {
                        self.set(rd, None);
                    }
                }
                String::new()
            }
        }
    }

    /// The second operand of a data-processing instruction.
    fn operand2(&self, op: u32) -> Option<u32> {
        if op & (1 << 25) != 0 {
            return Some((op & 0xFF).rotate_right(((op >> 8) & 0xF) * 2));
        }
        let (rm, kind) = ((op & 0xF) as usize, (op >> 5) & 3);
        if op & 0x10 != 0 {
            // By a register: the PC reads 4 further on.
            let value = self.get(rm)?.wrapping_add(if rm == PC { 4 } else { 0 });
            let amount = self.get(((op >> 8) & 0xF) as usize)? & 0xFF;
            shift(kind, value, amount, false)
        } else {
            shift(kind, self.get(rm)?, (op >> 7) & 0x1F, true)
        }
    }

    fn arm_data(&mut self, _row: &Instruction, op: u32) -> String {
        let opcode = (op >> 21) & 0xF;
        let (rn, rd) = (((op >> 16) & 0xF) as usize, ((op >> 12) & 0xF) as usize);
        if (8..12).contains(&opcode) {
            // TST, TEQ, CMP, CMN: flags only.
            return String::new();
        }
        let b = self.operand2(op);
        let a = self.get(rn);
        let both = a.zip(b);
        let value = match opcode {
            0x0 => both.map(|(a, b)| a & b),
            0x1 => both.map(|(a, b)| a ^ b),
            0x2 => both.map(|(a, b)| a.wrapping_sub(b)),
            0x3 => both.map(|(a, b)| b.wrapping_sub(a)),
            0x4 => both.map(|(a, b)| a.wrapping_add(b)),
            0xC => both.map(|(a, b)| a | b),
            0xD => b,
            0xE => both.map(|(a, b)| a & !b),
            0xF => b.map(|b| !b),
            _ => None, // ADC, SBC, RSC need the carry.
        };
        self.result(rd, value)
    }

    /// BX, BLX (register), MRS, MSR, CLZ and the rest of that space.
    fn arm_misc(&mut self, op: u32) -> String {
        let rm = (op & 0xF) as usize;
        let rd = ((op >> 12) & 0xF) as usize;
        match op & 0x0FFF_FFF0 {
            0x012F_FF10 => return self.jump_hint(rm, false),
            0x012F_FF30 => return self.jump_hint(rm, true),
            _ => {}
        }
        if op & 0x0FBF_0FFF == 0x010F_0000 {
            // MRS.
            self.set(rd, None);
        } else if op & 0x0FB0_FFF0 == 0x0120_F000 {
            // MSR: no register changes.
        } else if op & 0x0FFF_0FF0 == 0x016F_0F10 {
            // CLZ.
            let value = self.get(rm).map(u32::leading_zeros);
            return self.result(rd, value);
        } else {
            self.left = true;
        }
        String::new()
    }

    /// The address of a single or halfword transfer, applying writeback.
    fn address(&mut self, op: u32, offset: Option<u32>, rd: usize, load: bool) -> Option<u32> {
        let rn = ((op >> 16) & 0xF) as usize;
        let (before, up, writeback) =
            (op & (1 << 24) != 0, op & (1 << 23) != 0, op & (1 << 21) != 0);
        let base = self.get(rn);
        let moved =
            base.zip(offset).map(|(b, o)| if up { b.wrapping_add(o) } else { b.wrapping_sub(o) });
        if (!before || writeback) && !(load && rn == rd) {
            self.set(rn, moved);
        }
        if before { moved } else { base }
    }

    fn arm_single(&mut self, op: u32) -> String {
        let rd = ((op >> 12) & 0xF) as usize;
        let load = op & (1 << 20) != 0;
        let offset = if op & (1 << 25) == 0 {
            Some(op & 0xFFF)
        } else {
            self.get((op & 0xF) as usize)
                .and_then(|v| shift((op >> 5) & 3, v, (op >> 7) & 0x1F, true))
        };
        let address = self.address(op, offset, rd, load);
        let size = if op & (1 << 22) != 0 { 1 } else { 4 };
        self.transfer(load, rd, address, size, false)
    }

    fn arm_halfword(&mut self, op: u32) -> String {
        let rd = ((op >> 12) & 0xF) as usize;
        let load = op & (1 << 20) != 0;
        let offset = if op & (1 << 22) != 0 {
            Some((op >> 4) & 0xF0 | op & 0xF)
        } else {
            self.get((op & 0xF) as usize)
        };
        match ((op >> 5) & 3, load) {
            (1, _) => {
                let address = self.address(op, offset, rd, load);
                self.transfer(load, rd, address, 2, false)
            }
            (2, true) | (3, true) => {
                let address = self.address(op, offset, rd, load);
                let size = if (op >> 5) & 3 == 2 { 1 } else { 2 };
                self.transfer(true, rd, address, size, true)
            }
            (2, false) => {
                // LDRD.
                let address = self.address(op, offset, rd, true);
                self.set(rd, None);
                self.set(rd | 1, None);
                address
                    .map(|a| {
                        format!("{}, {} ← [{}]", reg_name(rd), reg_name(rd | 1), self.place(a))
                    })
                    .unwrap_or_default()
            }
            _ => {
                // STRD.
                let address = self.address(op, offset, rd, false);
                address
                    .map(|a| {
                        format!("[{}] ← {}, {}", self.place(a), reg_name(rd), reg_name(rd | 1))
                    })
                    .unwrap_or_default()
            }
        }
    }

    // ── Thumb ───────────────────────────────────────────────────────────

    fn thumb(&mut self, row: &Instruction, op: u16) -> String {
        let op = u32::from(op);
        let bits = |at: u32, n: u32| (op >> at) & ((1 << n) - 1);
        let low = |at: u32| bits(at, 3) as usize;
        let pc = self.get(PC).unwrap_or(0);
        match op >> 11 {
            0b00000..=0b00010 => {
                let value = self.get(low(3)).and_then(|v| shift(bits(11, 2), v, bits(6, 5), true));
                self.result(low(0), value)
            }
            0b00011 => {
                let b = if op & (1 << 10) != 0 { Some(bits(6, 3)) } else { self.get(low(6)) };
                let value = self.get(low(3)).zip(b).map(|(a, b)| {
                    if op & (1 << 9) != 0 { a.wrapping_sub(b) } else { a.wrapping_add(b) }
                });
                self.result(low(0), value)
            }
            0b00100..=0b00111 => {
                let (rd, imm) = (low(8), bits(0, 8));
                let value = match bits(11, 2) {
                    0 => Some(imm),
                    1 => return String::new(), // CMP
                    2 => self.get(rd).map(|v| v.wrapping_add(imm)),
                    _ => self.get(rd).map(|v| v.wrapping_sub(imm)),
                };
                self.result(rd, value)
            }
            0b01000 if op & (1 << 10) == 0 => {
                let (rd, rs) = (low(0), low(3));
                let (a, b) = (self.get(rd), self.get(rs));
                let both = a.zip(b);
                let by = |kind| both.and_then(|(a, b)| shift(kind, a, b & 0xFF, false));
                let value = match bits(6, 4) {
                    0x0 => both.map(|(a, b)| a & b),
                    0x1 => both.map(|(a, b)| a ^ b),
                    0x2 => by(0),
                    0x3 => by(1),
                    0x4 => by(2),
                    0x7 => by(3),
                    0x8 | 0xA | 0xB => return String::new(), // TST, CMP, CMN
                    0x9 => b.map(u32::wrapping_neg),
                    0xC => both.map(|(a, b)| a | b),
                    0xD => both.map(|(a, b)| a.wrapping_mul(b)),
                    0xE => both.map(|(a, b)| a & !b),
                    0xF => b.map(|b| !b),
                    _ => None, // ADC, SBC
                };
                self.result(rd, value)
            }
            0b01000 => {
                // Hi registers.
                let rd = (bits(0, 3) | bits(7, 1) << 3) as usize;
                let rm = bits(3, 4) as usize;
                match bits(8, 2) {
                    0 => {
                        let value = self.get(rd).zip(self.get(rm)).map(|(a, b)| a.wrapping_add(b));
                        self.result(rd, value)
                    }
                    1 => String::new(),
                    2 => {
                        let value = self.get(rm);
                        self.result(rd, value)
                    }
                    _ => self.jump_hint(rm, op & (1 << 7) != 0),
                }
            }
            0b01001 => {
                let address = (pc & !3).wrapping_add(bits(0, 8) * 4);
                self.transfer(true, low(8), Some(address), 4, false)
            }
            0b01010 | 0b01011 => {
                let address =
                    self.get(low(3)).zip(self.get(low(6))).map(|(a, b)| a.wrapping_add(b));
                let (load, size, signed) = match bits(9, 3) {
                    0 => (false, 4, false),
                    1 => (false, 2, false),
                    2 => (false, 1, false),
                    3 => (true, 1, true),
                    4 => (true, 4, false),
                    5 => (true, 2, false),
                    6 => (true, 1, false),
                    _ => (true, 2, true),
                };
                self.transfer(load, low(0), address, size, signed)
            }
            0b01100..=0b01111 => {
                let size = if op & (1 << 12) != 0 { 1 } else { 4 };
                let address = self.get(low(3)).map(|b| b.wrapping_add(bits(6, 5) * size));
                self.transfer(op & (1 << 11) != 0, low(0), address, size, false)
            }
            0b10000 | 0b10001 => {
                let address = self.get(low(3)).map(|b| b.wrapping_add(bits(6, 5) * 2));
                self.transfer(op & (1 << 11) != 0, low(0), address, 2, false)
            }
            0b10010 | 0b10011 => {
                let address = self.get(SP).map(|b| b.wrapping_add(bits(0, 8) * 4));
                self.transfer(op & (1 << 11) != 0, low(8), address, 4, false)
            }
            0b10100 | 0b10101 => {
                let base = if op & (1 << 11) != 0 { self.get(SP) } else { Some(pc & !3) };
                let value = base.map(|b| b.wrapping_add(bits(0, 8) * 4));
                self.result(low(8), value)
            }
            0b10110 | 0b10111 => match bits(8, 4) {
                0b0000 => {
                    let delta = bits(0, 7) * 4;
                    let value = self.get(SP).map(|sp| {
                        if op & 0x80 != 0 { sp.wrapping_sub(delta) } else { sp.wrapping_add(delta) }
                    });
                    self.set(SP, value);
                    String::new()
                }
                0b0100 | 0b0101 => {
                    self.block(false, SP, bits(0, 8) | bits(8, 1) << LR, true, false, true, false)
                }
                0b1100 | 0b1101 => {
                    self.block(true, SP, bits(0, 8) | bits(8, 1) << PC, false, true, true, false)
                }
                0b1110 => String::new(), // BKPT
                _ => {
                    self.left = true;
                    String::new()
                }
            },
            0b11000 | 0b11001 => {
                self.block(op & (1 << 11) != 0, low(8), bits(0, 8), false, true, true, false)
            }
            0b11010 | 0b11011 => {
                if bits(8, 4) == 0xF {
                    return self.swi_hint(bits(0, 8));
                }
                String::new() // Conditional branches: the flow handles them.
            }
            0b11110 if row.bytes.len() == 2 => {
                // A BL prefix on its own: lr holds the upper half of the
                // target.
                let value = pc.wrapping_add(sign_extend(bits(0, 11), 11) << 12);
                self.set(LR, Some(value));
                String::new()
            }
            _ => String::new(), // B, BL, BLX: the flow handles them.
        }
    }
}

#[cfg(test)]
mod tests {
    use nds_arm::Model;

    use super::*;
    use crate::disasm;

    const BASE: u32 = 0x0200_0000;

    fn arm_rows(ops: &[u32]) -> Vec<Instruction> {
        ops.iter()
            .enumerate()
            .map(|(i, &op)| disasm::arm(Model::Arm9, BASE + 4 * i as u32, op))
            .collect()
    }

    fn thumb_rows(ops: &[u16]) -> Vec<Instruction> {
        ops.iter()
            .enumerate()
            .map(|(i, &op)| disasm::thumb(Model::Arm9, BASE + 2 * i as u32, op, 0))
            .collect()
    }

    #[test]
    fn arm_values_loads_and_stores() {
        let mut nds = Nds::new();
        nds.hw.write9::<4>(BASE + 0x20, 0x1234_5678);
        let rows = arm_rows(&[
            0xE3A0_1301, // mov r1, #0x04000000
            0xE381_1E24, // orr r1, r1, #0x240
            0xE3A0_2083, // mov r2, #0x83
            0xE5C1_2000, // strb r2, [r1]
            0xE591_3000, // ldr r3, [r1]
            0xE59F_0004, // ldr r0, [pc, #4]  (0x02000020)
            0xEF0B_0000, // swi 0x0B0000
            0xE1A0_4000, // mov r4, r0
        ]);
        let hints = hints(&mut nds, Cpu::Arm9, &rows, false, None, HintLevel::Full);
        assert_eq!(
            hints,
            [
                "r1 = 0x04000000 DISPCNT",
                "r1 = 0x04000240 VRAMCNT_A",
                "r2 = 0x00000083",
                "[0x04000240 VRAMCNT_A] ← r2 (= 0x83)",
                "r3 ← [0x04000240 VRAMCNT_A]",
                "r0 ← [0x02000020] = 0x12345678",
                "SWI 0x0B CpuSet",
                "", // r0 is the BIOS's now.
            ]
        );
        let places = super::hints(&mut nds, Cpu::Arm9, &rows, false, None, HintLevel::Addresses);
        assert_eq!(places[2], "");
        assert_eq!(places[3], "[0x04000240 VRAMCNT_A] ← r2");
        assert_eq!(places[5], "r0 ← [0x02000020]");
        let none = super::hints(&mut nds, Cpu::Arm9, &rows, false, None, HintLevel::None);
        assert!(none.iter().all(String::is_empty));
    }

    #[test]
    fn calls_conditions_and_jumps_forget() {
        let mut nds = Nds::new();
        let rows = arm_rows(&[
            0xE3A0_0001, // mov r0, #1
            0xE3A0_4002, // mov r4, #2
            0xEB00_0010, // bl
            0xE1A0_5000, // mov r5, r0  (r0 unknown after the call)
            0xE1A0_5004, // mov r5, r4  (r4 survives)
            0x03A0_6001, // moveq r6, #1
            0xE1A0_7006, // mov r7, r6  (unknown)
            0xE12F_FF1E, // bx lr
            0xE1A0_8004, // mov r8, r4  (reached from elsewhere)
        ]);
        let hints = hints(&mut nds, Cpu::Arm9, &rows, false, None, HintLevel::Full);
        assert_eq!(hints[2], "→ 0x02000050 (r0 = 0x00000001)");
        assert_eq!(hints[3], "");
        assert_eq!(hints[4], "r5 = 0x00000002");
        assert_eq!(hints[5], "");
        assert_eq!(hints[6], "");
        assert_eq!(hints[8], "");
    }

    #[test]
    fn branch_targets_start_unknown() {
        let mut nds = Nds::new();
        let rows = arm_rows(&[
            0xE3A0_4004, // mov r4, #4
            0x0A00_0000, // beq to the row after next
            0xE3A0_4006, // mov r4, #6
            0xE1A0_0004, // mov r0, r4  (r4 is 4 or 6 here)
        ]);
        let hints = hints(&mut nds, Cpu::Arm9, &rows, false, None, HintLevel::Full);
        assert_eq!(hints[2], "r4 = 0x00000006");
        assert_eq!(hints[3], "");
    }

    #[test]
    fn a_paused_cpu_seeds_its_row() {
        let mut nds = Nds::new();
        let rows = arm_rows(&[0xE1A0_0000, 0xE281_2004]); // nop; add r2, r1, #4
        let mut regs = [0; 15];
        regs[1] = 0x0400_023C;
        let seed = Seed { pc: BASE + 4, thumb: false, regs };
        let hints = hints(&mut nds, Cpu::Arm9, &rows, false, Some(seed), HintLevel::Full);
        assert_eq!(hints[1], "r2 = 0x04000240 VRAMCNT_A");
    }

    #[test]
    fn thumb_values_loads_and_stack() {
        let mut nds = Nds::new();
        nds.hw.write9::<4>(BASE + 8, 0x0400_0304);
        let rows = thumb_rows(&[
            0x2005, // movs r0, #5
            0x4901, // ldr r1, [pc, #4]  (0x02000008)
            0x8008, // strh r0, [r1]
            0xB510, // push {r4, lr}
            0xDF0B, // swi 0x0B
        ]);
        let mut regs = [0; 15];
        regs[13] = 0x0300_0100;
        let seed = Seed { pc: BASE, thumb: true, regs };
        let hints = hints(&mut nds, Cpu::Arm9, &rows, true, Some(seed), HintLevel::Full);
        assert_eq!(
            hints,
            [
                "r0 = 0x00000005",
                "r1 ← [0x02000008] = 0x04000304",
                "[0x04000304 POWCNT1] ← r0 (= 0x0005)",
                "[0x030000F8] ← r4, lr",
                "SWI 0x0B CpuSet",
            ]
        );
    }
}
