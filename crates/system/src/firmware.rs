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

/// Wifi I/O registers 146h, 148h, 14Ah, 14Ch, 120h, 122h, 154h, 144h,
/// 130h, 132h, 140h, 142h, 038h, 124h, 128h and 150h, as calibration
/// bytes 44h–63h set them.
const WIFI_REGISTERS: [u16; 16] = [
    0x0002, 0x0017, 0x0026, 0x1818, 0x0048, 0x4840, 0x0058, 0x0042, 0x0140, 0x8064, 0xE0E0, 0x2443,
    0x000E, 0x0032, 0x01F4, 0x0101,
];
/// BB[00h–68h].
const WIFI_BB: [u8; 0x69] = [
    0x6D, 0x9E, 0x40, 0x05, 0x1B, 0x6C, 0x48, 0x80, 0x38, 0x00, 0x35, 0x07, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0xB0, 0x00, 0x04, 0x01, 0xD8, 0xFF, 0xFF, 0xC7, 0xBB, 0x01, 0xB6, 0x7F,
    0x5A, 0x01, 0x3F, 0x01, 0x3F, 0x36, 0x36, 0x00, 0x78, 0x28, 0x55, 0x08, 0x28, 0x16, 0x00, 0x01,
    0x0E, 0x20, 0x02, 0x98, 0x98, 0x1F, 0x0A, 0x08, 0x04, 0x01, 0x00, 0x00, 0x00, 0xFF, 0xFF, 0xFE,
    0xFE, 0xFE, 0xFE, 0xFC, 0xFA, 0xFA, 0xF8, 0xF8, 0xF6, 0xA5, 0x12, 0x14, 0x12, 0x41, 0x23, 0x03,
    0x04, 0x70, 0x35, 0x0E, 0x16, 0x16, 0x00, 0x00, 0x06, 0x01, 0xFF, 0xFE, 0xFF, 0xFF, 0x00, 0x0E,
    0x13, 0x00, 0x00, 0x28, 0x1C, 0x00, 0x00, 0x00, 0x00,
];
/// RF[0, 4, 5, 6, 7, 8, 9, 0Ah, 0Bh, 1, 2, 3], 24 bits each.
const WIFI_RF: [u8; 36] = [
    0x07, 0xC0, 0x00, 0x03, 0x9C, 0x12, 0x28, 0x17, 0x14, 0xBA, 0xE8, 0x1A, 0x6F, 0x45, 0x1D, 0xFA,
    0xFF, 0x23, 0x30, 0x1D, 0x24, 0x01, 0x00, 0x28, 0x00, 0x00, 0x2C, 0x03, 0x9C, 0x06, 0x22, 0x00,
    0x08, 0x6F, 0xFF, 0x0D,
];
/// RF[5] and RF[6] for channels 1–14.
const WIFI_RF_CHANNELS: [u8; 6 * 14] = [
    0x28, 0x17, 0x14, 0xBA, 0xE8, 0x1A, 0x37, 0x17, 0x14, 0x46, 0x17, 0x19, 0x45, 0x17, 0x14, 0xD1,
    0x45, 0x1B, 0x54, 0x17, 0x14, 0x5D, 0x74, 0x19, 0x62, 0x17, 0x14, 0xE9, 0xA2, 0x1B, 0x71, 0x17,
    0x14, 0x74, 0xD1, 0x19, 0x80, 0x17, 0x14, 0x00, 0x00, 0x18, 0x8E, 0x17, 0x14, 0x8C, 0x2E, 0x1A,
    0x9D, 0x17, 0x14, 0x17, 0x5D, 0x18, 0xAB, 0x17, 0x14, 0xA3, 0x8B, 0x1A, 0xBA, 0x17, 0x14, 0x2F,
    0xBA, 0x18, 0xC8, 0x17, 0x14, 0xBA, 0xE8, 0x1A, 0xD7, 0x17, 0x14, 0x46, 0x17, 0x19, 0xFA, 0x17,
    0x14, 0x2F, 0xBA, 0x18,
];
/// BB[1Eh] for channels 1–14.
const WIFI_BB_CHANNELS: [u8; 14] =
    [0xB3, 0xB3, 0xB3, 0xB3, 0xB3, 0xB4, 0xB4, 0xB4, 0xB4, 0xB4, 0xB5, 0xB5, 0xB6, 0xB6];

/// Writes the wifi calibration (firmware 2Ch–163h, less its CRC) of an
/// original DS with the RF2958 chip (type 2): its length, the MAC,
/// channels 1–13, and the values the wireless driver programs the MAC,
/// the baseband (BB) and the RF chip with. A driver refuses to start on
/// a calibration without them. Reference: GBATEK "DS Firmware Wifi
/// Calibration Data" (layout); the values are those of a DS (as in
/// DeSmuME's default firmware).
fn wifi_calibration(data: &mut [u8]) {
    data[0x2C..0x2E].copy_from_slice(&0x0138u16.to_le_bytes());
    data[0x2E] = 0;
    data[0x2F] = 0;
    data[0x30..0x36].fill(0);
    data[0x36..0x3C].copy_from_slice(&MAC);
    data[0x3C..0x3E].copy_from_slice(&0x3FFEu16.to_le_bytes());
    data[0x3E..0x40].fill(0xFF);
    // RF type 2, 24-bit RF entries, 12 of them.
    data[0x40..0x44].copy_from_slice(&[0x02, 0x18, 0x0C, 0x01]);
    for (i, value) in WIFI_REGISTERS.iter().enumerate() {
        data[0x44 + i * 2..0x46 + i * 2].copy_from_slice(&value.to_le_bytes());
    }
    data[0x64..0xCD].copy_from_slice(&WIFI_BB);
    data[0xCD] = 0;
    data[0xCE..0xF2].copy_from_slice(&WIFI_RF);
    data[0xF2..0x146].copy_from_slice(&WIFI_RF_CHANNELS);
    data[0x146..0x154].copy_from_slice(&WIFI_BB_CHANNELS);
    data[0x154..0x162].fill(0x10);
    data[0x162] = 0x19;
    data[0x163..0x200].fill(0xFF);
}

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
        wifi_calibration(&mut data);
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

// The chip's command in progress. Its contents are the host's image,
// checked by fingerprint instead (see `Nds::save_state`).
nds_state::fields!(Firmware { command, step, address, write_enabled });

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
        // A DS's wifi calibration: RF type 2, 12 RF values, the BB chip ID.
        assert_eq!(read(&mut flash, 0x40, 4), [0x02, 0x18, 0x0C, 0x01]);
        assert_eq!(read(&mut flash, 0x64, 1), [0x6D]);
        assert_eq!(read(&mut flash, 0x146, 1), [0xB3]);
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
