//! Debug text a program prints through the emulator debug ports that
//! no$gba defined and other emulators follow (homebrew built with libnds or
//! BlocksDS, development builds, test programs). Both CPUs have them:
//!
//! | Address | Access | Meaning |
//! |---|---|---|
//! | `0x04FF_FA00`–`0x04FF_FA0F` | R | Emulator ID, 16 bytes: `no$gba NdsEmu` and spaces (libraries look for the `no$gba` prefix) |
//! | `0x04FF_FA10` | W 32 | String out: the value points to a zero-terminated string |
//! | `0x04FF_FA14` | W 32 | String out with `%param%` fields filled in |
//! | `0x04FF_FA18` | W 32 | The same, then a line feed |
//! | `0x04FF_FA1C` | W any | Character out (the low byte) |
//! | `0x04FF_FA20`–`0x04FF_FA27` | R | This CPU's clock cycles so far (64 bits) |
//!
//! `%param%` fields: `r0`–`r15`, `sp`, `lr`, `pc` (8 hex digits),
//! `scanline`, `frame`, `totalclks`, `lastclks` (cycles since the last
//! `lastclks` or `zeroclks`) and `zeroclks` (prints nothing). Other names
//! stay as written. Registers are read once the writing instruction has
//! run, with `pc` its address.
//!
//! Text gathers per CPU until a line feed and then becomes a [`DebugLine`];
//! the frontends take them with [`Nds::take_debug_output`](crate::Nds::take_debug_output).
//! Reading a string has no side effects (I/O is never read), and nothing
//! here changes emulation. On hardware the ports are unmapped: reads give
//! 0 and writes do nothing, so only programs that print to an emulator
//! use them.
//!
//! Reference: GBATEK "DS Debug Registers (Emulator/Devkits)", "Debug
//! Messages".

use std::collections::VecDeque;

/// The emulator ID the ports read as.
const ID: &[u8; 16] = b"no$gba NdsEmu   ";

/// The longest string a string port reads.
const MAX_STRING: usize = 256;
/// A line is cut here if no line feed comes (runaway output).
const MAX_LINE: usize = 1024;
/// Lines kept for the frontends; the oldest go first.
const MAX_LINES: usize = 5000;

/// The ports' addresses.
pub(crate) mod port {
    /// The first byte of the emulator ID.
    pub(crate) const ID: u32 = 0x04FF_FA00;
    /// String out.
    pub(crate) const STRING: u32 = 0x04FF_FA10;
    /// String out with `%param%` fields.
    pub(crate) const STRING_PARAMS: u32 = 0x04FF_FA14;
    /// String out with `%param%` fields and a line feed.
    pub(crate) const STRING_LINE: u32 = 0x04FF_FA18;
    /// Character out.
    pub(crate) const CHAR: u32 = 0x04FF_FA1C;
    /// The clock cycle counter (two words).
    pub(crate) const CLOCKS: u32 = 0x04FF_FA20;
}

/// One line a program printed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DebugLine {
    /// [`ARM9`](crate::ARM9) or [`ARM7`](crate::ARM7).
    pub cpu: usize,
    /// The frame it was finished in.
    pub frame: u64,
    /// The text, without the line feed.
    pub text: String,
}

/// What a `%param%` field can show: the CPU and the console at the write.
pub(crate) struct Context {
    /// The registers, with R15 the writing instruction's address.
    pub(crate) regs: [u32; 16],
    pub(crate) scanline: u16,
    pub(crate) frame: u64,
    /// The CPU's clock cycles so far.
    pub(crate) clocks: u64,
}

/// The ports' state.
#[derive(Debug, Default)]
pub struct DebugOutput {
    /// Text of each CPU's line so far.
    pending: [String; 2],
    /// Strings with `%param%` fields, waiting for the registers.
    to_expand: [Vec<String>; 2],
    /// `lastclks`' mark per CPU.
    last_clocks: [u64; 2],
    lines: VecDeque<DebugLine>,
}

impl DebugOutput {
    /// The ID word at `offset` (word-aligned) from [`port::ID`].
    pub(crate) fn id_word(offset: u32) -> u32 {
        let at = (offset & 0xC) as usize;
        u32::from_le_bytes([ID[at], ID[at + 1], ID[at + 2], ID[at + 3]])
    }

    /// Whether strings wait for CPU `cpu`'s registers.
    #[inline]
    pub(crate) fn wants_registers(&self, cpu: usize) -> bool {
        !self.to_expand[cpu].is_empty()
    }

    /// Prints `text` as it is.
    pub(crate) fn print(&mut self, cpu: usize, frame: u64, text: &str) {
        for c in text.chars() {
            match c {
                '\n' => self.finish(cpu, frame),
                '\r' => {}
                _ => {
                    self.pending[cpu].push(c);
                    if self.pending[cpu].len() >= MAX_LINE {
                        self.finish(cpu, frame);
                    }
                }
            }
        }
    }

    /// Keeps `text` until [`DebugOutput::expand`] has the registers.
    pub(crate) fn print_later(&mut self, cpu: usize, text: String) {
        self.to_expand[cpu].push(text);
    }

    /// Prints the strings waiting for CPU `cpu`'s registers.
    pub(crate) fn expand(&mut self, cpu: usize, context: &Context) {
        for text in std::mem::take(&mut self.to_expand[cpu]) {
            let expanded = self.fill_in(cpu, &text, context);
            self.print(cpu, context.frame, &expanded);
        }
    }

    /// `text` with its `%param%` fields filled in.
    fn fill_in(&mut self, cpu: usize, text: &str, context: &Context) -> String {
        let mut out = String::with_capacity(text.len());
        let mut rest = text;
        while let Some(open) = rest.find('%') {
            out.push_str(&rest[..open]);
            let after = &rest[open + 1..];
            let Some(close) = after.find('%') else {
                rest = &rest[open..];
                break;
            };
            let name = after[..close].to_ascii_lowercase();
            match self.parameter(cpu, &name, context) {
                Some(value) => {
                    out.push_str(&value);
                    rest = &after[close + 1..];
                }
                None => {
                    // Not a field: keep the `%`; the closing one may open the next.
                    out.push('%');
                    out.push_str(&after[..close]);
                    rest = &after[close..];
                }
            }
        }
        out.push_str(rest);
        out
    }

    fn parameter(&mut self, cpu: usize, name: &str, context: &Context) -> Option<String> {
        let hex = |value: u32| format!("{value:08X}");
        Some(match name {
            "sp" => hex(context.regs[13]),
            "lr" => hex(context.regs[14]),
            "pc" => hex(context.regs[15]),
            "scanline" => context.scanline.to_string(),
            "frame" => context.frame.to_string(),
            "totalclks" => context.clocks.to_string(),
            "lastclks" => {
                let elapsed = context.clocks - self.last_clocks[cpu];
                self.last_clocks[cpu] = context.clocks;
                elapsed.to_string()
            }
            "zeroclks" => {
                self.last_clocks[cpu] = context.clocks;
                String::new()
            }
            _ => {
                let index: usize = name.strip_prefix('r')?.parse().ok()?;
                hex(*context.regs.get(index)?)
            }
        })
    }

    fn finish(&mut self, cpu: usize, frame: u64) {
        let text = std::mem::take(&mut self.pending[cpu]);
        if self.lines.len() == MAX_LINES {
            self.lines.pop_front();
        }
        self.lines.push_back(DebugLine { cpu, frame, text });
    }

    /// Moves the finished lines to the end of `out`.
    pub fn drain(&mut self, out: &mut Vec<DebugLine>) {
        out.extend(self.lines.drain(..));
    }

    /// The text of CPU `cpu`'s line that has no line feed yet.
    #[must_use]
    pub fn unfinished(&self, cpu: usize) -> &str {
        &self.pending[cpu]
    }
}

/// Reads a string of at most [`MAX_STRING`] bytes with `byte`, stopping at
/// a zero. Bytes other than printable ASCII, tab and line feed show as `?`.
pub(crate) fn read_string(mut byte: impl FnMut(u32) -> u8, address: u32) -> String {
    let mut text = String::new();
    for i in 0..MAX_STRING as u32 {
        match byte(address.wrapping_add(i)) {
            0 => break,
            b @ (0x20..=0x7E | b'\n' | b'\t') => text.push(char::from(b)),
            _ => text.push('?'),
        }
    }
    text
}

// The lines finished are the host's to take.
nds_state::fields!(DebugOutput { pending, to_expand, last_clocks });

#[cfg(test)]
mod tests {
    use super::*;

    fn context() -> Context {
        let mut regs = [0; 16];
        regs[0] = 0x1234;
        regs[13] = 0x0300_3F00;
        regs[15] = 0x0200_0100;
        Context { regs, scanline: 42, frame: 7, clocks: 1000 }
    }

    fn lines(output: &mut DebugOutput) -> Vec<String> {
        let mut out = Vec::new();
        output.drain(&mut out);
        out.into_iter().map(|line| line.text).collect()
    }

    #[test]
    fn text_becomes_lines_per_cpu() {
        let mut output = DebugOutput::default();
        output.print(0, 1, "hel");
        output.print(1, 1, "arm7\r\n");
        output.print(0, 1, "lo\nwor");
        assert_eq!(lines(&mut output), ["arm7", "hello"]);
        assert_eq!(output.unfinished(0), "wor");
    }

    #[test]
    fn parameters_are_filled_in() {
        let mut output = DebugOutput::default();
        let context = context();
        let text = "r0=%r0% sp=%SP% pc=%pc% line %scanline% frame %frame% 50%% %nope% %zeroclks%";
        output.print_later(0, format!("{text}\n"));
        assert!(output.wants_registers(0));
        output.expand(0, &context);
        assert!(!output.wants_registers(0));
        assert_eq!(
            lines(&mut output),
            ["r0=00001234 sp=03003F00 pc=02000100 line 42 frame 7 50%% %nope% "]
        );
    }

    #[test]
    fn lastclks_counts_from_the_last_mark() {
        let mut output = DebugOutput::default();
        let mut context = context();
        output.print_later(1, "%zeroclks%".into());
        output.expand(1, &context);
        context.clocks = 1500;
        output.print_later(1, "%lastclks% %totalclks%\n".into());
        output.expand(1, &context);
        assert_eq!(lines(&mut output), ["500 1500"]);
    }

    #[test]
    fn strings_stop_at_zero_and_hide_control_bytes() {
        let memory = b"ok\x01\tdone\0after";
        assert_eq!(read_string(|a| memory[a as usize], 0), "ok?\tdone");
        assert_eq!(read_string(|_| b'x', 0).len(), MAX_STRING);
    }

    #[test]
    fn the_id_reads_as_no_cash() {
        let bytes: Vec<u8> =
            (0..4).flat_map(|i| DebugOutput::id_word(i * 4).to_le_bytes()).collect();
        assert_eq!(&bytes[..6], b"no$gba");
        assert_eq!(bytes.len(), 16);
    }
}
