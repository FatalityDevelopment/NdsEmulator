//! The four DMA channels of one CPU (the transfers themselves run in
//! `bus.rs`, which can reach memory).
//!
//! | Address | Register |
//! |---|---|
//! | `0x0400_00B0` + 12n | DMAnSAD: source |
//! | `0x0400_00B4` + 12n | DMAnDAD: destination |
//! | `0x0400_00B8` + 12n | DMAnCNT: bits 0–20 word count (ARM7: 0–13, channel 3 0–15; 0 = the maximum), 21–22 destination control (increment, decrement, fixed, increment and reload), 23–24 source control, 25 repeat, 26 32-bit units, 27–29 timing (ARM7: 28–29), 30 IRQ at the end, 31 enable |
//! | `0x0400_00E0` + 4n | DMAnFILL (ARM9): plain storage, used as a fill source |
//!
//! ARM9 timings: immediate, VBlank, HBlank, display start, main memory
//! display, DS cartridge, GBA cartridge, geometry FIFO. ARM7: immediate,
//! VBlank, DS cartridge, wifi/GBA cartridge. Transfers complete instantly.
//! A geometry FIFO transfer moves at most 112 words per start, started
//! while the FIFO is less than half full, until its count is done.
//!
//! Reference: GBATEK "DS DMA Transfers".

/// What starts a transfer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Timing {
    /// As soon as it is enabled.
    Immediate,
    /// At the start of VBlank.
    VBlank,
    /// At HBlank of a visible line (ARM9).
    HBlank,
    /// When the cartridge has a word ready.
    Cartridge,
    /// While the geometry FIFO is less than half full (ARM9).
    GeometryFifo,
    /// Anything not emulated yet (display sync, main memory display, GBA
    /// slot, wifi).
    Other,
}

/// One channel.
#[derive(Clone, Copy, Debug, Default)]
pub struct Channel {
    /// DMAnSAD as written.
    pub source: u32,
    /// DMAnDAD as written.
    pub dest: u32,
    /// DMAnCNT.
    pub control: u32,
    /// The running source address.
    pub(crate) src: u32,
    /// The running destination address.
    pub(crate) dst: u32,
    /// Units left of a geometry FIFO transfer.
    pub(crate) remaining: u32,
}

/// One CPU's channels.
#[derive(Clone, Debug)]
pub struct Dma {
    /// The channels.
    pub channels: [Channel; 4],
    /// DMAnFILL (ARM9).
    pub fill: [u32; 4],
    arm7: bool,
}

/// Address masks: ARM9 28 bits everywhere; ARM7 27 bits except channel 3
/// (and channels 1–3's sources).
fn address_mask(arm7: bool, channel: usize, source: bool) -> u32 {
    if !arm7 || channel == 3 || (source && channel != 0) { 0x0FFF_FFFF } else { 0x07FF_FFFF }
}

impl Dma {
    /// Idle channels.
    #[must_use]
    pub fn new(arm7: bool) -> Self {
        Self { channels: [Channel::default(); 4], fill: [0; 4], arm7 }
    }

    /// The timing of channel `n` from its control register.
    #[must_use]
    pub fn timing(&self, n: usize) -> Timing {
        let control = self.channels[n].control;
        if self.arm7 {
            match (control >> 28) & 3 {
                0 => Timing::Immediate,
                1 => Timing::VBlank,
                2 => Timing::Cartridge,
                _ => Timing::Other,
            }
        } else {
            match (control >> 27) & 7 {
                0 => Timing::Immediate,
                1 => Timing::VBlank,
                2 => Timing::HBlank,
                5 => Timing::Cartridge,
                7 => Timing::GeometryFifo,
                _ => Timing::Other,
            }
        }
    }

    /// The number of units channel `n` moves per start.
    #[must_use]
    pub fn count(&self, n: usize) -> u32 {
        let control = self.channels[n].control;
        let (mask, max) = match (self.arm7, n) {
            (false, _) => (0x1F_FFFF, 0x20_0000),
            (true, 3) => (0xFFFF, 0x1_0000),
            (true, _) => (0x3FFF, 0x4000),
        };
        match control & mask {
            0 => max,
            count => count,
        }
    }

    /// Writes DMAnCNT. Returns true when the channel must run now (it was
    /// enabled with immediate timing).
    pub fn set_control(&mut self, n: usize, value: u32) -> bool {
        let arm7 = self.arm7;
        let channel = &mut self.channels[n];
        let was_enabled = channel.control & (1 << 31) != 0;
        channel.control = value;
        if !was_enabled && value & (1 << 31) != 0 {
            channel.src = channel.source & address_mask(arm7, n, true);
            channel.dst = channel.dest & address_mask(arm7, n, false);
            self.channels[n].remaining = self.count(n);
            return self.timing(n) == Timing::Immediate;
        }
        false
    }

    /// The enabled channels waiting for `timing`, as a bit mask.
    #[must_use]
    pub fn waiting_for(&self, timing: Timing) -> u8 {
        (0..4)
            .filter(|&n| self.channels[n].control & (1 << 31) != 0 && self.timing(n) == timing)
            .fold(0, |mask, n| mask | 1 << n)
    }

    /// Whether this is the ARM7's controller.
    #[must_use]
    pub fn is_arm7(&self) -> bool {
        self.arm7
    }

    /// The destination address mask of channel `n` (for reloading).
    pub(crate) fn dest_mask(&self, n: usize) -> u32 {
        address_mask(self.arm7, n, false)
    }
}

nds_state::fields!(Channel { source, dest, control, src, dst, remaining });
// Which CPU's channels they are is the console's.
nds_state::fields!(Dma { channels, fill });
