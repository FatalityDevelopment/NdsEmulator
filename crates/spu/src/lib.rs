//! The Nintendo DS's sound processor (ARM7): 16 channels, the mixer and
//! two capture units.
//!
//! | Address | Register |
//! |---|---|
//! | `0x0400_0400` + `0x10`·n | Channel n (see [`channel`](crate::channel)) |
//! | `0x0400_0500` | SOUNDCNT: 0–6 master volume, 8–9 left output (0 mixer, 1 channel 1, 2 channel 3, 3 channels 1 + 3), 10–11 right output (the same), 12 channel 1 not to the mixer, 13 channel 3 not to the mixer, 15 enable |
//! | `0x0400_0504` | SOUNDBIAS: 0–9 the DAC's bias (usually `0x200`) |
//! | `0x0400_0508`, `0x0509` | SNDCAP0CNT, SNDCAP1CNT: 0 add (not emulated), 1 source (0 the left/right mixer, 1 channel 0/2), 2 one-shot, 3 PCM8, 7 start/busy |
//! | `0x0400_0510`, `0x0518` | SNDCAPxDAD: destination (word-aligned) |
//! | `0x0400_0514`, `0x051C` | SNDCAPxLEN: length in words (0 counts as 1) |
//!
//! Every 1024 system cycles (32.73 kHz) [`Spu::sample`] runs each channel's
//! timer for 512 of its 16.76 MHz ticks, mixes the channels — sample ×
//! volume / 128, shifted right by the divider, panned — runs the capture
//! units (whose timers are channel 1's and 3's) and outputs one stereo
//! sample: the mix × master volume / 128, scaled to the 10-bit DAC, plus
//! the bias, clipped. The samples wait in a buffer for [`Spu::drain`].
//!
//! Reference: GBATEK "DS Sound Channels 0..15", "DS Sound Control
//! Registers", "DS Sound Capture", "DS Sound Block Diagram".

mod channel;

use std::collections::VecDeque;

use channel::Channel;

/// The output sample rate: the 33.51 MHz system clock / 1024.
pub const SAMPLE_RATE: u32 = 32_728;
/// System cycles per output sample.
pub const CYCLES_PER_SAMPLE: u64 = 1024;
/// Stereo samples kept for [`Spu::drain`] before the oldest are dropped
/// (one second).
const BUFFERED: usize = SAMPLE_RATE as usize;

/// What the sound processor reads its data from and captures into: the
/// ARM7's view of memory.
pub trait Memory {
    /// A byte.
    fn read8(&mut self, addr: u32) -> u8;
    /// A halfword (aligned).
    fn read16(&mut self, addr: u32) -> u16;
    /// A word (aligned).
    fn read32(&mut self, addr: u32) -> u32 {
        u32::from(self.read16(addr)) | u32::from(self.read16(addr + 2)) << 16
    }
    /// Writes a byte.
    fn write8(&mut self, addr: u32, value: u8);
    /// Writes a halfword (aligned).
    fn write16(&mut self, addr: u32, value: u16);
}

/// A capture unit.
#[derive(Clone, Debug, Default)]
struct Capture {
    control: u8,
    destination: u32,
    length: u16,
    active: bool,
    /// Bytes written since the start.
    position: u32,
    ticks: u32,
}

/// The sound processor.
#[derive(Clone, Debug)]
pub struct Spu {
    channels: [Channel; 16],
    captures: [Capture; 2],
    control: u16,
    bias: u16,
    output: VecDeque<[i16; 2]>,
    /// Nothing played or captured in the last sample and no register was
    /// written since: the next sample is silence without mixing.
    quiet: bool,
}

impl Default for Spu {
    fn default() -> Self {
        Self::new()
    }
}

/// A volume or panning field: 127 counts as 128.
fn factor(value: u32) -> i32 {
    let value = (value & 0x7F) as i32;
    if value == 127 { 128 } else { value }
}

impl Spu {
    /// Silent, every channel stopped.
    #[must_use]
    pub fn new() -> Self {
        Self {
            channels: std::array::from_fn(|_| Channel::default()),
            captures: [Capture::default(), Capture::default()],
            control: 0,
            bias: 0,
            output: VecDeque::with_capacity(BUFFERED),
            quiet: false,
        }
    }

    // ── Registers ───────────────────────────────────────────────────────

    /// Reads the register word at `offset` from `0x0400_0400` (`0x000`–
    /// `0x11C`, word-aligned). Write-only registers read 0.
    #[must_use]
    pub fn read32(&self, offset: u32) -> u32 {
        match offset {
            0x000..=0x0FF => {
                let c = &self.channels[(offset >> 4) as usize];
                if offset & 0xF == 0 {
                    (c.control & !(1 << 31)) | u32::from(c.active) << 31
                } else {
                    0
                }
            }
            0x100 => self.control.into(),
            0x104 => self.bias.into(),
            0x108 => u32::from(self.capture_control(0)) | u32::from(self.capture_control(1)) << 8,
            0x110 => self.captures[0].destination,
            0x118 => self.captures[1].destination,
            _ => 0,
        }
    }

    fn capture_control(&self, n: usize) -> u8 {
        let c = &self.captures[n];
        (c.control & 0x0F) | u8::from(c.active) << 7
    }

    /// Writes the bytes of `value` selected by `mask` to the register word
    /// at `offset` from `0x0400_0400`. Starting a channel reads an ADPCM
    /// header from `memory`.
    pub fn write32(&mut self, offset: u32, value: u32, mask: u32, memory: &mut dyn Memory) {
        self.quiet = false;
        let merge = |old: u32| (old & !mask) | (value & mask);
        match offset {
            0x000..=0x0FF => {
                let c = &mut self.channels[(offset >> 4) as usize];
                match offset & 0xF {
                    0x0 => {
                        let old = (c.control & !(1 << 31)) | u32::from(c.active) << 31;
                        c.set_control(merge(old), memory);
                    }
                    0x4 => c.source = merge(c.source) & 0x07FF_FFFC,
                    0x8 => {
                        let word = merge(u32::from(c.timer) | u32::from(c.loop_start) << 16);
                        c.timer = word as u16;
                        c.loop_start = (word >> 16) as u16;
                    }
                    _ => c.length = merge(c.length) & 0x003F_FFFF,
                }
            }
            0x100 => self.control = (merge(self.control.into()) & 0xBF7F) as u16,
            0x104 => self.bias = (merge(self.bias.into()) & 0x3FF) as u16,
            0x108 => {
                let old =
                    u32::from(self.capture_control(0)) | u32::from(self.capture_control(1)) << 8;
                let word = merge(old);
                for (n, byte) in [(0, word as u8), (1, (word >> 8) as u8)] {
                    if mask & (0xFF << (n * 8)) != 0 {
                        self.set_capture_control(n, byte);
                    }
                }
            }
            0x110 | 0x118 => {
                let c = &mut self.captures[(offset as usize - 0x110) / 8];
                c.destination = merge(c.destination) & 0x07FF_FFFC;
            }
            0x114 | 0x11C => {
                let c = &mut self.captures[(offset as usize - 0x114) / 8];
                c.length = merge(c.length.into()) as u16;
            }
            _ => {}
        }
    }

    fn set_capture_control(&mut self, n: usize, value: u8) {
        let c = &mut self.captures[n];
        c.control = value & 0x8F;
        if value & 0x80 == 0 {
            c.active = false;
        } else if !c.active {
            c.active = true;
            c.position = 0;
            c.ticks = 0;
        }
    }

    /// Whether channel `n` is playing.
    #[must_use]
    pub fn playing(&self, n: usize) -> bool {
        self.channels[n].active
    }

    // ── Output ──────────────────────────────────────────────────────────

    /// Makes one output sample (every 1024 system cycles). `powered` is
    /// POWCNT2 bit 0: without it the speakers are silent.
    pub fn sample(&mut self, powered: bool, memory: &mut dyn Memory) {
        if self.quiet {
            self.push([0, 0]);
            return;
        }
        let mut left = [0i32; 16];
        let mut right = [0i32; 16];
        for (n, c) in self.channels.iter_mut().enumerate() {
            if !c.active && c.sample == 0 {
                continue;
            }
            if c.active {
                c.run(512, n, memory);
            }
            let shift = [0, 1, 2, 4][(c.control >> 8 & 3) as usize];
            let data = (c.sample * factor(c.control)) >> 7 >> shift;
            let pan = factor(c.control >> 16);
            left[n] = (data * (128 - pan)) >> 7;
            right[n] = (data * pan) >> 7;
        }
        let skip = |n: usize| {
            (n == 1 && self.control & 0x1000 != 0) || (n == 3 && self.control & 0x2000 != 0)
        };
        let (mut mix_l, mut mix_r) = (0, 0);
        for n in (0..16).filter(|&n| !skip(n)) {
            mix_l += left[n];
            mix_r += right[n];
        }
        self.capture(mix_l, mix_r, &left, &right, memory);
        let select = |which: u16, mixer: i32, out: &[i32; 16]| match which & 3 {
            0 => mixer,
            1 => out[1],
            2 => out[3],
            _ => out[1] + out[3],
        };
        let mut out =
            [select(self.control >> 8, mix_l, &left), select(self.control >> 10, mix_r, &right)];
        if self.control & 0x8000 == 0 || !powered {
            out = [0, 0];
        }
        self.quiet = self.channels.iter().all(|c| !c.active && c.sample == 0)
            && self.captures.iter().all(|c| !c.active);
        self.push(out);
    }

    /// Outputs the mixed sample `out`.
    fn push(&mut self, out: [i32; 2]) {
        let master = factor(self.control.into());
        let bias = i32::from(self.bias);
        // To the 10-bit DAC around the bias, then back to 16 bits around 0.
        let dac = out.map(|o| (((o * master) >> 7 >> 6) + bias).clamp(0, 0x3FF));
        if self.output.len() == BUFFERED {
            self.output.pop_front();
        }
        self.output.push_back(dac.map(|d| ((d - 0x200) << 6) as i16));
    }

    fn capture(
        &mut self,
        mix_l: i32,
        mix_r: i32,
        left: &[i32; 16],
        right: &[i32; 16],
        memory: &mut dyn Memory,
    ) {
        for n in 0..2 {
            if !self.captures[n].active {
                continue;
            }
            let period = self.channels[n * 2 + 1].period();
            let source = if self.captures[n].control & 2 != 0 {
                left[n * 2] + right[n * 2]
            } else if n == 0 {
                mix_l
            } else {
                mix_r
            };
            let source = source.clamp(-0x8000, 0x7FFF);
            let c = &mut self.captures[n];
            c.ticks += 512;
            while c.active && c.ticks >= period {
                c.ticks -= period;
                let at = c.destination + c.position;
                if c.control & 8 != 0 {
                    memory.write8(at, (source >> 8) as u8);
                    c.position += 1;
                } else {
                    memory.write16(at, source as u16);
                    c.position += 2;
                }
                if c.position >= u32::from(c.length.max(1)) * 4 {
                    c.position = 0;
                    if c.control & 4 != 0 {
                        c.active = false;
                    }
                }
            }
        }
    }

    /// Moves the samples made since the last call to the end of `out`, as
    /// interleaved left and right values.
    pub fn drain(&mut self, out: &mut Vec<i16>) {
        out.reserve(self.output.len() * 2);
        out.extend(self.output.drain(..).flatten());
    }
}

nds_state::fields!(Capture { control, destination, length, active, position, ticks });

/// The registers and every channel's and capture unit's progress. The
/// output not yet taken is the host's: a load drops it, so the sound
/// heard next is the loaded moment's.
impl nds_state::State for Spu {
    fn save(&self, w: &mut nds_state::Writer) {
        self.channels.save(w);
        self.captures.save(w);
        (self.control, self.bias, self.quiet).save(w);
    }

    fn load(&mut self, r: &mut nds_state::Reader<'_>) -> Result<(), nds_state::Error> {
        self.channels.load(r)?;
        self.captures.load(r)?;
        let mut registers = (self.control, self.bias, self.quiet);
        registers.load(r)?;
        (self.control, self.bias, self.quiet) = registers;
        self.output.clear();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 64 KiB of RAM at 0.
    struct Ram(Vec<u8>);

    impl Memory for Ram {
        fn read8(&mut self, addr: u32) -> u8 {
            self.0[addr as usize & 0xFFFF]
        }
        fn read16(&mut self, addr: u32) -> u16 {
            u16::from_le_bytes([self.read8(addr), self.read8(addr + 1)])
        }
        fn write8(&mut self, addr: u32, value: u8) {
            self.0[addr as usize & 0xFFFF] = value;
        }
        fn write16(&mut self, addr: u32, value: u16) {
            self.write8(addr, value as u8);
            self.write8(addr + 1, (value >> 8) as u8);
        }
    }

    fn run(spu: &mut Spu, ram: &mut Ram, samples: usize) -> Vec<i16> {
        for _ in 0..samples {
            spu.sample(true, ram);
        }
        let mut out = Vec::new();
        spu.drain(&mut out);
        out
    }

    #[test]
    fn a_one_shot_pcm16_channel_plays_and_stops() {
        let mut ram = Ram(vec![0; 0x1_0000]);
        ram.write16(0x100, 0x4000);
        ram.write16(0x102, 0xC000_u16);
        let mut spu = Spu::new();
        spu.write32(0x100, 0x807F, !0, &mut ram); // enabled, full master volume
        spu.write32(0x104, 0x200, !0, &mut ram);
        spu.write32(0x004, 0x100, !0, &mut ram);
        spu.write32(0x008, 0x1_0000 - 512, !0, &mut ram); // one sample per output sample
        spu.write32(0x00C, 1, !0, &mut ram); // one word: two samples
        // Full volume, centred, one-shot PCM16, start.
        spu.write32(0x000, 0x7F | 64 << 16 | 2 << 27 | 1 << 29 | 1 << 31, !0, &mut ram);
        assert_eq!(spu.read32(0) >> 31, 1);
        let out = run(&mut spu, &mut ram, 3);
        // 0x4000 at half panning: 0x2000 per side, /64 to the DAC and back.
        assert_eq!(&out[..4], &[0x2000, 0x2000, -0x2000, -0x2000]);
        assert_eq!(&out[4..], &[0, 0], "stopped, nothing held");
        assert_eq!(spu.read32(0) >> 31, 0, "busy cleared");
    }

    #[test]
    fn an_adpcm_loop_restarts_from_the_saved_state() {
        let mut ram = Ram(vec![0; 0x1_0000]);
        // Header: value 0x100, index 10; then one word of nibbles.
        ram.write16(0x100, 0x100);
        ram.write16(0x102, 10);
        ram.write16(0x104, 0x7531);
        ram.write16(0x106, 0x9BDF);
        let mut spu = Spu::new();
        spu.write32(0x100, 0x807F, !0, &mut ram);
        spu.write32(0x004, 0x100, !0, &mut ram);
        spu.write32(0x008, (0x1_0000 - 512) | 1 << 16, !0, &mut ram); // loop at word 1
        spu.write32(0x00C, 1, !0, &mut ram);
        spu.write32(0x000, 0x7F | 64 << 16 | 1 << 27 | 2 << 29 | 1 << 31, !0, &mut ram);
        let out = run(&mut spu, &mut ram, 24);
        let left: Vec<i16> = out.iter().step_by(2).copied().collect();
        assert_eq!(left[..8], left[8..16], "the second pass decodes the same");
        assert_eq!(left[8..16], left[16..]);
        assert_ne!(left[0], left[7]);
        assert!(spu.playing(0));
    }

    #[test]
    fn capture_records_the_mixer() {
        let mut ram = Ram(vec![0; 0x1_0000]);
        let mut spu = Spu::new();
        spu.write32(0x100, 0x807F, !0, &mut ram);
        // Channel 8: a PSG square wave at full volume, panned left.
        spu.write32(0x088, 0x1_0000 - 512, !0, &mut ram);
        spu.write32(0x080, 0x7F | 3 << 24 | 3 << 29 | 1 << 31, !0, &mut ram);
        // Capture 0 at channel 1's timer, 16-bit, one-shot, 2 words.
        spu.write32(0x018, 0x1_0000 - 512, !0, &mut ram);
        spu.write32(0x110, 0x200, !0, &mut ram);
        spu.write32(0x114, 2, !0, &mut ram);
        spu.write32(0x108, 0x84, !0, &mut ram);
        run(&mut spu, &mut ram, 8);
        let captured: Vec<i16> = (0..4).map(|i| ram.read16(0x200 + i * 2) as i16).collect();
        // Duty 3: four low steps, then high.
        assert_eq!(captured, [-0x7FFF, -0x7FFF, -0x7FFF, -0x7FFF]);
        assert_eq!(spu.read32(0x108) & 0x80, 0, "the one-shot capture ended");
        assert_eq!(ram.read16(0x208), 0, "and wrote no further");
    }
}
