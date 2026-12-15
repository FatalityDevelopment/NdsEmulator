//! LCD timing: the scanline counter and the display status of both CPUs.
//!
//! | Address | Register |
//! |---|---|
//! | `0x0400_0004` | DISPSTAT (one per CPU): 0 VBlank, 1 HBlank, 2 VCOUNT match, 3/4/5 their IRQ enables, bits 7 and 15–8 the VCOUNT setting (bit 8 and bits 7–0) |
//! | `0x0400_0006` | VCOUNT: the current line, 0–262 |
//!
//! A line is 4260 ARM9 cycles (355 dots of 6 system cycles × 2); HBlank
//! starts 3072 cycles in. Lines 192–261 are VBlank (the flag is clear again
//! on the last line, 262).
//!
//! Reference: GBATEK "DS Video Display Timings", "DS Video Stuff" (DISPSTAT).

/// ARM9 cycles per line.
pub const LINE_CYCLES: u64 = 4260;
/// Where HBlank starts in a line.
pub const HBLANK_START: u64 = 3072;
/// Lines per frame.
pub const LINES: u16 = 263;
/// Visible lines.
pub const VISIBLE_LINES: u16 = 192;
/// ARM9 cycles per frame.
pub const FRAME_CYCLES: u64 = LINE_CYCLES * LINES as u64;

/// The timing state.
#[derive(Clone, Debug, Default)]
pub struct Lcd {
    /// VCOUNT.
    pub vcount: u16,
    /// DISPSTAT bits 3–5 and the VCOUNT setting, per CPU (flags are not
    /// stored).
    pub dispstat: [u16; 2],
    /// In HBlank.
    pub hblank: bool,
    /// Frames completed (VBlank starts).
    pub frames: u64,
}

impl Lcd {
    /// DISPSTAT as CPU `cpu` reads it.
    #[must_use]
    pub fn status(&self, cpu: usize) -> u16 {
        let stored = self.dispstat[cpu];
        let vblank = (VISIBLE_LINES..LINES - 1).contains(&self.vcount);
        stored
            | u16::from(vblank)
            | u16::from(self.hblank) << 1
            | u16::from(self.vcount == self.vcount_setting(cpu)) << 2
    }

    /// Writes DISPSTAT.
    pub fn set_status(&mut self, cpu: usize, value: u16) {
        self.dispstat[cpu] = value & 0xFFB8;
    }

    /// The line DISPSTAT's VCOUNT match compares with.
    #[must_use]
    pub fn vcount_setting(&self, cpu: usize) -> u16 {
        let v = self.dispstat[cpu];
        (v >> 8) | (v & 0x80) << 1
    }
}

nds_state::fields!(Lcd { vcount, dispstat, hblank, frames });
