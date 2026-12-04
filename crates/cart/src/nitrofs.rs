//! NitroFS, the cartridge's read-only file system.
//!
//! The **FAT** is an array of 8-byte entries, one per file id: the ROM
//! offsets of the file's first byte and one past its last. The **FNT** starts
//! with one 8-byte entry per directory (directory ids are `0xF000 + n`):
//!
//! | Offset | Size | Field |
//! |---|---|---|
//! | 0 | 4 | Offset of the directory's sub-table, from the FNT start |
//! | 4 | 2 | File id of the directory's first file |
//! | 6 | 2 | Parent directory id (the root holds the directory count) |
//!
//! A sub-table is a list of names, each led by a type/length byte: `0x00`
//! ends the list, `0x01..=0x7F` is a file name of that length, `0x81..=0xFF`
//! a sub-directory name of length `n & 0x7F` followed by its 16-bit id.
//! Files in a directory take consecutive ids from its first file id.
//! Overlays occupy FAT ids that no name refers to.
//!
//! Reference: GBATEK "DS Cartridge NitroROM and NitroARC File Systems".

use std::fmt;

use crate::Header;

/// The first directory id; the root directory.
const ROOT_ID: u16 = 0xF000;

/// Why the file system could not be read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FsError {
    /// A table or name runs past the end of the image.
    OutOfBounds(&'static str),
    /// A sub-directory id outside the directory table.
    BadDirectory(u16),
    /// A file id outside the FAT.
    BadFile(u16),
    /// A directory is reachable from itself.
    Cycle(u16),
}

impl fmt::Display for FsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::OutOfBounds(what) => write!(f, "NitroFS {what} runs past the end of the image"),
            Self::BadDirectory(id) => write!(f, "NitroFS directory id {id:#06x} does not exist"),
            Self::BadFile(id) => write!(f, "NitroFS file id {id} is outside the FAT"),
            Self::Cycle(id) => write!(f, "NitroFS directory {id:#06x} contains itself"),
        }
    }
}

impl std::error::Error for FsError {}

/// A named file: its path from the root and where its bytes are.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileEntry {
    /// The path, `/`-separated, without a leading slash.
    pub path: String,
    /// The file id (its FAT index).
    pub id: u16,
    /// ROM offset of the first byte.
    pub start: u32,
    /// ROM offset one past the last byte.
    pub end: u32,
}

impl FileEntry {
    /// The file's size in bytes.
    #[must_use]
    pub fn size(&self) -> u32 {
        self.end.saturating_sub(self.start)
    }
}

/// The named files of a cartridge, in directory order.
#[derive(Clone, Debug, Default)]
pub struct FileSystem {
    files: Vec<FileEntry>,
}

/// Bounds-checked little-endian reads from the image.
struct Reader<'a>(&'a [u8]);

impl Reader<'_> {
    fn bytes(&self, at: usize, len: usize, what: &'static str) -> Result<&[u8], FsError> {
        at.checked_add(len).and_then(|end| self.0.get(at..end)).ok_or(FsError::OutOfBounds(what))
    }

    fn u8(&self, at: usize, what: &'static str) -> Result<u8, FsError> {
        Ok(self.bytes(at, 1, what)?[0])
    }

    fn u16(&self, at: usize, what: &'static str) -> Result<u16, FsError> {
        let b = self.bytes(at, 2, what)?;
        Ok(u16::from_le_bytes([b[0], b[1]]))
    }

    fn u32(&self, at: usize, what: &'static str) -> Result<u32, FsError> {
        let b = self.bytes(at, 4, what)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }
}

impl FileSystem {
    /// Reads the FNT and FAT the header points to. An image without a file
    /// system (FNT size 0) gives an empty one.
    ///
    /// # Errors
    ///
    /// An [`FsError`] when a table is truncated or inconsistent.
    pub fn parse(image: &[u8], header: &Header) -> Result<Self, FsError> {
        let (fnt, fnt_size) = header.fnt();
        let (fat, fat_size) = header.fat();
        if fnt_size == 0 {
            return Ok(Self::default());
        }
        let r = Reader(image);
        let fnt = fnt as usize;
        let fat_count = fat_size / 8;
        let dir_count = r.u16(fnt + 6, "directory table")?;
        // Ids run 0xF000..=0xFFFF, so there are at most 4096 directories.
        if dir_count == 0 || dir_count > 0x1000 {
            return Err(FsError::BadDirectory(ROOT_ID.wrapping_add(dir_count)));
        }
        let mut files = Vec::new();
        // Every directory is named exactly once; a second visit is a cycle
        // (or a shared directory, which the format does not allow).
        let mut visited = vec![false; usize::from(dir_count)];
        let mut stack = vec![(ROOT_ID, String::new())];
        while let Some((dir, prefix)) = stack.pop() {
            let index = usize::from(dir - ROOT_ID);
            if std::mem::replace(&mut visited[index], true) {
                return Err(FsError::Cycle(dir));
            }
            let entry = fnt + index * 8;
            let mut at = fnt + r.u32(entry, "directory table")? as usize;
            let mut file_id = r.u16(entry + 4, "directory table")?;
            let mut subdirs = Vec::new();
            loop {
                let kind = r.u8(at, "name table")?;
                at += 1;
                let len = usize::from(kind & 0x7F);
                if kind == 0 {
                    break;
                }
                if kind == 0x80 {
                    // Reserved; nothing follows that could be parsed safely.
                    return Err(FsError::OutOfBounds("name table"));
                }
                let name = String::from_utf8_lossy(r.bytes(at, len, "name table")?).into_owned();
                at += len;
                let path = if prefix.is_empty() { name } else { format!("{prefix}/{name}") };
                if kind & 0x80 != 0 {
                    let id = r.u16(at, "name table")?;
                    at += 2;
                    if !(ROOT_ID..ROOT_ID + dir_count).contains(&id) {
                        return Err(FsError::BadDirectory(id));
                    }
                    subdirs.push((id, path));
                } else {
                    if u32::from(file_id) >= fat_count {
                        return Err(FsError::BadFile(file_id));
                    }
                    let slot = fat as usize + usize::from(file_id) * 8;
                    let start = r.u32(slot, "FAT")?;
                    let end = r.u32(slot + 4, "FAT")?;
                    files.push(FileEntry { path, id: file_id, start, end });
                    file_id = file_id.wrapping_add(1);
                }
            }
            // Pushed in reverse so directories are visited in table order.
            stack.extend(subdirs.into_iter().rev());
        }
        Ok(Self { files })
    }

    /// The named files.
    #[must_use]
    pub fn files(&self) -> &[FileEntry] {
        &self.files
    }

    /// Finds a file by its path (`a/b.bin`, no leading slash).
    #[must_use]
    pub fn find(&self, path: &str) -> Option<&FileEntry> {
        let path = path.trim_start_matches('/');
        self.files.iter().find(|f| f.path == path)
    }
}
