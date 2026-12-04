//! The 256 KiB serial flash holding the firmware, the wifi calibration and
//! the user settings (SPI device 1).
//!
//! | Command | Meaning |
//! |---|---|
//! | `0x06` / `0x04` | Write enable / disable |
//! | `0x05` | Read the status register (bit 1: writes enabled) |
//! | `0x9F` | Read the chip ID (`20 40 12`: ST M45PE20) |
//! | `0x03`, addr | Read, from a 3-byte big-endian address, on and on |
//! | `0x0B`, addr, dummy | Fast read |
//! | `0x0A`, addr | Page write: bytes replace the page's, wrapping in the page |
//! | `0x02`, addr | Page program: bytes are ANDed in |
//! | `0xDB`, addr / `0xD8`, addr | Erase a 256-byte page / 64 KiB sector to `0xFF` |
//!
//! Without a dump, [`Firmware::generated`] builds an image with a valid
//! header, a MAC address, wifi calibration lengths and CRCs, and two
//! copies of the user settings ([`user_settings`]) with their CRCs:
//! enough for direct boot and for games that read the settings or the MAC
//! over SPI. It holds no code, so it cannot boot the firmware's menu.
//!
//! Reference: GBATEK "DS Firmware Serial Flash Memory", "DS Firmware
//! Header", "DS Firmware User Settings".

use nds_cart::crc16_with;

/// The flash's size.
pub const FIRMWARE_SIZE: usize = 0x4_0000;
/// Where the generated image keeps its two user settings copies.
const USER_SETTINGS: usize = 0x3_FE00;
/// The generated image's MAC address (Nintendo's `00:09:BF` prefix).
pub const MAC: [u8; 6] = [0x00, 0x09, 0xBF, 0x12, 0x34, 0x56];

/// The firmware flash chip.
#[derive(Clone)]
pub struct Firmware {
    data: Box<[u8]>,
    command: u8,
    /// Bytes of the transfer so far, the command included.
    step: u32,
    address: u32,
    write_enabled: bool,
    /// Set when a program or erase changed the image.
    pub dirty: bool,
}

impl std::fmt::Debug for Firmware {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Firmware").field("command", &self.command).finish_non_exhaustive()
    }
}

impl Default for Firmware {
    fn default() -> Self {
        Self::generated()
    }
}

impl Firmware {
    /// A firmware image from a dump (padded or cut to 256 KiB).
    #[must_use]
    pub fn from_image(mut data: Vec<u8>) -> Self {
        data.resize(FIRMWARE_SIZE, 0xFF);
        Self {
            data: data.into_boxed_slice(),
            command: 0,
            step: 0,
            address: 0,
            write_enabled: false,
            dirty: false,
        }
    }

    /// The generated image (see the module docs).
    #[must_use]
    pub fn generated() -> Self {
        let mut data = vec![0u8; FIRMWARE_SIZE];
        data[..0x200].fill(0xFF);
        // Header: the "MAC" marker, a DS Lite, the user settings' place
        // in 8-byte units.
        data[0x08..0x0B].copy_from_slice(b"MAC");
        data[0x0B] = 0x68;
        data[0x1D] = 0x20;
        data[0x20..0x22].copy_from_slice(&((USER_SETTINGS / 8) as u16).to_le_bytes());
        // Wifi calibration: its length, version, MAC and channels 1–13,
        // with the CRC over them (started at 0).
        data[0x2C..0x2E].copy_from_slice(&0x0138u16.to_le_bytes());
        data[0x2F] = 0x05;
        data[0x30..0x36].fill(0xFF);
        data[0x36..0x3C].copy_from_slice(&MAC);
        data[0x3C..0x3E].copy_from_slice(&0x3FFEu16.to_le_bytes());
        data[0x3E..0x40].fill(0xFF);
        data[0x40] = 0x03;
        let crc = crc16_with(0, &data[0x2C..0x2C + 0x138]);
        data[0x2A..0x2C].copy_from_slice(&crc.to_le_bytes());
        // No access points configured.
        for ap in 0..3 {
            data[0x3_FA00 + ap * 0x100 + 0xE7] = 0xFF;
        }
        let settings = user_settings();
        for copy in 0..2usize {
            let at = USER_SETTINGS + copy * 0x100;
            data[at..at + 0x70].copy_from_slice(&settings);
            data[at + 0x70..at + 0x72].copy_from_slice(&(copy as u16).to_le_bytes());
            data[at + 0x72..at + 0x74]
                .copy_from_slice(&crc16_with(0xFFFF, &settings).to_le_bytes());
            data[at + 0x74..at + 0x100].fill(0xFF);
        }
        Self::from_image(data)
    }

    /// The image.
    #[must_use]
    pub fn data(&self) -> &[u8] {
        &self.data
    }

    /// The MAC address.
    #[must_use]
    pub fn mac(&self) -> [u8; 6] {
        self.data[0x36..0x3C].try_into().unwrap_or(MAC)
    }

    /// The user settings in use (`0x70` bytes): of the two copies, the one
    /// with a valid CRC and the newer count.
    #[must_use]
    pub fn user_settings(&self) -> &[u8] {
        let place = usize::from(u16::from_le_bytes([self.data[0x20], self.data[0x21]])) * 8;
        let place =
            if (0x200..=FIRMWARE_SIZE - 0x200).contains(&place) { place } else { USER_SETTINGS };
        let copy = |n: usize| {
            let at = place + n * 0x100;
            let block = &self.data[at..at + 0x100];
            let count = u16::from_le_bytes([block[0x70], block[0x71]]) & 0x7F;
            let crc = u16::from_le_bytes([block[0x72], block[0x73]]);
            (crc16_with(0xFFFF, &block[..0x70]) == crc).then_some((count, at))
        };
        let at = match (copy(0), copy(1)) {
            (Some((a, first)), Some((b, second))) => {
                if b == (a + 1) & 0x7F {
                    second
                } else {
                    first
                }
            }
            (Some((_, at)), None) | (None, Some((_, at))) => at,
            (None, None) => place,
        };
        &self.data[at..at + 0x70]
    }

    /// Exchanges a byte with the chip, selected.
    pub fn transfer(&mut self, value: u8) -> u8 {
        if self.step == 0 {
            self.command = value;
            self.step = 1;
            match value {
                0x06 => self.write_enabled = true,
                0x04 => self.write_enabled = false,
                _ => {}
            }
            return 0;
        }
        match self.command {
            0x05 => u8::from(self.write_enabled) << 1,
            0x9F => {
                let id = [0x20, 0x40, 0x12];
                let byte = id.get(self.step as usize - 1).copied().unwrap_or(0);
                self.step += 1;
                byte
            }
            0x03 | 0x0B | 0x0A | 0x02 | 0xDB | 0xD8 if self.step <= 3 => {
                self.address = (self.address << 8 | u32::from(value)) & (FIRMWARE_SIZE as u32 - 1);
                self.step += 1;
                if self.step == 4 {
                    self.erase();
                }
                0
            }
            0x0B if self.step == 4 => {
                self.step += 1;
                0
            }
            0x03 | 0x0B => {
                let byte = self.data[self.address as usize];
                self.address = (self.address + 1) & (FIRMWARE_SIZE as u32 - 1);
                byte
            }
            0x0A | 0x02 => {
                if self.write_enabled {
                    let at = self.address as usize;
                    self.data[at] =
                        if self.command == 0x0A { value } else { self.data[at] & value };
                    self.address = (self.address & !0xFF) | ((self.address + 1) & 0xFF);
                    self.dirty = true;
                }
                0
            }
            _ => 0,
        }
    }

    fn erase(&mut self) {
        if !self.write_enabled {
            return;
        }
        let size = match self.command {
            0xDB => 0x100,
            0xD8 => 0x1_0000,
            _ => return,
        };
        let at = self.address as usize & !(size - 1);
        self.data[at..at + size].fill(0xFF);
        self.dirty = true;
    }

    /// The chip select went low: the command ends, and a program or erase
    /// clears the write enable.
    pub fn deselect(&mut self) {
        if self.step >= 4 && matches!(self.command, 0x0A | 0x02 | 0xDB | 0xD8) {
            self.write_enabled = false;
        }
        self.step = 0;
        self.command = 0;
        self.address = 0;
    }
}

/// Default firmware user settings: version 5, nickname "NDS", birthday
/// 1 January, English, touch calibration points at (31, 31) and (223, 159)
/// on the line ADC = pixel × 16.
#[must_use]
pub fn user_settings() -> [u8; 0x70] {
    let mut s = [0u8; 0x70];
    s[0x00] = 5;
    s[0x02] = 11; // favourite colour
    s[0x03] = 1; // birth month
    s[0x04] = 1; // birth day
    for (i, c) in "NDS".encode_utf16().enumerate() {
        s[0x06 + i * 2..0x08 + i * 2].copy_from_slice(&c.to_le_bytes());
    }
    s[0x1A] = 3; // nickname length
    for (offset, (x, y)) in [(0x58, (31u16, 31u16)), (0x5E, (223, 159))] {
        s[offset..offset + 2].copy_from_slice(&(x * 16).to_le_bytes());
        s[offset + 2..offset + 4].copy_from_slice(&(y * 16).to_le_bytes());
        s[offset + 4] = (x + 1) as u8;
        s[offset + 5] = (y + 1) as u8;
    }
    s[0x64..0x66].copy_from_slice(&(0xFC01u16).to_le_bytes()); // English
    s[0x66] = 26; // year (2026)
    s[0x6C..0x70].fill(0xFF);
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(flash: &mut Firmware, address: u32, length: usize) -> Vec<u8> {
        for byte in [0x03, (address >> 16) as u8, (address >> 8) as u8, address as u8] {
            flash.transfer(byte);
        }
        let data = (0..length).map(|_| flash.transfer(0)).collect();
        flash.deselect();
        data
    }

    #[test]
    fn the_generated_image_checks_out() {
        let mut flash = Firmware::generated();
        assert_eq!(flash.user_settings(), &user_settings()[..]);
        assert_eq!(read(&mut flash, 0x36, 6), MAC);
        assert_eq!(read(&mut flash, 0x3_FE00, 2), [5, 0]);
        let crc = u16::from_le_bytes([flash.data[0x2A], flash.data[0x2B]]);
        assert_eq!(crc16_with(0, &flash.data[0x2C..0x2C + 0x138]), crc);
        flash.transfer(0x9F);
        assert_eq!([flash.transfer(0), flash.transfer(0), flash.transfer(0)], [0x20, 0x40, 0x12]);
        flash.deselect();
    }

    #[test]
    fn writes_need_the_write_enable() {
        let mut flash = Firmware::generated();
        let page_write = |flash: &mut Firmware, bytes: &[u8]| {
            for byte in [0x0A, 0x03, 0xFF, 0x00].iter().chain(bytes) {
                flash.transfer(*byte);
            }
            flash.deselect();
        };
        page_write(&mut flash, &[1, 2]);
        assert_eq!(read(&mut flash, 0x3_FF00, 2), [5, 0]);
        flash.transfer(0x06);
        flash.deselect();
        flash.transfer(0x05);
        assert_eq!(flash.transfer(0), 2);
        flash.deselect();
        page_write(&mut flash, &[1, 2]);
        assert_eq!(read(&mut flash, 0x3_FF00, 2), [1, 2]);
        assert!(flash.dirty);
        // The second copy's CRC is now wrong: the first is used.
        assert_eq!(flash.user_settings(), &user_settings()[..]);
    }
}
