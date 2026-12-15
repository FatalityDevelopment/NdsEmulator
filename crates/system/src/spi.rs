//! The ARM7's SPI bus and its three devices: the power manager, the
//! firmware flash and the touch screen controller.
//!
//! | Address | Register |
//! |---|---|
//! | `0x0400_01C0` | SPICNT: bits 0–1 baud rate, 7 busy, 8–9 device (0 power manager, 1 firmware, 2 touch screen), 10 16-bit transfers (broken on hardware, ignored), 11 hold the chip select, 14 IRQ when done, 15 enable |
//! | `0x0400_01C2` | SPIDATA: writing sends a byte and receives one, read here |
//!
//! Transfers finish at once, so busy always reads 0. Without the hold bit
//! the device is deselected after the byte, which ends its command.
//!
//! The touch screen controller (TSC2046) takes a control byte (bit 7
//! start, 4–6 channel, 3 8-bit mode) and shifts out the conversion,
//! most significant bit first after one idle bit, in the next two bytes:
//! a 12-bit value V reads as `V >> 5`, `V << 3`. Channels: 1 Y, 5 X, 3 and
//! 4 pressure, 6 the microphone (silent: `0x800`), 0 and 7 temperature.
//! A released pen reads X 0, Y `0xFFF`. Games turn the readings into
//! pixels with the two calibration points of the firmware's user settings,
//! `x = (adc - adc1) × (scr2 - scr1) / (adc2 - adc1) + scr1 - 1`; the pen
//! inverts that with the settings of the firmware loaded, so a touch lands
//! on the pixel asked for.
//!
//! The power manager takes a register byte (bit 7 read, 0–2 register)
//! and a data byte: 0 control (sound amplifier, backlights, power LED, bit
//! 6 power off), 1 battery (0 = good), 2 microphone amplifier, 3
//! microphone gain, 4 backlight level (DS Lite).
//!
//! Reference: GBATEK "DS Serial Peripheral Interface Bus (SPI)", "DS
//! Touch Screen Controller (TSC)", "DS Power Management Device".

use crate::firmware::Firmware;

/// The bus and its devices.
#[derive(Clone, Debug, Default)]
pub struct Spi {
    control: u16,
    data: u8,
    selected: Option<usize>,
    /// The power manager.
    pub power: Power,
    /// The firmware flash.
    pub firmware: Firmware,
    /// The touch screen controller.
    pub touch: Touch,
}

impl Spi {
    /// SPICNT.
    #[must_use]
    pub fn control(&self) -> u16 {
        self.control
    }

    /// Writes SPICNT. Disabling the bus or picking another device ends the
    /// selected device's command.
    pub fn set_control(&mut self, value: u16) {
        let control = value & 0xCF03;
        let device = usize::from(control >> 8 & 3);
        if let Some(selected) = self.selected
            && (control & 0x8000 == 0 || device != selected)
        {
            self.deselect(selected);
        }
        self.control = control;
    }

    /// SPIDATA: the byte last received.
    #[must_use]
    pub fn data(&self) -> u8 {
        self.data
    }

    /// Writes SPIDATA: exchanges a byte with the device. Returns whether
    /// the transfer raises the SPI IRQ.
    pub fn transfer(&mut self, value: u8) -> bool {
        if self.control & 0x8000 == 0 {
            return false;
        }
        let device = usize::from(self.control >> 8 & 3);
        self.selected = Some(device);
        self.data = match device {
            0 => self.power.transfer(value),
            1 => self.firmware.transfer(value),
            2 => {
                let calibration = Calibration::from_user_settings(self.firmware.user_settings());
                self.touch.transfer(value, &calibration)
            }
            _ => 0,
        };
        if self.control & 0x0800 == 0 {
            self.deselect(device);
        }
        self.control & 0x4000 != 0
    }

    fn deselect(&mut self, device: usize) {
        match device {
            0 => self.power.deselect(),
            1 => self.firmware.deselect(),
            _ => {}
        }
        self.selected = None;
    }
}

// ── Power manager ───────────────────────────────────────────────────────

/// The power management chip.
#[derive(Clone, Debug)]
pub struct Power {
    registers: [u8; 5],
    /// The register being accessed, once its byte is in.
    register: Option<usize>,
    read: bool,
    /// Software asked to power off.
    pub off: bool,
}

impl Default for Power {
    fn default() -> Self {
        // Sound amplifier and both backlights on; the brightest backlight.
        Self { registers: [0x0D, 0, 0, 0, 0x43], register: None, read: false, off: false }
    }
}

impl Power {
    fn transfer(&mut self, value: u8) -> u8 {
        let Some(register) = self.register else {
            self.register = Some(usize::from(value & 7));
            self.read = value & 0x80 != 0;
            return 0;
        };
        let Some(slot) = self.registers.get_mut(register) else { return 0 };
        if self.read {
            return *slot;
        }
        *slot = match register {
            0 => {
                self.off |= value & 0x40 != 0;
                value & 0x7F
            }
            1 => *slot,
            2 | 3 => value & 3,
            _ => (*slot & 0xF8) | (value & 7),
        };
        0
    }

    fn deselect(&mut self) {
        self.register = None;
    }

    /// A register's value.
    #[must_use]
    pub fn register(&self, n: usize) -> u8 {
        self.registers.get(n).copied().unwrap_or(0)
    }
}

// ── Touch screen ────────────────────────────────────────────────────────

/// One axis of the touch calibration: the readings at two pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Axis {
    adc1: i32,
    /// The first point's pixel, plus 1.
    scr1: i32,
    adc2: i32,
    scr2: i32,
}

impl Axis {
    /// A reading games turn into `pixel`: the inverse of their
    /// conversion, nudged to undo its rounding.
    #[must_use]
    pub fn to_adc(&self, pixel: i32) -> u16 {
        let span = self.scr2 - self.scr1;
        let mut adc = self.adc1 + (pixel - (self.scr1 - 1)) * (self.adc2 - self.adc1) / span;
        let rising = self.adc2 > self.adc1;
        let step = if rising { 1 } else { -1 };
        for _ in 0..64 {
            let at = self.to_pixel(adc.clamp(0, 0xFFF) as u16);
            if at < pixel {
                adc += step;
            } else if at > pixel {
                adc -= step;
            } else {
                break;
            }
        }
        adc.clamp(0, 0xFFF) as u16
    }

    /// The pixel games compute from `adc`.
    #[must_use]
    pub fn to_pixel(&self, adc: u16) -> i32 {
        (i32::from(adc) - self.adc1) * (self.scr2 - self.scr1) / (self.adc2 - self.adc1) + self.scr1
            - 1
    }

    fn valid(&self) -> bool {
        self.scr2 > self.scr1 && self.adc2 != self.adc1
    }
}

/// The touch calibration from the firmware's user settings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Calibration {
    /// X.
    pub x: Axis,
    /// Y.
    pub y: Axis,
}

impl Calibration {
    /// ADC = pixel × 16, the generated firmware's line.
    pub const DEFAULT: Self = Self {
        x: Axis { adc1: 0, scr1: 1, adc2: 255 * 16, scr2: 256 },
        y: Axis { adc1: 0, scr1: 1, adc2: 191 * 16, scr2: 192 },
    };

    /// The calibration at `0x58`–`0x63` of `settings`, or the default
    /// when it is unusable.
    #[must_use]
    pub fn from_user_settings(settings: &[u8]) -> Self {
        if settings.len() < 0x64 {
            return Self::DEFAULT;
        }
        let adc =
            |at: usize| i32::from(u16::from_le_bytes([settings[at], settings[at + 1]]) & 0xFFF);
        let x = Axis {
            adc1: adc(0x58),
            scr1: settings[0x5C].into(),
            adc2: adc(0x5E),
            scr2: settings[0x62].into(),
        };
        let y = Axis {
            adc1: adc(0x5A),
            scr1: settings[0x5D].into(),
            adc2: adc(0x60),
            scr2: settings[0x63].into(),
        };
        if x.valid() && y.valid() { Self { x, y } } else { Self::DEFAULT }
    }
}

/// The touch screen controller and the pen.
#[derive(Clone, Debug, Default)]
pub struct Touch {
    /// Where the pen is, in the bottom screen's pixels; `None` = up.
    pub pen: Option<(u8, u8)>,
    result: u16,
    eight_bit: bool,
    /// Bytes shifted out since the last control byte.
    index: u8,
}

impl Touch {
    fn transfer(&mut self, value: u8, calibration: &Calibration) -> u8 {
        let out = match (self.index, self.eight_bit) {
            (0, false) => (self.result >> 5) as u8,
            (1, false) => (self.result << 3) as u8,
            (0, true) => (self.result >> 1) as u8,
            (1, true) => (self.result << 7) as u8,
            _ => 0,
        };
        self.index = self.index.saturating_add(1);
        if value & 0x80 != 0 {
            let pen = self.pen.map(|(x, y)| (i32::from(x), i32::from(y)));
            let reading = match (value >> 4 & 7, pen) {
                (1, Some((_, y))) => calibration.y.to_adc(y),
                (1, None) => 0xFFF,
                (5, Some((x, _))) => calibration.x.to_adc(x),
                (3, Some(_)) => 0x100,
                (4, Some(_)) => 0xF00,
                (4, None) => 0xFFF,
                (6, _) => 0x800,
                (0, _) => 0x320,
                (7, _) => 0x3A0,
                _ => 0,
            };
            self.eight_bit = value & 0x08 != 0;
            self.result = if self.eight_bit { reading >> 4 } else { reading };
            self.index = 0;
        }
        out
    }
}

nds_state::fields!(Spi { control, data, selected, power, firmware, touch });
nds_state::fields!(Power { registers, register, read, off });
nds_state::fields!(Touch { pen, result, eight_bit, index });

#[cfg(test)]
mod tests {
    use super::*;

    /// Reads a 12-bit touch channel as libnds does: the control byte,
    /// then two bytes.
    fn sample(spi: &mut Spi, channel: u8) -> u16 {
        spi.set_control(0x8A00);
        spi.transfer(0x80 | channel << 4);
        spi.transfer(0);
        let high = spi.data();
        spi.set_control(0x8200);
        spi.transfer(0);
        let low = spi.data();
        u16::from(high) << 5 | u16::from(low) >> 3
    }

    #[test]
    fn touches_land_on_their_pixel() {
        let mut spi = Spi::default();
        assert_eq!((sample(&mut spi, 5), sample(&mut spi, 1)), (0, 0xFFF));
        let calibration = Calibration::from_user_settings(spi.firmware.user_settings());
        for (x, y) in [(0u8, 0u8), (100, 50), (255, 191)] {
            spi.touch.pen = Some((x, y));
            let (ax, ay) = (sample(&mut spi, 5), sample(&mut spi, 1));
            assert_eq!(calibration.x.to_pixel(ax), i32::from(x));
            assert_eq!(calibration.y.to_pixel(ay), i32::from(y));
        }
        // An odd calibration rounds to the pixel too.
        let odd = Axis { adc1: 0x200, scr1: 21, adc2: 0xE40, scr2: 236 };
        for pixel in 0..256 {
            assert_eq!(odd.to_pixel(odd.to_adc(pixel)), pixel, "{pixel}");
        }
    }

    #[test]
    fn power_manager_registers() {
        let mut spi = Spi::default();
        spi.set_control(0x8800);
        spi.transfer(0x80);
        spi.set_control(0x8000);
        spi.transfer(0);
        assert_eq!(spi.data(), 0x0D);
        spi.set_control(0x8800);
        spi.transfer(0x00);
        spi.set_control(0x8000);
        spi.transfer(0x40);
        assert!(spi.power.off);
        assert!(!spi.transfer(0));
        spi.set_control(0xC000);
        assert!(spi.transfer(0), "the IRQ is asked for");
    }
}
