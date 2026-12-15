//! The DS cartridge slot: the ROM transfer protocol as a game sees it after
//! boot (KEY2 mode; the hardware's encryption is transparent here).
//!
//! | Address | Register |
//! |---|---|
//! | `0x0400_01A0` | AUXSPICNT: bits 0–1 baud rate, 6 hold the chip select, 7 busy, 13 SPI mode (the backup chip, see [`Backup`]), 14 transfer-done IRQ enable, 15 slot enable |
//! | `0x0400_01A2` | AUXSPIDATA: exchanges a byte with the backup chip (with bits 13 and 15 set); without the hold bit the chip is deselected after it |
//! | `0x0400_01A4` | ROMCTRL: bits 24–26 block size (0 none, 1–6 0x100 << n, 7 four bytes), bit 23 data word ready, bit 31 busy/start |
//! | `0x0400_01A8` | The 8-byte command, first byte first |
//! | `0x0410_0010` | Data out, 32 bits per read |
//!
//! Commands: `B7 aa aa aa aa 00 00 00` reads from address `aaaaaaaa` (reads
//! stay inside a 4 KiB page; the secure area below 0x8000 reads from
//! 0x8000 + (address & 0x1FF)); `B8` returns the chip ID. Anything else
//! returns 0xFF bytes.
//!
//! Words take the card's time: each byte 5 or 8 cycles of the 33 MHz bus
//! (ROMCTRL bit 27), the first word after the 8 command bytes and gap 1
//! (bits 0–12), and each 0x200-byte block after the first gap 2 (bits
//! 16–21) more. Games load at the speed they do on a DS, which some depend
//! on (a load spread over the frames it takes there).
//!
//! Reference: GBATEK "DS Cartridge Protocol", "DS Cartridge I/O Ports".

use crate::backup::Backup;

/// The slot and the inserted card.
#[derive(Clone, Debug, Default)]
pub struct Slot {
    rom: Vec<u8>,
    /// The card's save chip.
    pub backup: Backup,
    /// AUXSPICNT.
    pub spi_control: u16,
    /// AUXSPIDATA: the byte last received.
    pub spi_data: u8,
    /// ROMCTRL.
    pub rom_control: u32,
    /// The command bytes.
    pub command: [u8; 8],
    /// The transfer in progress.
    command_kind: Command,
    address: u32,
    remaining: u32,
    /// Bytes read so far in the transfer.
    transferred: u32,
    /// The image's fingerprint, once a save state asked for it.
    rom_fingerprint: std::sync::OnceLock<u64>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Command {
    #[default]
    None,
    Read,
    ChipId,
    Dummy,
}

/// ROMCTRL bit 23: a data word is ready.
const READY: u32 = 1 << 23;
/// ROMCTRL bit 31: a transfer is running.
const BUSY: u32 = 1 << 31;

impl Slot {
    /// Inserts a card image (empty: no card).
    pub fn insert(&mut self, rom: Vec<u8>) {
        self.rom = rom;
        self.rom_fingerprint = std::sync::OnceLock::new();
    }

    /// The inserted card's [fingerprint](nds_state::fingerprint), which
    /// save states hold instead of the image.
    #[must_use]
    pub fn rom_fingerprint(&self) -> u64 {
        *self.rom_fingerprint.get_or_init(|| nds_state::fingerprint(&self.rom))
    }

    /// The inserted card's image (empty: no card).
    #[must_use]
    pub fn rom(&self) -> &[u8] {
        &self.rom
    }

    /// The chip ID: the Macronix-style ID real cards return, with the size
    /// in MiB − 1 in byte 1.
    #[must_use]
    pub fn chip_id(&self) -> u32 {
        if self.rom.is_empty() {
            return 0xFFFF_FFFF;
        }
        let mib = (self.rom.len().div_ceil(1 << 20)).max(1) as u32;
        0xC2 | (mib - 1).min(0xFF) << 8
    }

    /// Writes AUXSPICNT. Leaving SPI mode deselects the chip.
    pub fn set_spi_control(&mut self, value: u16) {
        let control = value & 0xE043;
        if self.spi_control & 0x2000 != 0 && control & 0x2000 == 0 {
            self.backup.deselect();
        }
        self.spi_control = control;
    }

    /// Writes AUXSPIDATA at time `now`: exchanges a byte with the save
    /// chip when the slot is in SPI mode.
    pub fn spi_transfer(&mut self, value: u8, now: u64) {
        if self.spi_control & 0xA000 != 0xA000 {
            return;
        }
        self.spi_data = self.backup.transfer(value, now);
        if self.spi_control & 0x40 == 0 {
            self.backup.deselect();
        }
    }

    /// Writes ROMCTRL; a set bit 31 starts the command. Returns when the
    /// first word will be ready (call [`Slot::word_ready`] then), in
    /// cycles of the 66 MHz clock, for a command that reads data.
    pub fn set_rom_control(&mut self, value: u32) -> Option<u64> {
        self.rom_control = (self.rom_control & READY) | (value & !READY);
        if value & BUSY == 0 {
            return None;
        }
        let blocks = (value >> 24) & 7;
        self.remaining = match blocks {
            0 => 0,
            7 => 4,
            n => 0x100 << n,
        };
        let c = &self.command;
        self.command_kind = match c[0] {
            0xB7 => Command::Read,
            0xB8 => Command::ChipId,
            _ => Command::Dummy,
        };
        self.address = u32::from_be_bytes([c[1], c[2], c[3], c[4]]);
        if self.command_kind == Command::Read && self.address < 0x8000 {
            self.address = 0x8000 + (self.address & 0x1FF);
        }
        self.transferred = 0;
        self.rom_control &= !READY;
        if self.remaining == 0 {
            self.rom_control &= !BUSY;
            return None;
        }
        let gap1 = u64::from(self.rom_control & 0x1FFF);
        Some(self.byte_cycles() * (8 + gap1 + 4))
    }

    /// Cycles (66 MHz) per byte on the card bus.
    fn byte_cycles(&self) -> u64 {
        if self.rom_control & (1 << 27) != 0 { 16 } else { 10 }
    }

    /// The next word of the transfer is ready.
    pub fn word_ready(&mut self) {
        if self.remaining != 0 {
            self.rom_control |= READY;
        }
    }

    /// When the next word will be ready after one is read, in 66 MHz
    /// cycles: four bytes, and gap 2 at a 0x200-byte block's start.
    #[must_use]
    pub fn word_delay(&self) -> u64 {
        let gap2 = if self.transferred % 0x200 == 0 {
            u64::from(self.rom_control >> 16 & 0x3F)
        } else {
            0
        };
        self.byte_cycles() * (4 + gap2)
    }

    /// Whether a word is waiting to be read.
    #[must_use]
    pub fn data_ready(&self) -> bool {
        self.rom_control & READY != 0
    }

    /// Reads the data port. Returns the word and whether the transfer just
    /// finished (for the IRQ).
    pub fn read_data(&mut self) -> (u32, bool) {
        if self.remaining == 0 {
            return (0xFFFF_FFFF, false);
        }
        let value = match self.command_kind {
            Command::Read => {
                let bytes: [u8; 4] = std::array::from_fn(|i| {
                    let offset = (self.address & 0xFFF).wrapping_add(i as u32) & 0xFFF;
                    let at = (self.address & !0xFFF) | offset;
                    self.rom.get(at as usize).copied().unwrap_or(0xFF)
                });
                self.address = (self.address & !0xFFF) | ((self.address + 4) & 0xFFF);
                u32::from_le_bytes(bytes)
            }
            Command::ChipId => self.chip_id(),
            Command::None | Command::Dummy => 0xFFFF_FFFF,
        };
        self.remaining -= 4;
        self.transferred += 4;
        self.rom_control &= !READY;
        if self.remaining == 0 {
            self.rom_control &= !BUSY;
            return (value, true);
        }
        (value, false)
    }
}

nds_state::unit_enum!(Command { Command::None, Command::Read, Command::ChipId, Command::Dummy });
// The card's image is the host's, checked by fingerprint instead (see
// `Nds::save_state`).
nds_state::fields!(Slot {
    backup,
    spi_control,
    spi_data,
    rom_control,
    command,
    command_kind,
    address,
    remaining,
    transferred,
});

#[cfg(test)]
mod tests {
    use super::Slot;

    #[test]
    fn reads_rom_data_with_b7() {
        let mut slot = Slot::default();
        slot.insert((0..0x10000u32).map(|i| i as u8).collect());
        slot.command = [0xB7, 0, 0, 0x90, 0x00, 0, 0, 0];
        // 0x200 bytes at 6.7 MHz, gap 1 of 0x10 ticks, gap 2 of 0x18.
        let first = slot.set_rom_control(0x8100_0000 | (1 << 24) | 0x18 << 16 | 0x10);
        assert_eq!(first, Some(10 * (8 + 0x10 + 4)), "command, gap 1 and the first word");
        assert!(!slot.data_ready(), "the card takes its time");
        slot.word_ready();
        assert!(slot.data_ready());
        assert_eq!(slot.read_data(), (0x0302_0100, false));
        assert!(!slot.data_ready());
        assert_eq!(slot.word_delay(), 40, "four bytes, no gap inside a block");
        for _ in 1..127 {
            slot.word_ready();
            slot.read_data();
        }
        assert_eq!(slot.read_data(), (0xFFFE_FDFC, true));
        assert!(!slot.data_ready());
        assert_eq!(slot.rom_control & (1 << 31), 0);
    }

    #[test]
    fn chip_id() {
        let mut slot = Slot::default();
        slot.insert(vec![0; 3 << 20]);
        slot.command = [0xB8, 0, 0, 0, 0, 0, 0, 0];
        assert_eq!(slot.set_rom_control(0x8F00_0000), Some(16 * 12), "4.2 MHz");
        slot.word_ready();
        assert_eq!(slot.read_data(), (0x02C2, true));
    }
}
