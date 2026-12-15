//! The cartridge's backup memory: the save chip on the slot's SPI bus
//! (AUXSPICNT bit 13), an EEPROM, a FRAM or a FLASH.
//!
//! | Command | EEPROM / FRAM | FLASH |
//! |---|---|---|
//! | `0x06` / `0x04` | Write enable / disable | the same |
//! | `0x05` | Status: bit 0 busy, 1 writes enabled, 2–3 write protection (0.5K EEPROM: bits 4–7 read 1) | bit 1 writes enabled |
//! | `0x01` | Write the status (protection bits) | — |
//! | `0x03`, addr | Read on and on | the same |
//! | `0x0B`, addr | 0.5K EEPROM: read from the upper 256 bytes | Fast read: a dummy byte, then as `0x03` |
//! | `0x02`, addr | Write | Page program: bytes are ANDed in |
//! | `0x0A`, addr | 0.5K EEPROM: write to the upper 256 bytes | Page write: bytes replace the page's |
//! | `0xDB` / `0xD8`, addr | — | Erase a 256-byte page / 64 KiB sector |
//! | `0x9F` | — | The ID: `20 40 nn`, nn = 0x12 (256 KiB), 0x13 (512 KiB), 0x14 (1 MiB) |
//!
//! Addresses are big-endian: 1 byte for the 0.5K EEPROM, 2 for the 8K and
//! 64K EEPROMs and the FRAM, 3 for the 128K EEPROM and FLASH. Writes wrap
//! inside the chip's page (16, 32, 128 or 256 bytes; FRAM has none).
//!
//! A save file's size tells the chip. Without one the first command
//! decides: FLASH-only commands mean FLASH; the first read or write gives
//! the address width. Nintendo's SDK sends the command and address bytes
//! from one loop and the data from another, so the command and address
//! bytes come at a steady interval (the loop's length in cycles) and the
//! first data byte breaks it: the width is how many bytes follow the
//! command at the command's interval. Until then the chip reads as blank,
//! as a new card's would.
//!
//! Reference: GBATEK "DS Cartridge Backup".

use std::fmt;

/// The kinds and sizes of save chip.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SaveType {
    /// No chip.
    None,
    /// EEPROM, 512 bytes.
    Eeprom512,
    /// EEPROM, 8 KiB.
    Eeprom8K,
    /// EEPROM, 64 KiB.
    Eeprom64K,
    /// EEPROM, 128 KiB.
    Eeprom128K,
    /// FRAM, 32 KiB.
    Fram32K,
    /// FLASH, 256 KiB.
    Flash256K,
    /// FLASH, 512 KiB.
    Flash512K,
    /// FLASH, 1 MiB.
    Flash1M,
    /// FLASH, 8 MiB.
    Flash8M,
}

impl SaveType {
    /// Every type, smallest first.
    pub const ALL: [Self; 10] = [
        Self::None,
        Self::Eeprom512,
        Self::Eeprom8K,
        Self::Fram32K,
        Self::Eeprom64K,
        Self::Eeprom128K,
        Self::Flash256K,
        Self::Flash512K,
        Self::Flash1M,
        Self::Flash8M,
    ];

    /// The chip's size in bytes.
    #[must_use]
    pub const fn size(self) -> usize {
        match self {
            Self::None => 0,
            Self::Eeprom512 => 512,
            Self::Eeprom8K => 8 << 10,
            Self::Fram32K => 32 << 10,
            Self::Eeprom64K => 64 << 10,
            Self::Eeprom128K => 128 << 10,
            Self::Flash256K => 256 << 10,
            Self::Flash512K => 512 << 10,
            Self::Flash1M => 1 << 20,
            Self::Flash8M => 8 << 20,
        }
    }

    /// The type a save file of `size` bytes is for: the smallest chip it
    /// fits (files from other emulators may be padded).
    #[must_use]
    pub fn for_size(size: usize) -> Self {
        Self::ALL.into_iter().skip(1).find(|t| t.size() >= size).unwrap_or(Self::Flash8M)
    }

    /// A FLASH chip.
    #[must_use]
    pub const fn is_flash(self) -> bool {
        matches!(self, Self::Flash256K | Self::Flash512K | Self::Flash1M | Self::Flash8M)
    }

    fn address_bytes(self) -> u32 {
        match self {
            Self::None => 0,
            Self::Eeprom512 => 1,
            Self::Eeprom8K | Self::Eeprom64K | Self::Fram32K => 2,
            _ => 3,
        }
    }

    /// The span writes wrap in.
    fn page(self) -> u32 {
        match self {
            Self::Eeprom512 => 16,
            Self::Eeprom8K => 32,
            Self::Eeprom64K => 128,
            Self::Fram32K => 32 << 10,
            _ => 256,
        }
    }

    /// The name used by `--save-type` and the debugger.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Eeprom512 => "eeprom-512",
            Self::Eeprom8K => "eeprom-8k",
            Self::Eeprom64K => "eeprom-64k",
            Self::Eeprom128K => "eeprom-128k",
            Self::Fram32K => "fram-32k",
            Self::Flash256K => "flash-256k",
            Self::Flash512K => "flash-512k",
            Self::Flash1M => "flash-1m",
            Self::Flash8M => "flash-8m",
        }
    }

    /// The type named `name` (see [`SaveType::name`]).
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|t| t.name().eq_ignore_ascii_case(name))
    }
}

impl fmt::Display for SaveType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// The first transfer of a chip whose type is not known yet: each byte
/// and when it was sent.
#[derive(Clone, Debug, Default)]
struct Detection {
    bytes: Vec<u8>,
    times: Vec<u64>,
}

impl Detection {
    /// The bytes after the command sent at the command's interval.
    fn address_bytes(&self) -> u32 {
        let gaps: Vec<u64> = self.times.windows(2).map(|w| w[1].wrapping_sub(w[0])).collect();
        let Some(&first) = gaps.first() else { return 0 };
        gaps.iter().take_while(|&&gap| gap == first).count() as u32
    }
}

/// The save chip.
#[derive(Clone)]
pub struct Backup {
    /// `None` while detecting.
    save_type: Option<SaveType>,
    data: Vec<u8>,
    command: u8,
    /// Bytes of the transfer so far, the command included.
    step: u32,
    address: u32,
    write_enabled: bool,
    status: u8,
    detection: Detection,
    /// Set when the contents changed; the host clears it once saved.
    pub dirty: bool,
    /// Counts changes to the contents, so a host can wait for a save to
    /// finish before writing it out.
    pub changes: u64,
}

impl fmt::Debug for Backup {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Backup").field("save_type", &self.save_type).finish_non_exhaustive()
    }
}

impl Default for Backup {
    fn default() -> Self {
        Self::new(Some(SaveType::None))
    }
}

impl Backup {
    /// A blank chip of `save_type` (`None`: detect it from the game's first
    /// command).
    #[must_use]
    pub fn new(save_type: Option<SaveType>) -> Self {
        let mut backup = Self {
            save_type: None,
            data: Vec::new(),
            command: 0,
            step: 0,
            address: 0,
            write_enabled: false,
            status: 0,
            detection: Detection::default(),
            dirty: false,
            changes: 0,
        };
        if let Some(save_type) = save_type {
            backup.set_type(save_type);
        }
        backup
    }

    /// A chip holding a save file, of the type its size gives (or
    /// `save_type`); the file is padded with `0xFF` or cut to the chip.
    #[must_use]
    pub fn with_data(mut data: Vec<u8>, save_type: Option<SaveType>) -> Self {
        let save_type = save_type.unwrap_or_else(|| SaveType::for_size(data.len()));
        data.resize(save_type.size(), 0xFF);
        let mut backup = Self::new(Some(save_type));
        backup.data = data;
        backup
    }

    fn set_type(&mut self, save_type: SaveType) {
        self.save_type = Some(save_type);
        self.data.resize(save_type.size(), 0xFF);
        self.status = if save_type == SaveType::Eeprom512 { 0xF0 } else { 0 };
    }

    /// The chip's type; `None` while it is being detected.
    #[must_use]
    pub fn save_type(&self) -> Option<SaveType> {
        self.save_type
    }

    /// The chip's contents (empty while detecting or without a chip).
    #[must_use]
    pub fn data(&self) -> &[u8] {
        &self.data
    }

    /// The contents, to change from a debugger.
    pub fn data_mut(&mut self) -> &mut [u8] {
        &mut self.data
    }

    /// Whether the type is still being detected.
    #[must_use]
    pub fn detecting(&self) -> bool {
        self.save_type.is_none()
    }

    // ── Transfers ───────────────────────────────────────────────────────

    /// Exchanges a byte with the selected chip at time `now` (used only
    /// while detecting).
    pub fn transfer(&mut self, value: u8, now: u64) -> u8 {
        let Some(save_type) = self.save_type else { return self.detect(value, now) };
        if save_type == SaveType::None {
            return 0xFF;
        }
        if self.step == 0 {
            self.command = value;
            self.step = 1;
            self.address = 0;
            match value {
                0x06 => self.write_enabled = true,
                0x04 => self.write_enabled = false,
                _ => {}
            }
            return 0xFF;
        }
        let flash = save_type.is_flash();
        match self.command {
            0x05 => self.status | u8::from(self.write_enabled) << 1,
            0x01 if !flash => {
                if self.step == 1 {
                    self.status = (self.status & 0xF0) | (value & 0x0C);
                }
                self.step += 1;
                0xFF
            }
            0x9F if flash => {
                let size = match save_type {
                    SaveType::Flash256K => 0x12,
                    SaveType::Flash512K => 0x13,
                    _ => 0x14,
                };
                let id = [0x20, 0x40, size].get(self.step as usize - 1).copied().unwrap_or(0xFF);
                self.step += 1;
                id
            }
            0x03 | 0x0B | 0x02 | 0x0A | 0xDB | 0xD8 => self.addressed(save_type, value),
            _ => 0xFF,
        }
    }

    fn addressed(&mut self, save_type: SaveType, value: u8) -> u8 {
        let width = save_type.address_bytes();
        if self.step <= width {
            self.address = self.address << 8 | u32::from(value);
            self.step += 1;
            if self.step > width {
                self.address_done(save_type);
            }
            return 0xFF;
        }
        let mask = self.data.len() as u32 - 1;
        let flash = save_type.is_flash();
        match self.command {
            0x0B if flash && self.step == width + 1 => {
                // Fast read: a dummy byte first.
                self.step += 1;
                0xFF
            }
            0x03 | 0x0B => {
                let byte = self.data[(self.address & mask) as usize];
                self.address = self.address.wrapping_add(1);
                byte
            }
            0x02 | 0x0A => {
                if self.write_enabled {
                    let at = (self.address & mask) as usize;
                    let page_write = self.command == 0x0A || !flash;
                    self.data[at] = if page_write { value } else { self.data[at] & value };
                    let page = save_type.page();
                    self.address = (self.address & !(page - 1)) | (self.address + 1) & (page - 1);
                    self.dirty = true;
                    self.changes += 1;
                }
                0xFF
            }
            _ => 0xFF,
        }
    }

    fn address_done(&mut self, save_type: SaveType) {
        if save_type == SaveType::Eeprom512 {
            // The command's bit 3 is address bit 8.
            if matches!(self.command, 0x0A | 0x0B) {
                self.address |= 0x100;
            }
            return;
        }
        if !save_type.is_flash() || !self.write_enabled {
            return;
        }
        let size = match self.command {
            0xDB => 0x100,
            0xD8 => 0x1_0000,
            _ => return,
        };
        let mask = self.data.len() - 1;
        let at = self.address as usize & mask & !(size - 1);
        let end = (at + size).min(self.data.len());
        self.data[at..end].fill(0xFF);
        self.dirty = true;
        self.changes += 1;
    }

    /// The chip select went high: the command ends, and a write or erase
    /// clears the write enable.
    pub fn deselect(&mut self) {
        let Some(save_type) = self.save_type else {
            self.finish_detection();
            return;
        };
        let width = save_type.address_bytes();
        if self.step > width && matches!(self.command, 0x02 | 0x0A | 0xDB | 0xD8) {
            self.write_enabled = false;
        }
        self.step = 0;
        self.command = 0;
    }

    // ── Detection ───────────────────────────────────────────────────────

    fn detect(&mut self, value: u8, now: u64) -> u8 {
        let d = &mut self.detection;
        d.bytes.push(value);
        d.times.push(now);
        match d.bytes[0] {
            // FLASH-only commands.
            0x0A | 0xDB | 0xD8 | 0x9F => {
                // Settled on the command byte itself, which answers 0xFF.
                self.settle(SaveType::Flash512K);
                0xFF
            }
            // Present, not busy, writes disabled.
            0x05 => 0,
            _ => 0xFF,
        }
    }

    fn finish_detection(&mut self) {
        let detection = std::mem::take(&mut self.detection);
        let Some(&command) = detection.bytes.first() else { return };
        match command {
            // The SDK enables writes before it knows the chip.
            0x06 => self.write_enabled = true,
            0x04 => self.write_enabled = false,
            _ => {}
        }
        if !matches!(command, 0x03 | 0x02 | 0x0B) {
            return;
        }
        let width = detection.address_bytes().clamp(1, 3);
        let save_type = match width {
            1 => SaveType::Eeprom512,
            2 => SaveType::Eeprom64K,
            _ => SaveType::Flash512K,
        };
        self.detection = detection;
        self.settle(save_type);
        self.deselect();
    }

    /// Settles on `save_type` and replays the bytes sent so far.
    fn settle(&mut self, save_type: SaveType) {
        let bytes = std::mem::take(&mut self.detection).bytes;
        self.set_type(save_type);
        self.step = 0;
        for byte in bytes {
            self.transfer(byte, 0);
        }
    }
}

nds_state::fields!(Detection { bytes, times });

/// The chip's type, contents and command in progress. A load that changes
/// the contents marks them [dirty](Backup::dirty), so the host writes the
/// loaded save to its file.
impl nds_state::State for Backup {
    fn save(&self, w: &mut nds_state::Writer) {
        let save_type = self
            .save_type
            .map_or(u8::MAX, |t| SaveType::ALL.iter().position(|&a| a == t).expect("listed") as u8);
        save_type.save(w);
        self.data.as_slice().save(w);
        (self.command, self.step, self.address, self.write_enabled).save(w);
        self.status.save(w);
        self.detection.save(w);
    }

    fn load(&mut self, r: &mut nds_state::Reader<'_>) -> Result<(), nds_state::Error> {
        let mut save_type = 0u8;
        save_type.load(r)?;
        self.save_type = match save_type {
            u8::MAX => None,
            n => Some(
                *SaveType::ALL
                    .get(usize::from(n))
                    .ok_or_else(|| nds_state::Error::invalid(format!("no save type {n}")))?,
            ),
        };
        let len = r.length()?;
        let data = r.bytes(len)?;
        if data != self.data.as_slice() {
            self.data = data.to_vec();
            self.dirty = true;
            self.changes += 1;
        }
        let mut command = (self.command, self.step, self.address, self.write_enabled);
        command.load(r)?;
        (self.command, self.step, self.address, self.write_enabled) = command;
        self.status.load(r)?;
        self.detection.load(r)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Sends a command and its address bytes from one loop (every 10
    /// cycles) and data from another (every 12, later), then deselects;
    /// returns the bytes read.
    fn command(chip: &mut Backup, bytes: &[u8], data: &[u8]) -> Vec<u8> {
        for (k, &byte) in bytes.iter().enumerate() {
            chip.transfer(byte, 100 + 10 * k as u64);
        }
        let out = data
            .iter()
            .enumerate()
            .map(|(k, &byte)| chip.transfer(byte, 500 + 12 * k as u64))
            .collect();
        chip.deselect();
        out
    }

    #[test]
    fn eeprom_reads_and_writes() {
        let mut chip = Backup::new(Some(SaveType::Eeprom64K));
        command(&mut chip, &[0x02, 0x01, 0x00], &[1, 2]);
        assert!(!chip.dirty, "writes need the write enable");
        command(&mut chip, &[0x06], &[]);
        assert_eq!(command(&mut chip, &[0x05], &[0]), [0x02]);
        // A write wraps in its 128-byte page.
        command(&mut chip, &[0x02, 0x01, 0x7F], &[1, 2]);
        assert_eq!(command(&mut chip, &[0x03, 0x01, 0x7F], &[0, 0]), [1, 0xFF]);
        assert_eq!(command(&mut chip, &[0x03, 0x01, 0x00], &[0]), [2]);
        assert!(chip.dirty);
        assert_eq!(command(&mut chip, &[0x05], &[0]), [0], "the write cleared the enable");
    }

    #[test]
    fn small_eeprom_uses_the_command_for_bit_8() {
        let mut chip = Backup::new(Some(SaveType::Eeprom512));
        command(&mut chip, &[0x06], &[]);
        command(&mut chip, &[0x0A, 0x10], &[0x55]);
        assert_eq!(chip.data()[0x110], 0x55);
        assert_eq!(command(&mut chip, &[0x0B, 0x10], &[0]), [0x55]);
        assert_eq!(command(&mut chip, &[0x03, 0x10], &[0]), [0xFF]);
        assert_eq!(command(&mut chip, &[0x05], &[0]), [0xF0]);
    }

    #[test]
    fn flash_programs_and_erases() {
        let mut chip = Backup::new(Some(SaveType::Flash256K));
        assert_eq!(command(&mut chip, &[0x9F], &[0, 0, 0]), [0x20, 0x40, 0x12]);
        command(&mut chip, &[0x06], &[]);
        command(&mut chip, &[0x0A, 0x00, 0x10, 0x00], &[0x0F, 0xF0]);
        command(&mut chip, &[0x06], &[]);
        command(&mut chip, &[0x02, 0x00, 0x10, 0x00], &[0x3C]);
        assert_eq!(command(&mut chip, &[0x03, 0x00, 0x10, 0x00], &[0, 0]), [0x0C, 0xF0]);
        assert_eq!(command(&mut chip, &[0x0B, 0x00, 0x10, 0x01], &[0, 0]), [0xFF, 0xF0]);
        command(&mut chip, &[0x06], &[]);
        command(&mut chip, &[0xDB, 0x00, 0x10, 0x80], &[]);
        assert_eq!(command(&mut chip, &[0x03, 0x00, 0x10, 0x00], &[0]), [0xFF]);
    }

    #[test]
    fn detects_the_type_from_the_first_command() {
        for (address, expected) in [
            (&[0x10][..], SaveType::Eeprom512),
            (&[0x00, 0x10][..], SaveType::Eeprom64K),
            (&[0x00, 0x00, 0x10][..], SaveType::Flash512K),
        ] {
            let mut chip = Backup::new(None);
            assert!(chip.detecting());
            assert_eq!(command(&mut chip, &[0x05], &[0]), [0]);
            assert!(chip.detecting(), "a status read decides nothing");
            let mut read = vec![0x03];
            read.extend_from_slice(address);
            assert_eq!(command(&mut chip, &read, &[0, 0, 0, 0]), [0xFF; 4]);
            assert_eq!(chip.save_type(), Some(expected));
        }
        // A write enable before the first write still counts.
        let mut chip = Backup::new(None);
        command(&mut chip, &[0x06], &[]);
        command(&mut chip, &[0x02, 0x00, 0x20], &[7]);
        assert_eq!((chip.save_type(), chip.data()[0x20]), (Some(SaveType::Eeprom64K), 7));
        let mut chip = Backup::new(None);
        assert_eq!(command(&mut chip, &[0x9F], &[0, 0, 0]), [0x20, 0x40, 0x13]);
        assert_eq!(chip.save_type(), Some(SaveType::Flash512K));
    }

    #[test]
    fn save_files_choose_the_chip() {
        assert_eq!(SaveType::for_size(8192), SaveType::Eeprom8K);
        assert_eq!(SaveType::for_size(8192 + 122), SaveType::Fram32K);
        let chip = Backup::with_data(vec![1; 512], None);
        assert_eq!((chip.save_type(), chip.data().len()), (Some(SaveType::Eeprom512), 512));
        assert_eq!(SaveType::from_name("FLASH-512K"), Some(SaveType::Flash512K));
    }
}
