//! Reads synthetic cartridge images built here, so no game or Nintendo
//! data is needed.

use nds_cart::{FsError, HEADER_SIZE, Header, Region, Rom, RomError, crc16};

fn put32(image: &mut [u8], at: usize, value: u32) {
    image[at..at + 4].copy_from_slice(&value.to_le_bytes());
}

fn put16(image: &mut [u8], at: usize, value: u16) {
    image[at..at + 2].copy_from_slice(&value.to_le_bytes());
}

/// A file system with `/a.txt`, `/data/b.bin` and `/data/c.bin`.
///
/// FNT at 0x400: root (dir 0xF000, files from id 0) and `data` (0xF001,
/// files from id 1). FAT at 0x500, file bytes at 0x600.
fn fs_image() -> Vec<u8> {
    let mut image = header_image();
    image.resize(0x700, 0);
    let fnt = 0x400;
    // Directory table: sub-table offsets 0x10 and 0x20.
    put32(&mut image, fnt, 0x10);
    put16(&mut image, fnt + 4, 0);
    put16(&mut image, fnt + 6, 2); // root: directory count
    put32(&mut image, fnt + 8, 0x20);
    put16(&mut image, fnt + 12, 1);
    put16(&mut image, fnt + 14, 0xF000);
    let root: &[u8] =
        &[5, b'a', b'.', b't', b'x', b't', 0x84, b'd', b'a', b't', b'a', 0x01, 0xF0, 0];
    image[fnt + 0x10..fnt + 0x10 + root.len()].copy_from_slice(root);
    let data: &[u8] = &[5, b'b', b'.', b'b', b'i', b'n', 5, b'c', b'.', b'b', b'i', b'n', 0];
    image[fnt + 0x20..fnt + 0x20 + data.len()].copy_from_slice(data);
    put32(&mut image, 0x40, fnt as u32);
    put32(&mut image, 0x44, 0x40);
    let fat = 0x500;
    for (id, (start, end)) in [(0x600, 0x610), (0x610, 0x618), (0x618, 0x620)].iter().enumerate() {
        put32(&mut image, fat + id * 8, *start);
        put32(&mut image, fat + id * 8 + 4, *end);
    }
    put32(&mut image, 0x48, fat as u32);
    put32(&mut image, 0x4C, 3 * 8);
    image
}

/// A header-only image with both binaries inside it and valid CRCs.
fn header_image() -> Vec<u8> {
    let mut image = vec![0u8; 0x400];
    image[..9].copy_from_slice(b"TESTTITLE");
    image[0x0C..0x10].copy_from_slice(b"ATSE");
    image[0x10..0x12].copy_from_slice(b"01");
    image[0x14] = 3; // 1 MiB chip
    image[0x1E] = 2;
    // ARM9: 0x100 bytes at 0x200, loaded at and entered at 0x0200_0000.
    put32(&mut image, 0x20, 0x200);
    put32(&mut image, 0x24, 0x0200_0000);
    put32(&mut image, 0x28, 0x0200_0000);
    put32(&mut image, 0x2C, 0x100);
    // ARM7: 0x100 bytes at 0x300, at 0x0380_0000.
    put32(&mut image, 0x30, 0x300);
    put32(&mut image, 0x34, 0x0380_0000);
    put32(&mut image, 0x38, 0x0380_0000);
    put32(&mut image, 0x3C, 0x100);
    fix_crc(&mut image);
    image
}

fn fix_crc(image: &mut [u8]) {
    let crc = crc16(&image[..0x15E]);
    put16(image, 0x15E, crc);
}

#[test]
fn reads_header_fields() {
    let header = Header::parse(&header_image()).unwrap();
    assert_eq!(header.title(), "TESTTITLE");
    assert_eq!(header.game_code(), "ATSE");
    assert_eq!(header.maker_code(), "01");
    assert_eq!(header.capacity(), Some(1024 * 1024));
    assert_eq!(header.version(), 2);
    assert_eq!(header.region(), Region::Normal);
    assert_eq!(header.arm9().entry, 0x0200_0000);
    assert_eq!(header.arm7().rom_offset, 0x300);
    assert_eq!(header.banner_offset(), None);
    assert!(header.header_crc_valid());
}

#[test]
fn detects_a_corrupt_header() {
    let mut image = header_image();
    image[0] ^= 1;
    assert!(!Header::parse(&image).unwrap().header_crc_valid());
}

#[test]
fn logo_without_nintendo_crc_is_invalid() {
    assert!(!Header::parse(&header_image()).unwrap().logo_valid());
}

#[test]
fn rejects_short_images() {
    assert!(Header::parse(&[0; HEADER_SIZE - 1]).is_err());
}

#[test]
fn rom_exposes_the_binaries() {
    let mut image = header_image();
    image[0x200] = 0xAA;
    image[0x3FF] = 0xBB;
    let rom = Rom::new(image).unwrap();
    assert_eq!(rom.arm9_binary()[0], 0xAA);
    assert_eq!(rom.arm7_binary()[0xFF], 0xBB);
}

#[test]
fn rom_rejects_binaries_outside_the_image() {
    let mut image = header_image();
    put32(&mut image, 0x3C, 0x101);
    assert!(matches!(Rom::new(image), Err(RomError::Binary { cpu: "ARM7", .. })));
}

#[test]
fn lists_nitrofs_files_with_paths() {
    let rom = Rom::new(fs_image()).unwrap();
    let fs = rom.file_system().unwrap();
    let paths: Vec<_> = fs.files().iter().map(|f| (f.path.as_str(), f.id, f.size())).collect();
    assert_eq!(paths, [("a.txt", 0, 0x10), ("data/b.bin", 1, 8), ("data/c.bin", 2, 8)]);
    let c = fs.find("/data/c.bin").unwrap();
    assert_eq!(rom.slice(c.start, c.end).unwrap().len(), 8);
}

#[test]
fn image_without_fnt_has_no_files() {
    let rom = Rom::new(header_image()).unwrap();
    assert!(rom.file_system().unwrap().files().is_empty());
}

#[test]
fn nitrofs_rejects_a_directory_that_contains_itself() {
    let mut image = fs_image();
    // Point `data`'s entry in the root back at the root.
    image[0x400 + 0x10 + 11..0x400 + 0x10 + 13].copy_from_slice(&0xF000u16.to_le_bytes());
    let rom = Rom::new(image).unwrap();
    assert_eq!(rom.file_system().unwrap_err(), FsError::Cycle(0xF000));
}

#[test]
fn nitrofs_rejects_file_ids_past_the_fat() {
    let mut image = fs_image();
    put32(&mut image, 0x4C, 2 * 8);
    let rom = Rom::new(image).unwrap();
    assert_eq!(rom.file_system().unwrap_err(), FsError::BadFile(2));
}
