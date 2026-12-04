//! Nintendo DS cartridge images (`.nds` files).
//!
//! A DS game card holds a 512-byte header (title, game code, where the ARM9
//! and ARM7 binaries load and start, the file system tables), the two CPU
//! binaries, their overlays, and NitroFS: a file name table (FNT) and a file
//! allocation table (FAT) over the rest of the ROM. This crate reads that
//! layout; the card protocol, KEY1 encryption and backup memory come later.
//!
//! Reference: GBATEK "DS Cartridge Header", "DS Cartridge NitroROM and
//! NitroARC File Systems".

mod crc16;
mod header;
mod nitrofs;
mod rom;

pub use crc16::{crc16, crc16_with};
pub use header::{BinaryInfo, HEADER_SIZE, Header, HeaderError, LOGO_CRC, Region};
pub use nitrofs::{FileEntry, FileSystem, FsError};
pub use rom::{Rom, RomError};
