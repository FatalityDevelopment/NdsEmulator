//! Every memory of the console, as spaces a debugger reads and writes by
//! address: the two CPUs' buses, which see what the CPU sees (TCMs, banked
//! VRAM, I/O), and each memory on its own, addressed from 0.
//!
//! Reading a bus space reads I/O registers as the CPU would. With `peek`,
//! the registers whose reads have side effects (the IPC receive FIFO and
//! the cartridge data port, which pop) are not read and report unreadable.
//! Writing a bus space writes as the CPU does, the widest access the
//! alignment allows; palette, VRAM and OAM, which ignore byte writes, get
//! a byte by reading and rewriting its halfword.
//!
//! Reference: GBATEK "DS Memory Map".

use std::ops::Range;

use nds_system::{BIOS7_SIZE, BIOS9_SIZE, Hardware, MAIN_RAM_SIZE, Nds, firmware::FIRMWARE_SIZE};

use crate::Cpu;

/// What a space is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// A CPU's whole address space, devices included.
    Bus,
    /// Plain memory.
    Memory,
}

/// What a region of a space holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RegionKind {
    /// RAM.
    Ram,
    /// ROM.
    Rom,
    /// I/O registers.
    Io,
    /// A device's memory (VRAM, palettes, OAM).
    Device,
}

/// A named part of a space.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Region {
    /// The protocol id.
    pub id: &'static str,
    /// A display name.
    pub name: &'static str,
    /// Its first address.
    pub start: u32,
    /// Its length in bytes.
    pub length: u32,
    /// What it holds.
    pub kind: RegionKind,
}

/// A memory space.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Space {
    /// The protocol id (`"arm9"`, `"main-ram"`…).
    pub id: &'static str,
    /// A display name.
    pub name: &'static str,
    /// What it is.
    pub kind: Kind,
    /// Its size in bytes.
    pub size: u64,
    /// Whether it can be written.
    pub writable: bool,
    /// The CPUs that see it.
    pub cpus: &'static [Cpu],
    /// Its parts.
    pub regions: &'static [Region],
}

const fn region(
    id: &'static str,
    name: &'static str,
    start: u32,
    length: u32,
    kind: RegionKind,
) -> Region {
    Region { id, name, start, length, kind }
}

const BOTH: &[Cpu] = &[Cpu::Arm9, Cpu::Arm7];
const ARM9_ONLY: &[Cpu] = &[Cpu::Arm9];
const ARM7_ONLY: &[Cpu] = &[Cpu::Arm7];

/// The ARM9 bus's regions.
const ARM9_REGIONS: &[Region] = &[
    region(
        "itcm",
        "ITCM (mirrored up to its CP15 size)",
        0x0000_0000,
        0x0200_0000,
        RegionKind::Ram,
    ),
    region("main-ram", "Main RAM (4 MiB, mirrored)", 0x0200_0000, 0x0100_0000, RegionKind::Ram),
    region("shared-wram", "Shared WRAM and DTCM", 0x0300_0000, 0x0100_0000, RegionKind::Ram),
    region("io", "I/O registers", 0x0400_0000, 0x0100_0000, RegionKind::Io),
    region("palette", "Palettes (engine A, then B)", 0x0500_0000, 0x0100_0000, RegionKind::Device),
    region("vram", "VRAM (BG, OBJ, LCDC)", 0x0600_0000, 0x0100_0000, RegionKind::Device),
    region("oam", "OAM (engine A, then B)", 0x0700_0000, 0x0100_0000, RegionKind::Device),
    region("gba-slot", "GBA slot (empty)", 0x0800_0000, 0x0300_0000, RegionKind::Rom),
    region("bios9", "ARM9 BIOS", 0xFFFF_0000, 0x1_0000, RegionKind::Rom),
];

/// The ARM7 bus's regions.
const ARM7_REGIONS: &[Region] = &[
    region("bios7", "ARM7 BIOS", 0x0000_0000, BIOS7_SIZE as u32, RegionKind::Rom),
    region("main-ram", "Main RAM (4 MiB, mirrored)", 0x0200_0000, 0x0100_0000, RegionKind::Ram),
    region("shared-wram", "Shared WRAM", 0x0300_0000, 0x0080_0000, RegionKind::Ram),
    region("arm7-wram", "ARM7 WRAM (64 KiB, mirrored)", 0x0380_0000, 0x0080_0000, RegionKind::Ram),
    region("io", "I/O registers", 0x0400_0000, 0x0100_0000, RegionKind::Io),
    region("vram", "VRAM C/D (as the ARM7 sees it)", 0x0600_0000, 0x0100_0000, RegionKind::Device),
    region("gba-slot", "GBA slot (empty)", 0x0800_0000, 0x0200_0000, RegionKind::Rom),
];

const fn whole(id: &'static str, name: &'static str, size: u32, kind: RegionKind) -> [Region; 1] {
    [region(id, name, 0, size, kind)]
}

/// VRAM banks A–I in the LCDC layout.
const VRAM_BANKS: &[Region] = &[
    region("vram-a", "Bank A (128 KiB)", 0x0_0000, 0x2_0000, RegionKind::Device),
    region("vram-b", "Bank B (128 KiB)", 0x2_0000, 0x2_0000, RegionKind::Device),
    region("vram-c", "Bank C (128 KiB)", 0x4_0000, 0x2_0000, RegionKind::Device),
    region("vram-d", "Bank D (128 KiB)", 0x6_0000, 0x2_0000, RegionKind::Device),
    region("vram-e", "Bank E (64 KiB)", 0x8_0000, 0x1_0000, RegionKind::Device),
    region("vram-f", "Bank F (16 KiB)", 0x9_0000, 0x4000, RegionKind::Device),
    region("vram-g", "Bank G (16 KiB)", 0x9_4000, 0x4000, RegionKind::Device),
    region("vram-h", "Bank H (32 KiB)", 0x9_8000, 0x8000, RegionKind::Device),
    region("vram-i", "Bank I (16 KiB)", 0xA_0000, 0x4000, RegionKind::Device),
];

/// The size of all VRAM banks.
const VRAM_SIZE: u32 = 0xA_4000;

const MAIN_RAM: [Region; 1] = whole("main-ram", "Main RAM", MAIN_RAM_SIZE as u32, RegionKind::Ram);
const SHARED_WRAM: [Region; 1] = whole("shared-wram", "Shared WRAM", 0x8000, RegionKind::Ram);
const ARM7_WRAM: [Region; 1] = whole("arm7-wram", "ARM7 WRAM", 0x1_0000, RegionKind::Ram);
const ITCM: [Region; 1] = whole("itcm", "ITCM", 0x8000, RegionKind::Ram);
const DTCM: [Region; 1] = whole("dtcm", "DTCM", 0x4000, RegionKind::Ram);
const PALETTE: &[Region] = &[
    region("palette-a", "Engine A BG + OBJ", 0, 0x400, RegionKind::Device),
    region("palette-b", "Engine B BG + OBJ", 0x400, 0x400, RegionKind::Device),
];
const OAM: &[Region] = &[
    region("oam-a", "Engine A", 0, 0x400, RegionKind::Device),
    region("oam-b", "Engine B", 0x400, 0x400, RegionKind::Device),
];
const BIOS9: [Region; 1] = whole("bios9", "ARM9 BIOS", BIOS9_SIZE as u32, RegionKind::Rom);
const BIOS7: [Region; 1] = whole("bios7", "ARM7 BIOS", BIOS7_SIZE as u32, RegionKind::Rom);
const FIRMWARE: [Region; 3] = [
    region("header", "Header and wifi calibration", 0, 0x200, RegionKind::Rom),
    region("code", "Code and data", 0x200, 0x3_FA00 - 0x200, RegionKind::Rom),
    region("settings", "Access points and user settings", 0x3_FA00, 0x600, RegionKind::Rom),
];

/// Every space, the two buses first.
pub const SPACES: &[Space] = &[
    Space {
        id: "arm9",
        name: "ARM9 bus",
        kind: Kind::Bus,
        size: 1 << 32,
        writable: true,
        cpus: ARM9_ONLY,
        regions: ARM9_REGIONS,
    },
    Space {
        id: "arm7",
        name: "ARM7 bus",
        kind: Kind::Bus,
        size: 1 << 32,
        writable: true,
        cpus: ARM7_ONLY,
        regions: ARM7_REGIONS,
    },
    memory("main-ram", "Main RAM", MAIN_RAM_SIZE as u64, BOTH, &MAIN_RAM),
    memory("shared-wram", "Shared WRAM", 0x8000, BOTH, &SHARED_WRAM),
    memory("arm7-wram", "ARM7 WRAM", 0x1_0000, ARM7_ONLY, &ARM7_WRAM),
    memory("itcm", "ITCM", 0x8000, ARM9_ONLY, &ITCM),
    memory("dtcm", "DTCM", 0x4000, ARM9_ONLY, &DTCM),
    memory("vram", "VRAM (banks A-I)", VRAM_SIZE as u64, BOTH, VRAM_BANKS),
    memory("palette", "Palettes", 0x800, ARM9_ONLY, PALETTE),
    memory("oam", "OAM", 0x800, ARM9_ONLY, OAM),
    Space {
        id: "bios9",
        name: "ARM9 BIOS",
        kind: Kind::Memory,
        size: BIOS9_SIZE as u64,
        writable: false,
        cpus: ARM9_ONLY,
        regions: &BIOS9,
    },
    Space {
        id: "bios7",
        name: "ARM7 BIOS",
        kind: Kind::Memory,
        size: BIOS7_SIZE as u64,
        writable: false,
        cpus: ARM7_ONLY,
        regions: &BIOS7,
    },
    Space {
        id: "firmware",
        name: "Firmware flash (SPI)",
        kind: Kind::Memory,
        size: FIRMWARE_SIZE as u64,
        writable: false,
        cpus: ARM7_ONLY,
        regions: &FIRMWARE,
    },
    Space {
        id: CART_SAVE,
        name: "Cartridge save chip",
        kind: Kind::Memory,
        // The real size is the chip's; see `size`.
        size: 0,
        writable: true,
        cpus: &[],
        regions: &[],
    },
    Space {
        id: CART_ROM,
        name: "Cartridge ROM",
        kind: Kind::Memory,
        // The real size is the inserted card's; see `size`.
        size: 0,
        writable: false,
        cpus: &[],
        regions: &[],
    },
];

/// The cartridge's space id.
pub const CART_ROM: &str = "cart-rom";
/// The save chip's space id.
pub const CART_SAVE: &str = "cart-save";

const fn memory(
    id: &'static str,
    name: &'static str,
    size: u64,
    cpus: &'static [Cpu],
    regions: &'static [Region],
) -> Space {
    Space { id, name, kind: Kind::Memory, size, writable: true, cpus, regions }
}

/// The space with id `id`.
#[must_use]
pub fn find(id: &str) -> Option<&'static Space> {
    SPACES.iter().find(|space| space.id == id)
}

/// Where `range` of a CPU's bus is in a plain memory space now, for the RAM
/// whose place on the bus is fixed: main RAM (mirrored on both buses) and
/// the ARM7's WRAM (mirrored at `0x0380_0000`). `None` when the range is
/// not all in one of them, or when the ARM9's TCMs cover part of it; banked
/// memory (shared WRAM, VRAM) and devices are not followed.
#[must_use]
pub fn backing(
    nds: &Nds,
    space: &Space,
    range: &Range<u64>,
) -> Option<(&'static Space, Range<u64>)> {
    let (start, end) = (u32::try_from(range.start).ok()?, u32::try_from(range.end).ok()?);
    let last = end.checked_sub(1)?;
    // The memory, its size and the end of the bus window it is mirrored in.
    let (id, size, window_end) = match (space.id, start) {
        ("arm9" | "arm7", 0x0200_0000..=0x02FF_FFFF) => {
            ("main-ram", MAIN_RAM_SIZE as u32, 0x0300_0000)
        }
        ("arm7", 0x0380_0000..=0x03FF_FFFF) => ("arm7-wram", 0x1_0000, 0x0400_0000),
        _ => return None,
    };
    if last >= window_end {
        return None;
    }
    if space.id == "arm9" {
        let cp15 = nds.arm9.cp15();
        let overlaps = |base: u32, length: u32| start < base.saturating_add(length) && base <= last;
        if (cp15.itcm_enabled() && overlaps(0, cp15.itcm_size()))
            || (cp15.dtcm_enabled() && overlaps(cp15.dtcm_base(), cp15.dtcm_size()))
        {
            return None;
        }
    }
    let offset = u64::from(start & (size - 1));
    let length = range.end - range.start;
    // A range that wraps around the end of a mirror is two pieces.
    (offset + length <= u64::from(size))
        .then(|| (find(id).expect("a space"), offset..offset + length))
}

/// The size of space `space` now (the cartridge's and its save chip's are
/// theirs).
#[must_use]
pub fn size(nds: &Nds, space: &Space) -> u64 {
    match space.id {
        CART_ROM => nds.hw.slot.rom().len() as u64,
        CART_SAVE => nds.hw.slot.backup.data().len() as u64,
        _ => space.size,
    }
}

/// I/O registers whose reads pop a FIFO (the IPC receive FIFO, the
/// cartridge data port): not read when peeking.
const SIDE_EFFECT_READS: [Range<u32>; 2] = [0x0410_0000..0x0410_0004, 0x0410_0010..0x0410_0014];

/// Reads `length` bytes of `space` from `address`. Returns the bytes and
/// the ranges (offsets from `address`) that could not be read, which read
/// as 0: past the end of the space, or I/O with side effects when
/// `peek`ing.
pub fn read(
    nds: &mut Nds,
    space: &Space,
    address: u64,
    length: usize,
    peek: bool,
) -> (Vec<u8>, Vec<Range<u64>>) {
    let mut data = vec![0u8; length];
    let mut unreadable = Vec::new();
    let size = size(nds, space);
    let readable = (size.saturating_sub(address) as usize).min(length);
    if readable < length {
        unreadable.push(readable as u64..length as u64);
    }
    let data_part = &mut data[..readable];
    let at = address as usize;
    match space.id {
        "arm9" | "arm7" => {
            let arm9 = space.id == "arm9";
            let mut skipped: Option<Range<u64>> = None;
            for (i, byte) in data_part.iter_mut().enumerate() {
                let addr = (address as u32).wrapping_add(i as u32);
                if peek && SIDE_EFFECT_READS.iter().any(|r| r.contains(&addr)) {
                    let i = i as u64;
                    match &mut skipped {
                        Some(range) if range.end == i => range.end = i + 1,
                        _ => {
                            unreadable.extend(skipped.take());
                            skipped = Some(i..i + 1);
                        }
                    }
                    continue;
                }
                *byte = if arm9 { nds.hw.read9::<1>(addr) } else { nds.hw.read7::<1>(addr) } as u8;
            }
            unreadable.extend(skipped);
            unreadable.sort_by_key(|r| r.start);
        }
        _ => {
            if let Some(memory) = memory_of(nds, space.id) {
                data_part.copy_from_slice(&memory[at..at + readable]);
            }
        }
    }
    (data, unreadable)
}

/// Writes `data` to `space` at `address`. Returns how many bytes were
/// written: none to read-only spaces, and none past a space's end.
pub fn write(nds: &mut Nds, space: &Space, address: u64, data: &[u8]) -> usize {
    if !space.writable {
        return 0;
    }
    let length = (size(nds, space).saturating_sub(address) as usize).min(data.len());
    let data = &data[..length];
    match space.id {
        "arm9" | "arm7" => write_bus(nds, space.id == "arm9", address as u32, data),
        id => {
            let at = address as usize;
            match id {
                "main-ram" => nds.hw.main_ram[at..at + length].copy_from_slice(data),
                "shared-wram" => nds.hw.shared_wram[at..at + length].copy_from_slice(data),
                "arm7-wram" => nds.hw.arm7_wram[at..at + length].copy_from_slice(data),
                "itcm" => nds.hw.itcm[at..at + length].copy_from_slice(data),
                "dtcm" => nds.hw.dtcm[at..at + length].copy_from_slice(data),
                "vram" => nds.hw.vram.data_mut()[at..at + length].copy_from_slice(data),
                "palette" => nds.hw.palette[at..at + length].copy_from_slice(data),
                "oam" => nds.hw.oam[at..at + length].copy_from_slice(data),
                CART_SAVE => {
                    let backup = &mut nds.hw.slot.backup;
                    backup.data_mut()[at..at + length].copy_from_slice(data);
                    backup.dirty = true;
                    backup.changes += 1;
                }
                _ => return 0,
            }
        }
    }
    length
}

/// A memory space's bytes.
fn memory_of<'a>(nds: &'a Nds, id: &str) -> Option<&'a [u8]> {
    let hw = &nds.hw;
    Some(match id {
        "main-ram" => &hw.main_ram,
        "shared-wram" => &hw.shared_wram,
        "arm7-wram" => &hw.arm7_wram,
        "itcm" => &hw.itcm,
        "dtcm" => &hw.dtcm,
        "vram" => hw.vram.data(),
        "palette" => &hw.palette,
        "oam" => &hw.oam,
        "bios9" => &hw.bios9,
        "bios7" => &hw.bios7,
        "firmware" => hw.spi.firmware.data(),
        CART_SAVE => hw.slot.backup.data(),
        CART_ROM => hw.slot.rom(),
        _ => return None,
    })
}

/// Writes bytes through a CPU's bus, as the CPU would.
fn write_bus(nds: &mut Nds, arm9: bool, address: u32, data: &[u8]) {
    let hw = &mut nds.hw;
    let mut i = 0;
    while i < data.len() {
        let addr = address.wrapping_add(i as u32);
        let left = data.len() - i;
        if addr % 4 == 0 && left >= 4 {
            let value = u32::from_le_bytes([data[i], data[i + 1], data[i + 2], data[i + 3]]);
            bus_write::<4>(hw, arm9, addr, value);
            i += 4;
        } else if addr % 2 == 0 && left >= 2 {
            let value = u32::from(u16::from_le_bytes([data[i], data[i + 1]]));
            bus_write::<2>(hw, arm9, addr, value);
            i += 2;
        } else {
            let byte = u32::from(data[i]);
            // Palette, VRAM and OAM ignore byte writes: rewrite the halfword.
            let halfword_only =
                if arm9 { (0x05..=0x07).contains(&(addr >> 24)) } else { addr >> 24 == 0x06 };
            if halfword_only {
                let aligned = addr & !1;
                let old = if arm9 { hw.read9::<2>(aligned) } else { hw.read7::<2>(aligned) };
                let shift = (addr & 1) * 8;
                let value = (old & !(0xFF << shift)) | byte << shift;
                bus_write::<2>(hw, arm9, aligned, value);
            } else {
                bus_write::<1>(hw, arm9, addr, byte);
            }
            i += 1;
        }
    }
}

fn bus_write<const N: usize>(hw: &mut Hardware, arm9: bool, addr: u32, value: u32) {
    if arm9 {
        hw.write9::<N>(addr, value);
    } else {
        hw.write7::<N>(addr, value);
    }
}

/// Reads a little-endian word from `cpu`'s bus without side effects
/// (for the disassembler).
pub(crate) fn peek32(nds: &mut Nds, cpu: Cpu, address: u32) -> u32 {
    let space = if cpu == Cpu::Arm9 { &SPACES[0] } else { &SPACES[1] };
    let (bytes, _) = read(nds, space, u64::from(address), 4, true);
    u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_unique_and_found() {
        for (i, space) in SPACES.iter().enumerate() {
            assert_eq!(find(space.id), Some(space));
            assert!(SPACES[..i].iter().all(|other| other.id != space.id));
        }
        assert_eq!(find("nope"), None);
    }

    #[test]
    fn bus_and_memory_views_agree() {
        let mut nds = Nds::new();
        let main = find("main-ram").unwrap();
        assert_eq!(write(&mut nds, main, 0x100, &[1, 2, 3, 4, 5]), 5);
        let arm9 = find("arm9").unwrap();
        let (data, unreadable) = read(&mut nds, arm9, 0x0200_0100, 5, true);
        assert_eq!((data, unreadable), (vec![1, 2, 3, 4, 5], vec![]));
        // Through the ARM7's bus, mirrored.
        let arm7 = find("arm7").unwrap();
        assert_eq!(write(&mut nds, arm7, 0x0240_0101, &[9]), 1);
        assert_eq!(nds.hw.main_ram[0x101], 9);
    }

    #[test]
    fn byte_writes_reach_the_palette() {
        let mut nds = Nds::new();
        let arm9 = find("arm9").unwrap();
        write(&mut nds, arm9, 0x0500_0001, &[0x7F]);
        write(&mut nds, arm9, 0x0500_0002, &[0x12, 0x34, 0x56]);
        assert_eq!(nds.hw.palette[..5], [0, 0x7F, 0x12, 0x34, 0x56]);
    }

    #[test]
    fn reads_past_the_end_and_peeked_fifos_are_unreadable() {
        let mut nds = Nds::new();
        let dtcm = find("dtcm").unwrap();
        let (data, unreadable) = read(&mut nds, dtcm, 0x3FFE, 4, true);
        assert_eq!((data.len(), unreadable.len(), &unreadable[0]), (4, 1, &(2..4)));
        let arm9 = find("arm9").unwrap();
        let (_, unreadable) = read(&mut nds, arm9, 0x0410_0000, 0x14, true);
        assert_eq!(unreadable, vec![0..4, 0x10..0x14]);
        assert_eq!(write(&mut nds, find("bios9").unwrap(), 0, &[1]), 0);
    }

    #[test]
    fn bus_ranges_back_onto_main_ram_and_arm7_wram() {
        let nds = Nds::new();
        let (arm9, arm7) = (find("arm9").unwrap(), find("arm7").unwrap());
        let at = |space, start: u64, length: u64| {
            backing(&nds, space, &(start..start + length)).map(|(s, r)| (s.id, r))
        };
        assert_eq!(at(arm9, 0x0200_0100, 4), Some(("main-ram", 0x100..0x104)));
        assert_eq!(at(arm7, 0x0240_0100, 4), Some(("main-ram", 0x100..0x104)), "a mirror");
        assert_eq!(at(arm7, 0x0381_0010, 2), Some(("arm7-wram", 0x10..0x12)), "a mirror");
        // Across a mirror's end or out of the window; banked, devices, ARM9-only.
        assert_eq!(at(arm9, 0x023F_FFFE, 4), None);
        assert_eq!(at(arm9, 0x02FF_FFFE, 4), None);
        assert_eq!(at(arm9, 0x0300_0000, 4), None);
        assert_eq!(at(arm9, 0x0380_0000, 4), None);
        assert_eq!(at(arm7, 0x0400_0000, 4), None);
        assert_eq!(at(find("main-ram").unwrap(), 0x100, 4), None);
    }
}
