//! A whole cartridge image: the header, the bytes, and lookups into them.

use std::fmt;

use crate::{BinaryInfo, FileSystem, FsError, Header, HeaderError};

/// Why a ROM image could not be opened.
#[derive(Debug)]
pub enum RomError {
    /// The header is missing or truncated.
    Header(HeaderError),
    /// A CPU binary lies outside the image.
    Binary {
        /// `"ARM9"` or `"ARM7"`.
        cpu: &'static str,
        /// Where the header says it is.
        info: BinaryInfo,
    },
}

impl fmt::Display for RomError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Header(e) => e.fmt(f),
            Self::Binary { cpu, info } => write!(
                f,
                "{cpu} binary ({:#x} bytes at ROM offset {:#x}) lies outside the image",
                info.size, info.rom_offset
            ),
        }
    }
}

impl std::error::Error for RomError {}

impl From<HeaderError> for RomError {
    fn from(e: HeaderError) -> Self {
        Self::Header(e)
    }
}

/// A cartridge image loaded in memory.
#[derive(Clone)]
pub struct Rom {
    header: Header,
    data: Vec<u8>,
}

impl Rom {
    /// Opens an image, checking the header and that both CPU binaries are
    /// inside it (everything direct boot needs).
    ///
    /// # Errors
    ///
    /// A [`RomError`] when the header is truncated or a binary is outside
    /// the image.
    pub fn new(data: Vec<u8>) -> Result<Self, RomError> {
        let header = Header::parse(&data)?;
        let rom = Self { header, data };
        for (cpu, info) in [("ARM9", rom.header.arm9()), ("ARM7", rom.header.arm7())] {
            if rom.range(info.rom_offset, info.size).is_none() {
                return Err(RomError::Binary { cpu, info });
            }
        }
        Ok(rom)
    }

    /// The header.
    #[must_use]
    pub fn header(&self) -> &Header {
        &self.header
    }

    /// The whole image.
    #[must_use]
    pub fn data(&self) -> &[u8] {
        &self.data
    }

    fn range(&self, offset: u32, size: u32) -> Option<&[u8]> {
        let start = offset as usize;
        self.data.get(start..start.checked_add(size as usize)?)
    }

    /// The ARM9 binary's bytes.
    #[must_use]
    pub fn arm9_binary(&self) -> &[u8] {
        let info = self.header.arm9();
        self.range(info.rom_offset, info.size).expect("checked in Rom::new")
    }

    /// The ARM7 binary's bytes.
    #[must_use]
    pub fn arm7_binary(&self) -> &[u8] {
        let info = self.header.arm7();
        self.range(info.rom_offset, info.size).expect("checked in Rom::new")
    }

    /// Reads the NitroFS tables.
    ///
    /// # Errors
    ///
    /// An [`FsError`] when the tables are truncated or inconsistent.
    pub fn file_system(&self) -> Result<FileSystem, FsError> {
        FileSystem::parse(&self.data, &self.header)
    }

    /// The bytes between two ROM offsets, as a FAT entry gives them.
    #[must_use]
    pub fn slice(&self, start: u32, end: u32) -> Option<&[u8]> {
        self.data.get(start as usize..end as usize)
    }
}
