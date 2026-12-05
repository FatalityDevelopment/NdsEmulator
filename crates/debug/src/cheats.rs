//! The cheat engine: Action Replay DS codes, run once a frame on the
//! ARM9's bus as the Action Replay's handler runs them at VBlank, and raw
//! codes (CodeBreaker's plain writes and tests), run as their Action
//! Replay equivalent.
//!
//! Action Replay DS, per line `XXXXXXXX YYYYYYYY` (the handler's state is
//! an offset, a data register, an execution stack and one loop):
//!
//! - `0`/`1`/`2`: write 32/16/8 bits of Y at X + offset.
//! - `3`-`6`: 32-bit tests, `7`-`A`: 16-bit tests with a mask (Y's top
//!   half clears bits of memory before comparing Y's low half). Each opens
//!   a block that runs while it held, closed by `D0` (or `D1`/`D2`). An
//!   odd X adds the offset; X = 0 tests at the offset.
//! - `B`: offset = the word at X + offset. `D3`: offset = Y; `DC`: offset
//!   += Y.
//! - `C0`: repeat up to `D1`/`D2` Y more times. `C5`: a frame-counter
//!   test. `C6`: store the offset at Y.
//! - `D1`: end of loop; `D2`: end of loop, then clear everything.
//! - `D4`: data op= Y (add, or, and, xor, lsl, lsr, ror, asr, mul by X's
//!   low byte); `D5`: data = Y; `D6`/`D7`/`D8`: store the data's
//!   32/16/8 bits at Y + offset and advance the offset; `D9`/`DA`/`DB`:
//!   load them.
//! - `E`: write the Y bytes that follow (padded to 8) at X + offset.
//! - `F`: copy Y bytes from the offset to X.
//!
//! Each cheat runs on its own, from a clean state. A test inside a block
//! that is not running still opens a (not running) block, so nested
//! tests close as written.

use std::collections::BTreeMap;

/// What cheats read and write: the ARM9's bus.
pub trait CheatBus {
    /// Reads `bytes` (1, 2 or 4) at `address`.
    fn read(&mut self, bytes: u32, address: u32) -> u32;
    /// Writes the low `bytes` (1, 2 or 4) of `value` at `address`.
    fn write(&mut self, bytes: u32, address: u32, value: u32);
}

impl CheatBus for nds_system::Nds {
    fn read(&mut self, bytes: u32, address: u32) -> u32 {
        match bytes {
            1 => self.hw.read9::<1>(address),
            2 => self.hw.read9::<2>(address & !1),
            _ => self.hw.read9::<4>(address & !3),
        }
    }

    fn write(&mut self, bytes: u32, address: u32, value: u32) {
        match bytes {
            1 => self.hw.write9::<1>(address, value & 0xFF),
            2 => self.hw.write9::<2>(address & !1, value & 0xFFFF),
            _ => self.hw.write9::<4>(address & !3, value),
        }
    }
}

/// The formats the engine runs (`Describe.cheat_formats`).
pub const FORMATS: [&str; 2] = ["nds-ar", "nds-raw"];

/// A code ready to run: Action Replay lines.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Code {
    lines: Vec<(u32, u32)>,
}

/// Lines that could not be read, by line number (from 1).
pub type Errors = BTreeMap<u32, String>;

/// Reads a code in `format` (one of [`FORMATS`]). Lines that are not
/// `XXXXXXXX YYYYYYYY` (titles, notes) are skipped.
pub fn parse(format: &str, text: &str) -> Result<Code, Errors> {
    let mut lines = Vec::new();
    let mut errors = Errors::new();
    for (i, line) in text.lines().enumerate() {
        let number = i as u32 + 1;
        let Some((a, b)) = code_line(line) else { continue };
        lines.push((number, a, b));
    }
    let lines = match format {
        "nds-ar" => {
            for &(number, a, _) in &lines {
                match a >> 24 {
                    0xC1 | 0xC2 => {
                        errors.insert(
                            number,
                            "C1/C2 call code on the cartridge, which the engine cannot".into(),
                        );
                    }
                    0xC4 => {
                        errors.insert(
                            number,
                            "C4 points the offset into the code list, which is not in memory here"
                                .into(),
                        );
                    }
                    0xC3 | 0xC7..=0xCF => {
                        errors
                            .insert(number, format!("no Action Replay code type {:02X}", a >> 24));
                    }
                    _ => {}
                }
            }
            lines.into_iter().map(|(_, a, b)| (a, b)).collect()
        }
        "nds-raw" => raw_to_ar(&lines, &mut errors),
        other => {
            errors.insert(0, format!("no cheat format {other:?} ({})", FORMATS.join(", ")));
            Vec::new()
        }
    };
    if errors.is_empty() { Ok(Code { lines }) } else { Err(errors) }
}

/// `XXXXXXXX YYYYYYYY` (or `XXXXXXXX:YYYYYYYY`).
fn code_line(line: &str) -> Option<(u32, u32)> {
    let mut parts = line.split(|c: char| c.is_whitespace() || c == ':').filter(|p| !p.is_empty());
    let (a, b) = (parts.next()?, parts.next()?);
    if parts.next().is_some() || a.len() != 8 || b.len() != 8 {
        return None;
    }
    Some((u32::from_str_radix(a, 16).ok()?, u32::from_str_radix(b, 16).ok()?))
}

/// Raw codes (`0`/`1`/`2`: 8/16/32-bit writes; `D`: a 16- or 8-bit test
/// of memory guarding the next ZZ lines) as Action Replay lines.
fn raw_to_ar(lines: &[(u32, u32, u32)], errors: &mut Errors) -> Vec<(u32, u32)> {
    let mut out = Vec::new();
    // Lines each open test still guards.
    let mut open: Vec<u32> = Vec::new();
    for &(number, a, b) in lines {
        let address = a & 0x0FFF_FFFF;
        match a >> 28 {
            0 => out.push((0x2000_0000 | address, b & 0xFF)),
            1 => out.push((0x1000_0000 | address, b & 0xFFFF)),
            2 => out.push((address, b)),
            0xD => {
                let test = b >> 20 & 0xF;
                if test > 3 {
                    errors.insert(number, format!("no raw test type {test}"));
                    continue;
                }
                // memory == / != / < / > value, as Action Replay 9 / A / 7 / 8.
                let ty = [0x9, 0xA, 0x7, 0x8][test as usize];
                let (address, mask, value) = if b >> 16 & 0xF != 0 {
                    let byte = b & 0xFF;
                    if address & 1 == 0 {
                        (address, 0xFF00, byte)
                    } else {
                        (address & !1, 0x00FF, byte << 8)
                    }
                } else {
                    (address & !1, 0, b & 0xFFFF)
                };
                out.push((ty << 28 | address, mask << 16 | value));
                let guards = (b >> 24).max(1);
                // The test is a line of the blocks it is in.
                spend(&mut open, &mut out);
                open.push(guards);
                continue;
            }
            other => {
                errors.insert(
                    number,
                    format!("raw codes write (0, 1, 2) and test (D), not {other:X}"),
                );
                continue;
            }
        }
        spend(&mut open, &mut out);
    }
    for _ in open {
        out.push((0xD000_0000, 0));
    }
    out
}

/// Counts a line against every open test, closing those it finishes.
fn spend(open: &mut Vec<u32>, out: &mut Vec<(u32, u32)>) {
    for left in open.iter_mut() {
        *left = left.saturating_sub(1);
    }
    while open.last() == Some(&0) {
        open.pop();
        out.push((0xD000_0000, 0));
    }
}

/// How many lines a run may take before the engine stops it (a loop that
/// never ends).
const MAX_STEPS: usize = 1 << 20;

impl Code {
    /// Runs the code once. `frame` counts the runs from 1 (for `C5`).
    pub fn run(&self, bus: &mut impl CheatBus, frame: u32) {
        let mut offset: u32 = 0;
        let mut data: u32 = 0;
        // Bit 0: the innermost block is not running.
        let mut stack: u32 = 0;
        let (mut loop_stack, mut loop_count, mut loop_start) = (0u32, 0u32, None::<usize>);
        let mut i = 0;
        let mut steps = 0;
        while i < self.lines.len() && steps < MAX_STEPS {
            steps += 1;
            let (a, b) = self.lines[i];
            i += 1;
            let skip = stack & 1 != 0;
            let x = a & 0x0FFF_FFFF;
            match a >> 28 {
                0xE => {
                    let words = b.div_ceil(8) as usize;
                    if !skip {
                        let mut at = x.wrapping_add(offset);
                        for (k, &(lo, hi)) in self.lines[i..].iter().take(words).enumerate() {
                            for (j, byte) in
                                lo.to_le_bytes().into_iter().chain(hi.to_le_bytes()).enumerate()
                            {
                                if ((k * 8 + j) as u32) < b {
                                    bus.write(1, at, byte.into());
                                    at = at.wrapping_add(1);
                                }
                            }
                        }
                    }
                    i += words;
                }
                0xD => match a >> 24 & 0xF {
                    0 => stack >>= 1,
                    sub @ (1 | 2) => {
                        stack = loop_stack;
                        match loop_start {
                            Some(start) if loop_count > 0 => {
                                loop_count -= 1;
                                i = start;
                            }
                            _ => {
                                loop_start = None;
                                if sub == 2 {
                                    (offset, data, stack) = (0, 0, 0);
                                }
                            }
                        }
                    }
                    _ if skip => {}
                    3 => offset = b,
                    4 => {
                        data = match a & 0xFF {
                            0 => data.wrapping_add(b),
                            1 => data | b,
                            2 => data & b,
                            3 => data ^ b,
                            4 => data.wrapping_shl(b),
                            5 => data.wrapping_shr(b),
                            6 => data.rotate_right(b),
                            7 => (data as i32).wrapping_shr(b) as u32,
                            8 => data.wrapping_mul(b),
                            _ => data,
                        }
                    }
                    5 => data = b,
                    sub @ 6..=8 => {
                        let bytes = [4, 2, 1][sub as usize - 6];
                        bus.write(bytes, b.wrapping_add(offset), data);
                        offset = offset.wrapping_add(bytes);
                    }
                    sub @ 9..=0xB => {
                        data = bus.read([4, 2, 1][sub as usize - 9], b.wrapping_add(offset));
                    }
                    _ => offset = offset.wrapping_add(b),
                },
                0xC => match a >> 24 & 0xF {
                    _ if skip && a >> 24 != 0xC5 => {}
                    0 => {
                        (loop_stack, loop_count, loop_start) = (stack, b, Some(i));
                    }
                    5 => {
                        let holds = !skip && frame & (b & 0xFFFF) == b >> 16;
                        stack = stack << 1 | u32::from(!holds);
                    }
                    6 => bus.write(4, b, offset),
                    _ => {}
                },
                ty @ 3..=0xA => {
                    let mut address = a & !0xF000_0001;
                    if a & 1 != 0 {
                        address = address.wrapping_add(offset);
                    }
                    if address == 0 {
                        address = offset;
                    }
                    let holds = !skip
                        && if ty <= 6 {
                            let memory = bus.read(4, address);
                            match ty {
                                3 => b > memory,
                                4 => b < memory,
                                5 => b == memory,
                                _ => b != memory,
                            }
                        } else {
                            let memory = bus.read(2, address) & !(b >> 16) & 0xFFFF;
                            let value = b & 0xFFFF;
                            match ty {
                                7 => value > memory,
                                8 => value < memory,
                                9 => value == memory,
                                _ => value != memory,
                            }
                        };
                    stack = stack << 1 | u32::from(!holds);
                }
                _ if skip => {}
                0 => bus.write(4, x.wrapping_add(offset), b),
                1 => bus.write(2, x.wrapping_add(offset), b),
                2 => bus.write(1, x.wrapping_add(offset), b),
                0xB => offset = bus.read(4, x.wrapping_add(offset)),
                _ => {
                    // F: copy.
                    for k in 0..b {
                        let byte = bus.read(1, offset.wrapping_add(k));
                        bus.write(1, x.wrapping_add(k), byte);
                    }
                }
            }
        }
    }
}

/// A cheat as clients see it.
#[derive(Clone, Debug)]
pub struct Cheat {
    /// Its id (its name unless the client gave one).
    pub id: String,
    /// Its name.
    pub name: String,
    /// Its format (one of [`FORMATS`]).
    pub format: String,
    /// The code as the client sent it.
    pub text: String,
    /// Whether it runs.
    pub enabled: bool,
    code: Code,
}

/// The cheats on a console, run each frame.
#[derive(Clone, Debug, Default)]
pub struct Cheats {
    list: Vec<Cheat>,
    frame: u32,
}

impl Cheats {
    /// The cheats, in the order added.
    #[must_use]
    pub fn list(&self) -> &[Cheat] {
        &self.list
    }

    /// Adds a cheat, or replaces the one with its id (its name when `id`
    /// is empty).
    pub fn add(
        &mut self,
        id: &str,
        name: &str,
        format: &str,
        text: &str,
        enabled: bool,
    ) -> Result<&Cheat, Errors> {
        let code = parse(format, text)?;
        let id = if id.is_empty() { name } else { id };
        let cheat = Cheat {
            id: id.to_string(),
            name: name.to_string(),
            format: format.to_string(),
            text: text.to_string(),
            enabled,
            code,
        };
        let at = match self.list.iter().position(|c| c.id == cheat.id) {
            Some(at) => {
                self.list[at] = cheat;
                at
            }
            None => {
                self.list.push(cheat);
                self.list.len() - 1
            }
        };
        Ok(&self.list[at])
    }

    /// Removes a cheat; false when there is none with `id`.
    pub fn remove(&mut self, id: &str) -> bool {
        let before = self.list.len();
        self.list.retain(|c| c.id != id);
        self.list.len() != before
    }

    /// Turns a cheat on or off; false when there is none with `id`.
    pub fn set_enabled(&mut self, id: &str, enabled: bool) -> bool {
        match self.list.iter_mut().find(|c| c.id == id) {
            Some(cheat) => {
                cheat.enabled = enabled;
                true
            }
            None => false,
        }
    }

    /// Runs the enabled cheats (once a frame).
    pub fn run(&mut self, bus: &mut impl CheatBus) {
        if !self.list.iter().any(|c| c.enabled) {
            return;
        }
        self.frame = self.frame.wrapping_add(1);
        for cheat in self.list.iter().filter(|c| c.enabled) {
            cheat.code.run(bus, self.frame);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 64 KiB of memory at 0x0200_0000.
    struct Ram(Vec<u8>);

    impl Ram {
        fn new() -> Self {
            Self(vec![0; 0x1_0000])
        }
        fn at(address: u32) -> usize {
            (address - 0x0200_0000) as usize
        }
        fn word(&self, address: u32) -> u32 {
            let i = Self::at(address);
            u32::from_le_bytes(self.0[i..i + 4].try_into().unwrap())
        }
    }

    impl CheatBus for Ram {
        fn read(&mut self, bytes: u32, address: u32) -> u32 {
            let i = Self::at(address);
            (0..bytes as usize).map(|k| u32::from(self.0[i + k]) << (8 * k)).sum()
        }
        fn write(&mut self, bytes: u32, address: u32, value: u32) {
            let i = Self::at(address);
            for k in 0..bytes as usize {
                self.0[i + k] = (value >> (8 * k)) as u8;
            }
        }
    }

    fn run(format: &str, text: &str) -> Ram {
        let mut ram = Ram::new();
        parse(format, text).unwrap().run(&mut ram, 1);
        ram
    }

    #[test]
    fn writes_each_size() {
        let ram =
            run("nds-ar", "02000000 12345678\n12000004 0000ABCD\n22000006 000000EF\nTitle line");
        assert_eq!(ram.word(0x0200_0000), 0x1234_5678);
        assert_eq!(ram.word(0x0200_0004), 0x00EF_ABCD);
    }

    #[test]
    fn tests_open_blocks_closed_by_d0() {
        let text = "\
92000100 00000000
02000010 00000001
D0000000 00000000
92000100 00000005
02000014 00000001
D0000000 00000000
02000018 00000001";
        let ram = run("nds-ar", text);
        assert_eq!(ram.word(0x0200_0010), 1, "memory is 0: the first block runs");
        assert_eq!(ram.word(0x0200_0014), 0, "memory is not 5: the second does not");
        assert_eq!(ram.word(0x0200_0018), 1, "after D0 code runs again");
    }

    #[test]
    fn nested_blocks_inside_a_skipped_block_stay_skipped() {
        let text = "\
92000100 00000005
92000100 00000000
02000010 00000001
D0000000 00000000
02000014 00000001
D0000000 00000000
02000018 00000001";
        let ram = run("nds-ar", text);
        assert_eq!(ram.word(0x0200_0010), 0);
        assert_eq!(ram.word(0x0200_0014), 0, "still inside the outer, false block");
        assert_eq!(ram.word(0x0200_0018), 1);
    }

    #[test]
    fn masked_and_32_bit_tests() {
        let mut ram = Ram::new();
        ram.write(4, 0x0200_0100, 0x0000_12FF);
        // (memory & ~0xFF00) == 0x00FF
        parse("nds-ar", "92000100 FF0000FF\n02000010 00000001\nD2000000 00000000")
            .unwrap()
            .run(&mut ram, 1);
        // 3: run when Y > memory
        parse("nds-ar", "32000100 00001300\n02000014 00000001\nD2000000 00000000")
            .unwrap()
            .run(&mut ram, 1);
        parse("nds-ar", "42000100 00001300\n02000018 00000001\nD2000000 00000000")
            .unwrap()
            .run(&mut ram, 1);
        assert_eq!(ram.word(0x0200_0010), 1);
        assert_eq!(ram.word(0x0200_0014), 1);
        assert_eq!(ram.word(0x0200_0018), 0);
    }

    #[test]
    fn pointers_offsets_and_the_data_register() {
        let mut ram = Ram::new();
        ram.write(4, 0x0200_0100, 0x0200_0200);
        ram.write(4, 0x0200_0300, 41);
        let text = "\
B2000100 00000000
00000010 00000063
D2000000 00000000
D9000000 02000300
D4000000 00000001
D6000000 02000300
D2000000 00000000
D3000000 02000400
10000002 0000BEEF
D2000000 00000000";
        parse("nds-ar", text).unwrap().run(&mut ram, 1);
        assert_eq!(ram.word(0x0200_0210), 0x63, "written through the pointer");
        assert_eq!(ram.word(0x0200_0300), 42, "incremented");
        assert_eq!(ram.word(0x0200_0400), 0xBEEF_0000, "written at the offset");
    }

    #[test]
    fn loops_patches_and_copies() {
        let text = "\
D3000000 02000000
C0000000 00000003
D5000000 00000007
D8000000 00000000
D2000000 00000000
E2000100 00000006
44332211 00006655
D3000000 02000100
F2000200 00000006";
        let ram = run("nds-ar", text);
        assert_eq!(ram.word(0x0200_0000), 0x0707_0707, "four bytes stored by the loop");
        assert_eq!(ram.word(0x0200_0100), 0x4433_2211);
        assert_eq!(ram.word(0x0200_0104), 0x0000_6655, "the patch's 6 bytes, no more");
        assert_eq!(ram.word(0x0200_0200), 0x4433_2211, "copied");
    }

    #[test]
    fn raw_codes_run_as_action_replay() {
        let mut ram = Ram::new();
        ram.write(2, 0x0200_0100, 5);
        let text = "\
D2000100 02000005
22000010 00000001
12000014 0000FFFF
02000018 000000AB
D2000101 01010001
2200001C 00000001";
        parse("nds-raw", text).unwrap().run(&mut ram, 1);
        assert_eq!(ram.word(0x0200_0010), 1);
        assert_eq!(ram.word(0x0200_0014), 0xFFFF);
        assert_eq!(ram.word(0x0200_0018), 0xAB, "after the test's two lines");
        assert_eq!(ram.word(0x0200_001C), 0, "the byte at 0x02000101 is 0, not 1");
    }

    #[test]
    fn bad_lines_are_reported_by_number() {
        let errors = parse("nds-raw", "Title\n42000000 00000001").unwrap_err();
        assert!(errors[&2].contains("not 4"));
        assert!(parse("nds-ar", "C1000000 00000000").is_err());
        assert!(parse("gameshark", "").is_err());
    }

    #[test]
    fn cheats_replace_by_id_and_run_when_enabled() {
        let mut cheats = Cheats::default();
        cheats.add("", "Health", "nds-ar", "02000000 00000063", true).unwrap();
        cheats.add("", "Health", "nds-ar", "02000000 00000064", true).unwrap();
        cheats.add("", "Money", "nds-ar", "02000004 00000001", false).unwrap();
        assert_eq!(cheats.list().len(), 2);
        let mut ram = Ram::new();
        cheats.run(&mut ram);
        assert_eq!(ram.word(0x0200_0000), 0x64);
        assert_eq!(ram.word(0x0200_0004), 0, "disabled");
        assert!(cheats.set_enabled("Money", true));
        cheats.run(&mut ram);
        assert_eq!(ram.word(0x0200_0004), 1);
        assert!(cheats.remove("Health"));
        assert!(!cheats.remove("Health"));
    }
}
