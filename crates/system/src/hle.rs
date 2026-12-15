//! High-level emulation of the BIOS's SWI functions, for running without
//! BIOS dumps.
//!
//! | SWI | ARM9 | ARM7 | Function |
//! |---|---|---|---|
//! | `0x00` | ✓ | ✓ | SoftReset (ignored) |
//! | `0x03` | ✓ | ✓ | WaitByLoop: r0 × 4 cycles |
//! | `0x04` | ✓ | ✓ | IntrWait: r0 discard old flags, r1 mask; flags at `[DTCM + 0x3FF8]` / `[0x0380_FFF8]` |
//! | `0x05` | ✓ | ✓ | VBlankIntrWait |
//! | `0x06` | ✓ | ✓ | Halt |
//! | `0x07` | | ✓ | Sleep (as Halt) |
//! | `0x08` | | ✓ | SoundBias: r0 = 0 off, else on |
//! | `0x09` | ✓ | ✓ | Div: r0 / r1 → r0 quotient, r1 remainder, r3 |quotient| |
//! | `0x0B` | ✓ | ✓ | CpuSet |
//! | `0x0C` | ✓ | ✓ | CpuFastSet |
//! | `0x0D` | ✓ | ✓ | Sqrt |
//! | `0x0E` | ✓ | ✓ | GetCRC16: r0 initial, r1 address, r2 length |
//! | `0x0F` | ✓ | ✓ | IsDebugger: 0 |
//! | `0x10` | ✓ | ✓ | BitUnPack |
//! | `0x11` | ✓ | ✓ | LZ77UnCompReadNormalWrite8bit |
//! | `0x12` | ✓ | ✓ | LZ77UnCompReadByCallbackWrite16bit |
//! | `0x13` | ✓ | ✓ | HuffUnCompReadByCallback |
//! | `0x14` | ✓ | ✓ | RLUnCompReadNormalWrite8bit |
//! | `0x15` | ✓ | ✓ | RLUnCompReadByCallbackWrite16bit |
//! | `0x16` | ✓ | | Diff8bitUnFilterWrite8bit |
//! | `0x18` | ✓ | | Diff16bitUnFilter |
//! | `0x1A`–`0x1C` | | ✓ | GetSineTable, GetPitchTable, GetVolumeTable |
//! | `0x1D` | | ✓ | GetBootProcs (0) |
//! | `0x1F` | ✓ | ✓ | CustomPost (ARM9: POSTFLG = r0) / CustomHalt (ARM7: HALTCNT = r2) |
//!
//! The waiting functions return to the SWI instruction itself with the CPU
//! halted: after the IRQ handler returns the SWI runs again and checks the
//! flags, which is what the BIOS's loop observably does. Callback functions
//! run guest code (the callbacks in the r3 structure) on the CPU until it
//! returns to the stub's callback-return loop.
//!
//! Reference: GBATEK "BIOS Functions" and its subsections.

use nds_arm::{Arm, Bus, Model};

use crate::{bios::CALLBACK_RETURN, sound_tables};

/// What the run loop must do after an SWI.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Outcome {
    /// Extra cycles the function took (in the CPU's own cycles).
    pub cycles: u64,
    /// Halt the CPU.
    pub halt: bool,
}

/// Per-CPU state of the HLE BIOS.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Hle {
    /// IntrWait is waiting: the re-run SWI must not discard the flags.
    waiting: bool,
}

/// The longest a guest callback may run.
const CALLBACK_STEPS: u32 = 1_000_000;

impl Hle {
    /// Runs the SWI the CPU just entered (it is at the SWI vector in
    /// Supervisor mode) and returns from it.
    pub(crate) fn swi<B: Bus>(&mut self, cpu: &mut Arm, bus: &mut B) -> Outcome {
        let spsr = cpu.spsr().map_or(0, |p| p.0);
        let lr = cpu.reg(14);
        let thumb = spsr & (1 << 5) != 0;
        let number = if thumb {
            u32::from(bus.read16(lr.wrapping_sub(2) & !1)) & 0xFF
        } else {
            (bus.read32(lr.wrapping_sub(4) & !3) >> 16) & 0xFF
        };
        let mut outcome = Outcome::default();
        let mut return_to = lr;
        let arm9 = cpu.model() == Model::Arm9;
        let r = |cpu: &Arm, i: usize| cpu.reg(i);
        match number {
            0x03 => outcome.cycles = u64::from(r(cpu, 0)) * 4,
            0x04 | 0x05 => {
                let (discard, mask) =
                    if number == 5 { (true, 1) } else { (r(cpu, 0) != 0, r(cpu, 1)) };
                if !self.intr_wait(cpu, bus, discard, mask) {
                    // Not yet: halt and run the SWI again after the IRQ.
                    return_to = lr.wrapping_sub(if thumb { 2 } else { 4 });
                    outcome.halt = true;
                }
            }
            0x06 => outcome.halt = true,
            0x07 if !arm9 => outcome.halt = true,
            0x08 if !arm9 => {
                let bias = bus.read16(0x0400_0504);
                let level = if r(cpu, 0) != 0 { 0x200 } else { 0 };
                bus.write16(0x0400_0504, (bias & !0x3FF) | level);
            }
            0x09 => divide(cpu),
            0x0B => cpu_set(bus, r(cpu, 0), r(cpu, 1), r(cpu, 2)),
            0x0C => cpu_fast_set(bus, r(cpu, 0), r(cpu, 1), r(cpu, 2)),
            0x0D => cpu.set_reg(0, crate::math::isqrt(r(cpu, 0).into()) as u32),
            0x0E => {
                let crc = crc16(bus, r(cpu, 0) as u16, r(cpu, 1), r(cpu, 2));
                cpu.set_reg(0, crc.into());
            }
            0x0F => cpu.set_reg(0, 0),
            0x10 => bit_unpack(bus, r(cpu, 0), r(cpu, 1), r(cpu, 2)),
            0x11 | 0x12 | 0x14 | 0x15 => {
                let callbacks = if number & 1 == 0 { r(cpu, 3) } else { 0 };
                let mut source = Source::new(r(cpu, 0), callbacks);
                let size = if number < 0x14 {
                    lz77(cpu, bus, &mut source, r(cpu, 1), r(cpu, 2), number == 0x12)
                } else {
                    run_length(cpu, bus, &mut source, r(cpu, 1), r(cpu, 2), number == 0x15)
                };
                cpu.set_reg(0, size);
            }
            0x13 => {
                let mut source = Source::new(r(cpu, 0), r(cpu, 3));
                let size = huffman(cpu, bus, &mut source, r(cpu, 1), r(cpu, 2));
                cpu.set_reg(0, size);
            }
            0x16 if arm9 => diff_unfilter(bus, r(cpu, 0), r(cpu, 1), false),
            0x18 if arm9 => diff_unfilter(bus, r(cpu, 0), r(cpu, 1), true),
            0x1A if !arm9 => cpu.set_reg(0, sound_tables::sine(r(cpu, 0))),
            0x1B if !arm9 => cpu.set_reg(0, sound_tables::pitch(r(cpu, 0))),
            0x1C if !arm9 => cpu.set_reg(0, sound_tables::volume(r(cpu, 0))),
            0x1D if !arm9 => {
                cpu.set_reg(0, 0);
                cpu.set_reg(1, 0);
                cpu.set_reg(3, 0);
            }
            0x1F if arm9 => bus.write8(0x0400_0300, r(cpu, 0) as u8),
            0x1F => bus.write8(0x0400_0301, r(cpu, 2) as u8),
            // SoftReset and unknown functions return at once.
            _ => {}
        }
        cpu.set_cpsr(spsr);
        cpu.set_reg(15, return_to);
        outcome
    }

    /// One pass of IntrWait. Returns true when an awaited interrupt has
    /// happened (its flag is then cleared).
    fn intr_wait<B: Bus>(&mut self, cpu: &Arm, bus: &mut B, discard: bool, mask: u32) -> bool {
        bus.write32(0x0400_0208, 1); // IME = 1
        let flags_at = match cpu.model() {
            Model::Arm9 => cpu.cp15().dtcm_base() + 0x3FF8,
            Model::Arm7 => 0x0380_FFF8,
        };
        let flags = bus.read32(flags_at);
        if discard && !self.waiting {
            bus.write32(flags_at, flags & !mask);
        } else if flags & mask != 0 {
            bus.write32(flags_at, flags & !mask);
            self.waiting = false;
            return true;
        }
        self.waiting = true;
        false
    }
}

/// SWI 0x09: signed division with the BIOS's results for x / 0.
fn divide(cpu: &mut Arm) {
    let (n, d) = (cpu.reg(0) as i32, cpu.reg(1) as i32);
    let (quotient, remainder) = if d == 0 {
        (if n < 0 { 1 } else { -1 }, n)
    } else {
        (n.wrapping_div(d), n.wrapping_rem(d))
    };
    cpu.set_reg(0, quotient as u32);
    cpu.set_reg(1, remainder as u32);
    cpu.set_reg(3, quotient.unsigned_abs());
}

/// SWI 0x0B: r2 bits 0–20 count, 24 fill, 26 32-bit units.
fn cpu_set<B: Bus>(bus: &mut B, mut source: u32, mut dest: u32, control: u32) {
    let count = control & 0x1F_FFFF;
    let fill = control & (1 << 24) != 0;
    if control & (1 << 26) != 0 {
        (source, dest) = (source & !3, dest & !3);
        let value = bus.read32(source);
        for _ in 0..count {
            let word = if fill { value } else { bus.read32(source) };
            bus.write32(dest, word);
            dest = dest.wrapping_add(4);
            if !fill {
                source = source.wrapping_add(4);
            }
        }
    } else {
        (source, dest) = (source & !1, dest & !1);
        let value = bus.read16(source);
        for _ in 0..count {
            let half = if fill { value } else { bus.read16(source) };
            bus.write16(dest, half);
            dest = dest.wrapping_add(2);
            if !fill {
                source = source.wrapping_add(2);
            }
        }
    }
}

/// SWI 0x0C: words in blocks of eight.
fn cpu_fast_set<B: Bus>(bus: &mut B, source: u32, dest: u32, control: u32) {
    let count = ((control & 0x1F_FFFF) + 7) & !7;
    cpu_set(bus, source, dest, count | (control & (1 << 24)) | 1 << 26);
}

/// SWI 0x0E.
fn crc16<B: Bus>(bus: &mut B, initial: u16, address: u32, length: u32) -> u16 {
    let bytes: Vec<u8> = (0..length & !1).map(|i| bus.read8(address.wrapping_add(i))).collect();
    nds_cart::crc16_with(initial, &bytes)
}

/// SWI 0x10: r2 points to {u16 length, u8 source width, u8 dest width,
/// u32 offset (bit 31: add it to zero units too)}.
fn bit_unpack<B: Bus>(bus: &mut B, source: u32, dest: u32, info: u32) {
    let length = bus.read16(info);
    let src_width = u32::from(bus.read8(info.wrapping_add(2)));
    let dst_width = u32::from(bus.read8(info.wrapping_add(3)));
    let offset_word = bus.read32(info.wrapping_add(4) & !3);
    let (offset, zero_too) = (offset_word & 0x7FFF_FFFF, offset_word >> 31 != 0);
    if !matches!(src_width, 1 | 2 | 4 | 8) || !matches!(dst_width, 1 | 2 | 4 | 8 | 16 | 32) {
        return;
    }
    let mut dest = dest & !3;
    let (mut out, mut bits) = (0u32, 0);
    let dst_mask = if dst_width == 32 { u32::MAX } else { (1 << dst_width) - 1 };
    for i in 0..u32::from(length) {
        let byte = u32::from(bus.read8(source.wrapping_add(i)));
        for shift in (0..8).step_by(src_width as usize) {
            let mut unit = (byte >> shift) & ((1 << src_width) - 1);
            if unit != 0 || zero_too {
                unit = unit.wrapping_add(offset);
            }
            out |= (unit & dst_mask) << bits;
            bits += dst_width;
            if bits >= 32 {
                bus.write32(dest, out);
                dest = dest.wrapping_add(4);
                (out, bits) = (0, 0);
            }
        }
    }
}

/// SWI 0x16 / 0x18: the header's bits 31–8 are the size.
fn diff_unfilter<B: Bus>(bus: &mut B, source: u32, dest: u32, wide: bool) {
    let source = source & !3;
    let size = bus.read32(source) >> 8;
    let data = source.wrapping_add(4);
    if wide {
        let mut value = 0u16;
        for i in (0..size).step_by(2) {
            value = value.wrapping_add(bus.read16(data.wrapping_add(i) & !1));
            bus.write16(dest.wrapping_add(i) & !1, value);
        }
    } else {
        let mut value = 0u8;
        for i in 0..size {
            value = value.wrapping_add(bus.read8(data.wrapping_add(i)));
            bus.write8(dest.wrapping_add(i), value);
        }
    }
}

// ── Decompression ───────────────────────────────────────────────────────

/// Calls guest function `function` (Thumb when bit 0 is set) with r0–r2
/// and returns its r0. The CPU's state is restored afterwards.
fn call_guest<B: Bus>(cpu: &mut Arm, bus: &mut B, function: u32, args: [u32; 3]) -> u32 {
    let saved = cpu.clone();
    let trap = cpu.vector_base() + CALLBACK_RETURN;
    for (i, &arg) in args.iter().enumerate() {
        cpu.set_reg(i, arg);
    }
    cpu.set_reg(14, trap);
    let thumb = if function & 1 != 0 { 1 << 5 } else { 0 };
    cpu.set_cpsr((cpu.cpsr().0 & !(1 << 5)) | thumb);
    cpu.set_reg(15, function);
    cpu.set_irq_line(false);
    for _ in 0..CALLBACK_STEPS {
        if cpu.pc() == trap {
            break;
        }
        cpu.step(bus);
    }
    let result = cpu.reg(0);
    *cpu = saved;
    result
}

/// Where compressed data comes from: memory, or the callbacks of the
/// structure at r3 (open, close, get8, get16, get32 at +0, +4, +8, +12, +16).
struct Source {
    address: u32,
    callbacks: u32,
}

impl Source {
    fn new(address: u32, callbacks: u32) -> Self {
        Self { address, callbacks }
    }

    /// Reads the header word (calls `open` with the destination and param).
    fn open<B: Bus>(&mut self, cpu: &mut Arm, bus: &mut B, dest: u32, param: u32) -> u32 {
        let value = if self.callbacks == 0 {
            bus.read32(self.address & !3)
        } else {
            let open = bus.read32(self.callbacks);
            call_guest(cpu, bus, open, [self.address, dest, param])
        };
        self.address = self.address.wrapping_add(4);
        value
    }

    fn read8<B: Bus>(&mut self, cpu: &mut Arm, bus: &mut B) -> u8 {
        let value = if self.callbacks == 0 {
            bus.read8(self.address)
        } else {
            let get8 = bus.read32(self.callbacks.wrapping_add(8));
            call_guest(cpu, bus, get8, [self.address, 0, 0]) as u8
        };
        self.address = self.address.wrapping_add(1);
        value
    }

    fn read32<B: Bus>(&mut self, cpu: &mut Arm, bus: &mut B) -> u32 {
        let value = if self.callbacks == 0 {
            bus.read32(self.address & !3)
        } else {
            let get32 = bus.read32(self.callbacks.wrapping_add(16));
            call_guest(cpu, bus, get32, [self.address, 0, 0])
        };
        self.address = self.address.wrapping_add(4);
        value
    }

    fn close<B: Bus>(&mut self, cpu: &mut Arm, bus: &mut B) {
        if self.callbacks != 0 {
            let close = bus.read32(self.callbacks.wrapping_add(4));
            if close != 0 {
                call_guest(cpu, bus, close, [self.address, 0, 0]);
            }
        }
    }
}

/// Output in bytes or, for VRAM, halfwords (pairs of bytes are buffered).
struct Sink {
    address: u32,
    wide: bool,
    pending: Option<u8>,
}

impl Sink {
    fn write<B: Bus>(&mut self, bus: &mut B, value: u8) {
        if !self.wide {
            bus.write8(self.address, value);
        } else if self.address & 1 == 0 {
            self.pending = Some(value);
        } else {
            let low = self.pending.take().unwrap_or(0);
            bus.write16(self.address & !1, u16::from(low) | u16::from(value) << 8);
        }
        self.address = self.address.wrapping_add(1);
    }

    /// A byte already written (LZ77 back-references).
    fn read_back<B: Bus>(&self, bus: &mut B, address: u32) -> u8 {
        match self.pending {
            Some(value) if address == self.address.wrapping_sub(1) => value,
            _ => bus.read8(address),
        }
    }

    fn flush<B: Bus>(&mut self, bus: &mut B) {
        if let Some(low) = self.pending.take() {
            bus.write16(self.address.wrapping_sub(1) & !1, low.into());
        }
    }
}

/// LZ77 (SWI 0x11/0x12). Returns the decompressed size.
fn lz77<B: Bus>(
    cpu: &mut Arm,
    bus: &mut B,
    src: &mut Source,
    dest: u32,
    param: u32,
    wide: bool,
) -> u32 {
    let header = src.open(cpu, bus, dest, param);
    if (header as i32) < 0 {
        return header;
    }
    let size = header >> 8;
    let mut out = Sink { address: dest, wide, pending: None };
    let mut written = 0;
    while written < size {
        let flags = src.read8(cpu, bus);
        for bit in (0..8).rev() {
            if written >= size {
                break;
            }
            if flags & (1 << bit) == 0 {
                let byte = src.read8(cpu, bus);
                out.write(bus, byte);
                written += 1;
                continue;
            }
            let (b1, b2) = (u32::from(src.read8(cpu, bus)), u32::from(src.read8(cpu, bus)));
            let length = (b1 >> 4) + 3;
            let distance = ((b1 & 0xF) << 8 | b2) + 1;
            for _ in 0..length {
                if written >= size {
                    break;
                }
                let byte = out.read_back(bus, out.address.wrapping_sub(distance));
                out.write(bus, byte);
                written += 1;
            }
        }
    }
    out.flush(bus);
    src.close(cpu, bus);
    size
}

/// Run-length (SWI 0x14/0x15). Returns the decompressed size.
fn run_length<B: Bus>(
    cpu: &mut Arm,
    bus: &mut B,
    src: &mut Source,
    dest: u32,
    param: u32,
    wide: bool,
) -> u32 {
    let header = src.open(cpu, bus, dest, param);
    if (header as i32) < 0 {
        return header;
    }
    let size = header >> 8;
    let mut out = Sink { address: dest, wide, pending: None };
    let mut written = 0;
    while written < size {
        let flag = src.read8(cpu, bus);
        let (length, repeat) = if flag & 0x80 != 0 {
            (u32::from(flag & 0x7F) + 3, Some(src.read8(cpu, bus)))
        } else {
            (u32::from(flag & 0x7F) + 1, None)
        };
        for _ in 0..length.min(size - written) {
            let byte = match repeat {
                Some(value) => value,
                None => src.read8(cpu, bus),
            };
            out.write(bus, byte);
            written += 1;
        }
    }
    out.flush(bus);
    src.close(cpu, bus);
    size
}

/// Huffman (SWI 0x13): output in 32-bit words. Returns the size.
fn huffman<B: Bus>(cpu: &mut Arm, bus: &mut B, src: &mut Source, dest: u32, param: u32) -> u32 {
    let header = src.open(cpu, bus, dest, param);
    if (header as i32) < 0 {
        return header;
    }
    let (data_bits, size) = (header & 0xF, header >> 8);
    if !matches!(data_bits, 1 | 2 | 4 | 8) {
        // The BIOS only produces 4- and 8-bit units; anything that does not
        // divide a word would never finish one.
        return size;
    }
    let tree_size = (usize::from(src.read8(cpu, bus)) + 1) * 2;
    let mut tree = vec![0u8; tree_size];
    tree[0] = (tree_size / 2 - 1) as u8;
    for node in tree.iter_mut().skip(1) {
        *node = src.read8(cpu, bus);
    }
    let (mut out, mut out_bits, mut written) = (0u32, 0, 0);
    let mut address = dest & !3;
    let mut node = 1usize;
    while written < size {
        let word = src.read32(cpu, bus);
        for bit in (0..32).rev() {
            if written >= size {
                break;
            }
            let right = (word >> bit) & 1 != 0;
            let current = tree.get(node).copied().unwrap_or(0);
            let next = (node & !1) + usize::from(current & 0x3F) * 2 + 2 + usize::from(right);
            let is_data = current & if right { 0x40 } else { 0x80 } != 0;
            if !is_data {
                node = next;
                continue;
            }
            let value = u32::from(tree.get(next).copied().unwrap_or(0)) & ((1 << data_bits) - 1);
            out |= value << out_bits;
            out_bits += data_bits;
            node = 1;
            if out_bits >= 32 {
                bus.write32(address, out);
                address = address.wrapping_add(4);
                written += 4;
                (out, out_bits) = (0, 0);
            }
        }
    }
    src.close(cpu, bus);
    size
}

nds_state::fields!(Hle { waiting });
