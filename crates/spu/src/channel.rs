//! One sound channel: its registers and the sample it plays.
//!
//! | Offset | Register |
//! |---|---|
//! | `0x0` | SOUNDxCNT: 0–6 volume, 8–9 divider (÷1, ÷2, ÷4, ÷16), 15 hold the last sample after a one-shot ends, 16–22 panning (0 left, 64 centre, 127 right), 24–26 PSG duty ((n + 1)/8 high), 27–28 repeat (0 manual, 1 loop, 2 one-shot), 29–30 format (0 PCM8, 1 PCM16, 2 IMA-ADPCM, 3 PSG/noise), 31 start/busy |
//! | `0x4` | SOUNDxSAD: the data's address (word-aligned, 27 bits) |
//! | `0x8` | SOUNDxTMR: the sample rate, 16.76 MHz / (`0x1_0000` − TMR) |
//! | `0xA` | SOUNDxPNT: the loop start, in words from SAD |
//! | `0xC` | SOUNDxLEN: the length after the loop start, in words (22 bits) |
//!
//! Data plays from SAD to (PNT + LEN) words, then starts again at PNT
//! (loop) or stops (one-shot, or a length of 0). An ADPCM stream begins
//! with a 32-bit header: the first value (bits 0–15) and the step index
//! (16–22); its decoder state at the loop start is kept for every repeat.
//! PSG channels 8–13 play square waves of the duty in CNT, channels 14 and
//! 15 white noise from a 15-bit LFSR; PSG on channels 0–7 is silent.
//!
//! Reference: GBATEK "DS Sound Channels 0..15", "DS Sound Formats".

use crate::Memory;

/// The IMA-ADPCM step sizes.
const ADPCM_STEPS: [u16; 89] = [
    7, 8, 9, 10, 11, 12, 13, 14, 16, 17, 19, 21, 23, 25, 28, 31, 34, 37, 41, 45, 50, 55, 60, 66,
    73, 80, 88, 97, 107, 118, 130, 143, 157, 173, 190, 209, 230, 253, 279, 307, 337, 371, 408, 449,
    494, 544, 598, 658, 724, 796, 876, 963, 1060, 1166, 1282, 1411, 1552, 1707, 1878, 2066, 2272,
    2499, 2749, 3024, 3327, 3660, 4026, 4428, 4871, 5358, 5894, 6484, 7132, 7845, 8630, 9493,
    10442, 11487, 12635, 13899, 15289, 16818, 18500, 20350, 22385, 24623, 27086, 29794, 32767,
];

/// How the step index moves for each nibble's magnitude.
const ADPCM_INDEX: [i32; 8] = [-1, -1, -1, -1, 2, 4, 6, 8];

/// An ADPCM decoder's state.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Adpcm {
    value: i32,
    index: usize,
}

impl Adpcm {
    fn decode(&mut self, nibble: u8) {
        let step = i32::from(ADPCM_STEPS[self.index]);
        let mut diff = step >> 3;
        if nibble & 1 != 0 {
            diff += step >> 2;
        }
        if nibble & 2 != 0 {
            diff += step >> 1;
        }
        if nibble & 4 != 0 {
            diff += step;
        }
        self.value = if nibble & 8 != 0 {
            (self.value - diff).max(-0x7FFF)
        } else {
            (self.value + diff).min(0x7FFF)
        };
        self.index =
            (self.index as i32 + ADPCM_INDEX[usize::from(nibble & 7)]).clamp(0, 88) as usize;
    }
}

/// One channel.
#[derive(Clone, Debug)]
pub(crate) struct Channel {
    pub(crate) control: u32,
    pub(crate) source: u32,
    pub(crate) timer: u16,
    pub(crate) loop_start: u16,
    pub(crate) length: u32,
    /// Playing (CNT bit 31 reads back as this).
    pub(crate) active: bool,
    /// Timer ticks not yet spent on a sample.
    ticks: u32,
    /// Bytes from SAD of the next data.
    position: u32,
    /// ADPCM: the next nibble is the byte's high one.
    high_nibble: bool,
    adpcm: Adpcm,
    loop_adpcm: Option<Adpcm>,
    psg_step: u8,
    lfsr: u16,
    /// The sample being output (16-bit range).
    pub(crate) sample: i32,
}

impl Default for Channel {
    fn default() -> Self {
        Self {
            control: 0,
            source: 0,
            timer: 0,
            loop_start: 0,
            length: 0,
            active: false,
            ticks: 0,
            position: 0,
            high_nibble: false,
            adpcm: Adpcm::default(),
            loop_adpcm: None,
            psg_step: 0,
            lfsr: 0x7FFF,
            sample: 0,
        }
    }
}

impl Channel {
    fn format(&self) -> u32 {
        self.control >> 29 & 3
    }

    /// The period in 16.76 MHz ticks.
    pub(crate) fn period(&self) -> u32 {
        0x1_0000 - u32::from(self.timer)
    }

    /// Writes CNT: setting bit 31 starts the channel, clearing it stops it.
    pub(crate) fn set_control(&mut self, value: u32, memory: &mut dyn Memory) {
        let was_active = self.active;
        self.control = value & 0xFF7F_837F;
        if self.control & 1 << 31 == 0 {
            self.active = false;
        } else if !was_active {
            self.start(memory);
        }
    }

    fn start(&mut self, memory: &mut dyn Memory) {
        self.active = true;
        self.ticks = 0;
        self.position = 0;
        self.high_nibble = false;
        self.sample = 0;
        self.psg_step = 0;
        self.lfsr = 0x7FFF;
        self.loop_adpcm = None;
        if self.format() == 2 {
            let header = memory.read32(self.source);
            self.adpcm = Adpcm {
                value: i32::from(header as i16),
                index: (header >> 16 & 0x7F).min(88) as usize,
            };
            self.sample = self.adpcm.value;
            self.position = 4;
        }
    }

    /// Runs the channel's timer for `ticks` 16.76 MHz ticks.
    pub(crate) fn run(&mut self, ticks: u32, index: usize, memory: &mut dyn Memory) {
        let period = self.period();
        self.ticks += ticks;
        while self.active && self.ticks >= period {
            self.ticks -= period;
            self.next(index, memory);
        }
    }

    /// The end of the data: whether there is more, after looping.
    fn more(&mut self) -> bool {
        let end = (u32::from(self.loop_start) + self.length) * 4;
        if self.position < end {
            return true;
        }
        if self.control >> 27 & 3 == 1 && self.length != 0 {
            self.position = u32::from(self.loop_start) * 4;
            if let Some(state) = self.loop_adpcm {
                self.adpcm = state;
                self.high_nibble = false;
            }
            return true;
        }
        // One-shot (or manual) data ran out.
        self.active = false;
        self.control &= !(1 << 31);
        if self.control & 0x8000 == 0 {
            self.sample = 0;
        }
        false
    }

    fn next(&mut self, index: usize, memory: &mut dyn Memory) {
        match self.format() {
            0 => {
                if self.more() {
                    self.sample = i32::from(memory.read8(self.source + self.position) as i8) << 8;
                    self.position += 1;
                }
            }
            1 => {
                if self.more() {
                    self.sample = i32::from(memory.read16(self.source + self.position) as i16);
                    self.position += 2;
                }
            }
            2 => {
                if self.position == u32::from(self.loop_start) * 4
                    && !self.high_nibble
                    && self.loop_adpcm.is_none()
                {
                    self.loop_adpcm = Some(self.adpcm);
                }
                if !self.more() {
                    return;
                }
                let byte = memory.read8(self.source + self.position);
                let nibble = if self.high_nibble { byte >> 4 } else { byte & 0xF };
                if self.high_nibble {
                    self.position += 1;
                }
                self.high_nibble = !self.high_nibble;
                self.adpcm.decode(nibble);
                self.sample = self.adpcm.value;
            }
            _ => match index {
                8..=13 => {
                    let duty = self.control >> 24 & 7;
                    self.sample =
                        if u32::from(self.psg_step) < 7 - duty { -0x7FFF } else { 0x7FFF };
                    self.psg_step = (self.psg_step + 1) & 7;
                }
                14 | 15 => {
                    let carry = self.lfsr & 1 != 0;
                    self.lfsr >>= 1;
                    self.sample = if carry {
                        self.lfsr ^= 0x6000;
                        -0x7FFF
                    } else {
                        0x7FFF
                    };
                }
                _ => self.sample = 0,
            },
        }
    }
}

nds_state::fields!(Adpcm { value, index });
nds_state::fields!(Channel {
    control,
    source,
    timer,
    loop_start,
    length,
    active,
    ticks,
    position,
    high_nibble,
    adpcm,
    loop_adpcm,
    psg_step,
    lfsr,
    sample,
});

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adpcm_steps_up_and_down() {
        let mut state = Adpcm { value: 0, index: 0 };
        state.decode(0x7); // step 7: 7/8 + 7/4 + 7/2 + 7, each rounded down
        assert_eq!(state, Adpcm { value: 11, index: 8 });
        state.decode(0xF); // step 16, negative
        assert_eq!(state, Adpcm { value: 11 - 30, index: 16 });
        let mut low = Adpcm { value: -0x7FF0, index: 88 };
        low.decode(0xF);
        assert_eq!(low.value, -0x7FFF, "clamped");
    }
}
