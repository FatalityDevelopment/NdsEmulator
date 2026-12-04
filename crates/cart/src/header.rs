//! The 512-byte cartridge header at ROM offset 0.
//!
//! | Offset | Size | Field |
//! |---|---|---|
//! | `0x000` | 12 | Game title, uppercase ASCII, zero padded |
//! | `0x00C` | 4 | Game code (`AXXE`: category, two letters, region) |
//! | `0x010` | 2 | Maker code (`01` = Nintendo) |
//! | `0x012` | 1 | Unit code (0 = NDS, 2 = NDS+DSi, 3 = DSi) |
//! | `0x014` | 1 | Device capacity: 128 KiB << n |
//! | `0x01D` | 1 | NDS region (0 = normal, 0x40 = Korea, 0x80 = China) |
//! | `0x01E` | 1 | ROM version |
//! | `0x020` | 16 | ARM9 binary: ROM offset, entry, RAM address, size |
//! | `0x030` | 16 | ARM7 binary: same layout |
//! | `0x040` | 16 | File name table and FAT: offset, size each |
//! | `0x050` | 16 | ARM9 and ARM7 overlay tables: offset, size each |
//! | `0x060` | 8 | Card control settings for normal and KEY1 commands |
//! | `0x068` | 4 | Icon/title banner offset (0 = none) |
//! | `0x06C` | 2 | Secure area CRC16 (ROM `0x4000..0x8000`) |
//! | `0x080` | 4 | Total used ROM size |
//! | `0x0C0` | 156 | Nintendo logo |
//! | `0x15C` | 2 | Logo CRC16, always `0xCF56` |
//! | `0x15E` | 2 | Header CRC16 over `0x000..0x15E` |
//!
//! Reference: GBATEK "DS Cartridge Header".

use std::fmt;

use crate::crc16;

/// Size of the header in bytes.
pub const HEADER_SIZE: usize = 0x200;

/// The CRC16 of Nintendo's logo, which every licensed cartridge carries.
/// Checking the CRC lets us validate the logo without keeping its bytes.
pub const LOGO_CRC: u16 = 0xCF56;

/// Header offsets.
mod off {
    pub(super) const TITLE: usize = 0x000;
    pub(super) const GAME_CODE: usize = 0x00C;
    pub(super) const MAKER_CODE: usize = 0x010;
    pub(super) const UNIT_CODE: usize = 0x012;
    pub(super) const CAPACITY: usize = 0x014;
    pub(super) const REGION: usize = 0x01D;
    pub(super) const VERSION: usize = 0x01E;
    pub(super) const ARM9: usize = 0x020;
    pub(super) const ARM7: usize = 0x030;
    pub(super) const FNT: usize = 0x040;
    pub(super) const FAT: usize = 0x048;
    pub(super) const ARM9_OVERLAYS: usize = 0x050;
    pub(super) const ARM7_OVERLAYS: usize = 0x058;
    pub(super) const BANNER: usize = 0x068;
    pub(super) const SECURE_CRC: usize = 0x06C;
    pub(super) const USED_SIZE: usize = 0x080;
    pub(super) const LOGO: usize = 0x0C0;
    pub(super) const LOGO_CRC: usize = 0x15C;
    pub(super) const HEADER_CRC: usize = 0x15E;
}

/// Where a CPU binary lives in the ROM and where it loads.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BinaryInfo {
    /// Offset of the binary in the ROM.
    pub rom_offset: u32,
    /// Address execution starts at.
    pub entry: u32,
    /// Address the binary is copied to.
    pub ram_address: u32,
    /// Size in bytes.
    pub size: u32,
}

/// The region byte at `0x01D`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Region {
    /// Any other value: a normal, region-free DS card.
    Normal,
    /// `0x40`: Korean cards, which only run on Korean consoles.
    Korea,
    /// `0x80`: Chinese cards (iQue DS).
    China,
}

/// Why a header could not be read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HeaderError {
    /// The image is shorter than the 512-byte header.
    TooShort(usize),
}

impl fmt::Display for HeaderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooShort(len) => {
                write!(f, "image is {len} bytes, shorter than the {HEADER_SIZE}-byte header")
            }
        }
    }
}

impl std::error::Error for HeaderError {}

/// A parsed cartridge header. The raw bytes are kept so fields this type
/// does not name yet stay available (direct boot copies the whole header
/// to main RAM).
#[derive(Clone)]
pub struct Header {
    raw: [u8; HEADER_SIZE],
}

impl Header {
    /// Reads the header from the start of a ROM image.
    ///
    /// # Errors
    ///
    /// [`HeaderError::TooShort`] when `data` holds fewer than 512 bytes.
    pub fn parse(data: &[u8]) -> Result<Self, HeaderError> {
        let raw = data
            .get(..HEADER_SIZE)
            .and_then(|b| b.try_into().ok())
            .ok_or(HeaderError::TooShort(data.len()))?;
        Ok(Self { raw })
    }

    /// The header's 512 bytes.
    #[must_use]
    pub fn raw(&self) -> &[u8; HEADER_SIZE] {
        &self.raw
    }

    fn u16_at(&self, offset: usize) -> u16 {
        u16::from_le_bytes([self.raw[offset], self.raw[offset + 1]])
    }

    fn u32_at(&self, offset: usize) -> u32 {
        let b = &self.raw[offset..offset + 4];
        u32::from_le_bytes([b[0], b[1], b[2], b[3]])
    }

    fn text(&self, offset: usize, len: usize) -> String {
        self.raw[offset..offset + len]
            .iter()
            .take_while(|&&b| b != 0)
            .map(|&b| if b.is_ascii_graphic() || b == b' ' { char::from(b) } else { '?' })
            .collect()
    }

    fn binary(&self, offset: usize) -> BinaryInfo {
        BinaryInfo {
            rom_offset: self.u32_at(offset),
            entry: self.u32_at(offset + 4),
            ram_address: self.u32_at(offset + 8),
            size: self.u32_at(offset + 12),
        }
    }

    /// The game title (up to 12 characters).
    #[must_use]
    pub fn title(&self) -> String {
        self.text(off::TITLE, 12)
    }

    /// The four-character game code, e.g. `ADME`.
    #[must_use]
    pub fn game_code(&self) -> String {
        self.text(off::GAME_CODE, 4)
    }

    /// The two-character maker code, e.g. `01` for Nintendo.
    #[must_use]
    pub fn maker_code(&self) -> String {
        self.text(off::MAKER_CODE, 2)
    }

    /// The unit code: 0 = NDS, 2 = NDS with DSi enhancements, 3 = DSi only.
    #[must_use]
    pub fn unit_code(&self) -> u8 {
        self.raw[off::UNIT_CODE]
    }

    /// The chip capacity in bytes (128 KiB << n), or `None` when the
    /// shift is too large to be real.
    #[must_use]
    pub fn capacity(&self) -> Option<u64> {
        let shift = self.raw[off::CAPACITY];
        (shift < 16).then(|| (128 * 1024) << shift)
    }

    /// The region the card is locked to.
    #[must_use]
    pub fn region(&self) -> Region {
        match self.raw[off::REGION] {
            0x40 => Region::Korea,
            0x80 => Region::China,
            _ => Region::Normal,
        }
    }

    /// The ROM version.
    #[must_use]
    pub fn version(&self) -> u8 {
        self.raw[off::VERSION]
    }

    /// The ARM9 binary.
    #[must_use]
    pub fn arm9(&self) -> BinaryInfo {
        self.binary(off::ARM9)
    }

    /// The ARM7 binary.
    #[must_use]
    pub fn arm7(&self) -> BinaryInfo {
        self.binary(off::ARM7)
    }

    /// The file name table: (ROM offset, size).
    #[must_use]
    pub fn fnt(&self) -> (u32, u32) {
        (self.u32_at(off::FNT), self.u32_at(off::FNT + 4))
    }

    /// The file allocation table: (ROM offset, size).
    #[must_use]
    pub fn fat(&self) -> (u32, u32) {
        (self.u32_at(off::FAT), self.u32_at(off::FAT + 4))
    }

    /// The ARM9 overlay table: (ROM offset, size).
    #[must_use]
    pub fn arm9_overlays(&self) -> (u32, u32) {
        (self.u32_at(off::ARM9_OVERLAYS), self.u32_at(off::ARM9_OVERLAYS + 4))
    }

    /// The ARM7 overlay table: (ROM offset, size).
    #[must_use]
    pub fn arm7_overlays(&self) -> (u32, u32) {
        (self.u32_at(off::ARM7_OVERLAYS), self.u32_at(off::ARM7_OVERLAYS + 4))
    }

    /// The icon/title banner's ROM offset, if the card has one.
    #[must_use]
    pub fn banner_offset(&self) -> Option<u32> {
        Some(self.u32_at(off::BANNER)).filter(|&o| o != 0)
    }

    /// The stored CRC16 of the secure area (ROM `0x4000..0x8000`).
    #[must_use]
    pub fn secure_area_crc(&self) -> u16 {
        self.u16_at(off::SECURE_CRC)
    }

    /// The number of ROM bytes the game uses (the rest of the chip is padding).
    #[must_use]
    pub fn used_rom_size(&self) -> u32 {
        self.u32_at(off::USED_SIZE)
    }

    /// The logo CRC16 stored in the header.
    #[must_use]
    pub fn logo_crc(&self) -> u16 {
        self.u16_at(off::LOGO_CRC)
    }

    /// Whether the logo matches Nintendo's: the stored CRC is [`LOGO_CRC`]
    /// and the logo bytes hash to it. The BIOS refuses to boot otherwise.
    #[must_use]
    pub fn logo_valid(&self) -> bool {
        self.logo_crc() == LOGO_CRC && crc16(&self.raw[off::LOGO..off::LOGO_CRC]) == LOGO_CRC
    }

    /// The header CRC16 stored at `0x15E`.
    #[must_use]
    pub fn header_crc(&self) -> u16 {
        self.u16_at(off::HEADER_CRC)
    }

    /// Whether the stored header CRC matches the header's bytes.
    #[must_use]
    pub fn header_crc_valid(&self) -> bool {
        crc16(&self.raw[..off::HEADER_CRC]) == self.header_crc()
    }
}

impl fmt::Debug for Header {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Header")
            .field("title", &self.title())
            .field("game_code", &self.game_code())
            .field("arm9", &self.arm9())
            .field("arm7", &self.arm7())
            .finish_non_exhaustive()
    }
}
