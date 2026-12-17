//! VRAM: nine banks (A–I, 656 KiB in all) that VRAMCNT maps into the
//! engines' address spaces.
//!
//! | Address | Register |
//! |---|---|
//! | `0x0400_0240`–`0x0400_0246` | VRAMCNT_A–G (8-bit) |
//! | `0x0400_0248`–`0x0400_0249` | VRAMCNT_H–I (8-bit) |
//!
//! Each VRAMCNT: bits 0–2 MST (A and B: bits 0–1), bits 3–4 OFS, bit 7 enable.
//!
//! | Bank | Size | MST 0 | 1 | 2 | 3 | 4 | 5 |
//! |---|---|---|---|---|---|---|---|
//! | A, B | 128K | LCDC | BG-A `0x0600_0000` + 128K·OFS | OBJ-A `0x0640_0000` + 128K·OFS.0 | texture slot OFS | | |
//! | C | 128K | LCDC | BG-A + 128K·OFS | ARM7 `0x0600_0000` + 128K·OFS.0 | texture slot OFS | BG-B `0x0620_0000` | |
//! | D | 128K | LCDC | BG-A + 128K·OFS | ARM7 + 128K·OFS.0 | texture slot OFS | OBJ-B `0x0660_0000` | |
//! | E | 64K | LCDC | BG-A | OBJ-A | texture palette 0–3 | BG-A ext. palette | |
//! | F, G | 16K | LCDC | BG-A + 16K·OFS.0 + 64K·OFS.1 | OBJ-A (same) | texture palette OFS.0 + 4·OFS.1 | BG-A ext. palette slot 0–1 / 2–3 | OBJ-A ext. palette |
//! | H | 32K | LCDC | BG-B | BG-B ext. palette | | | |
//! | I | 16K | LCDC | BG-B + 32K | OBJ-B | OBJ-B ext. palette | | |
//!
//! Every destination is a table of 16 KiB pages. Banks may overlap: a read
//! ORs every bank mapped to the page together and a write goes to all of
//! them. The tables are rebuilt on each VRAMCNT write.
//!
//! Reference: GBATEK "DS Memory Control - VRAM".

use crate::memory::{self, read16, read32, write16, write32};

/// 16 KiB pages.
const PAGE_SHIFT: u32 = 14;
const PAGE_SIZE: usize = 1 << PAGE_SHIFT;

/// Bank sizes, in pages, and where each bank starts in the LCDC layout
/// (also its offset in the backing memory).
const BANK_PAGES: [usize; 9] = [8, 8, 8, 8, 4, 1, 1, 2, 1];
const BANK_START: [usize; 9] = [0, 8, 16, 24, 32, 36, 37, 38, 40];
/// Total VRAM: 41 pages.
pub const VRAM_SIZE: usize = 41 * PAGE_SIZE;

/// The places a bank can be mapped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Region {
    /// The LCDC view at `0x0680_0000`, every bank at its fixed place.
    Lcdc,
    /// Engine A backgrounds, `0x0600_0000`, 512 KiB.
    BgA,
    /// Engine A sprites, `0x0640_0000`, 256 KiB.
    ObjA,
    /// Engine B backgrounds, `0x0620_0000`, 128 KiB.
    BgB,
    /// Engine B sprites, `0x0660_0000`, 128 KiB.
    ObjB,
    /// The ARM7's `0x0600_0000`, 256 KiB.
    Arm7,
    /// 3D texture image slots 0–3, 512 KiB.
    Texture,
    /// 3D texture palette slots 0–5, 96 KiB.
    TexturePalette,
    /// Engine A extended background palettes, 32 KiB.
    BgExtPaletteA,
    /// Engine A extended sprite palettes, 8 KiB (half a page).
    ObjExtPaletteA,
    /// Engine B extended background palettes, 32 KiB.
    BgExtPaletteB,
    /// Engine B extended sprite palettes, 8 KiB.
    ObjExtPaletteB,
}

const REGIONS: usize = 12;
/// Pages per region.
const REGION_PAGES: [usize; REGIONS] = [41, 32, 16, 8, 8, 16, 32, 6, 2, 1, 2, 1];

impl Region {
    fn index(self) -> usize {
        self as usize
    }
}

/// The banks and their mapping.
#[derive(Clone)]
pub struct Vram {
    data: Box<[u8]>,
    control: [u8; 9],
    /// Per region and page: the backing offsets (in pages) mapped there.
    pages: [Vec<Vec<u8>>; REGIONS],
    /// The same as one entry per page, for the common case: the backing
    /// page, [`UNMAPPED`] or [`OVERLAP`] (look in `pages`).
    single: [Vec<u8>; REGIONS],
}

const UNMAPPED: u8 = 0xFF;
const OVERLAP: u8 = 0xFE;

impl Default for Vram {
    fn default() -> Self {
        Self::new()
    }
}

impl Vram {
    /// All banks disabled and zeroed.
    #[must_use]
    pub fn new() -> Self {
        Self {
            data: memory::zeroed(VRAM_SIZE),
            control: [0; 9],
            pages: std::array::from_fn(|r| vec![Vec::new(); REGION_PAGES[r]]),
            single: std::array::from_fn(|r| vec![UNMAPPED; REGION_PAGES[r]]),
        }
    }

    /// VRAMCNT of bank `bank` (0 = A … 8 = I).
    #[must_use]
    pub fn control(&self, bank: usize) -> u8 {
        self.control[bank]
    }

    /// Writes VRAMCNT of bank `bank` and remaps.
    pub fn set_control(&mut self, bank: usize, value: u8) {
        let mask = if bank < 2 { 0x9B } else { 0x9F };
        if self.control[bank] != value & mask {
            self.control[bank] = value & mask;
            self.remap();
        }
    }

    /// VRAMSTAT as the ARM7 reads it: bit 0 = bank C, bit 1 = bank D
    /// mapped to the ARM7.
    #[must_use]
    pub fn arm7_status(&self) -> u8 {
        let to_arm7 = |b: usize| self.control[b] & 0x87 == 0x82;
        u8::from(to_arm7(2)) | u8::from(to_arm7(3)) << 1
    }

    fn remap(&mut self) {
        for region in &mut self.pages {
            region.iter_mut().for_each(Vec::clear);
        }
        for bank in 0..9 {
            let control = self.control[bank];
            if control & 0x80 == 0 {
                continue;
            }
            let mst = control & if bank < 2 { 3 } else { 7 };
            let ofs = usize::from((control >> 3) & 3);
            if let Some((region, page)) = destination(bank, mst, ofs) {
                self.map(bank, region, page);
            }
        }
        for (single, pages) in self.single.iter_mut().zip(&self.pages) {
            for (entry, banks) in single.iter_mut().zip(pages) {
                *entry = match banks.as_slice() {
                    [] => UNMAPPED,
                    &[page] => page,
                    _ => OVERLAP,
                };
            }
        }
    }

    fn map(&mut self, bank: usize, region: Region, first_page: usize) {
        let pages = &mut self.pages[region.index()];
        for i in 0..BANK_PAGES[bank] {
            if let Some(slot) = pages.get_mut(first_page + i) {
                slot.push((BANK_START[bank] + i) as u8);
            }
        }
    }

    /// The backing memory, in the LCDC layout (bank A at 0 … bank I at
    /// `0xA_0000`).
    #[must_use]
    pub fn data(&self) -> &[u8] {
        &self.data
    }

    /// The backing memory, writable (for debuggers; the CPUs write through
    /// [`Vram::cpu_write16`] and [`Vram::cpu_write32`]).
    pub fn data_mut(&mut self) -> &mut [u8] {
        &mut self.data
    }

    // ── CPU access ──────────────────────────────────────────────────────

    /// Which region and offset in it a CPU address hits.
    #[inline]
    fn locate(addr: u32, arm7: bool) -> (Region, usize) {
        if arm7 {
            return (Region::Arm7, (addr & 0x3_FFFF) as usize);
        }
        match (addr >> 21) & 7 {
            0 => (Region::BgA, (addr & 0x7_FFFF) as usize),
            1 => (Region::BgB, (addr & 0x1_FFFF) as usize),
            2 => (Region::ObjA, (addr & 0x3_FFFF) as usize),
            3 => (Region::ObjB, (addr & 0x1_FFFF) as usize),
            // The LCDC range: 656 KiB, mirrored every 1 MiB.
            _ => (Region::Lcdc, (addr & 0xF_FFFF) as usize),
        }
    }

    /// Reads `N` bytes from a region; unmapped pages read as 0.
    #[inline]
    fn read<const N: usize>(&self, region: Region, offset: usize) -> u32 {
        let page = offset >> PAGE_SHIFT;
        let within = offset & (PAGE_SIZE - 1);
        let load = |page: u8| {
            let at = usize::from(page) * PAGE_SIZE + within;
            match N {
                1 => u32::from(self.data[at]),
                2 => u32::from(read16(&self.data, at)),
                _ => read32(&self.data, at),
            }
        };
        match self.single[region.index()].get(page) {
            None | Some(&UNMAPPED) => 0,
            Some(&OVERLAP) => {
                self.pages[region.index()][page].iter().fold(0, |acc, &p| acc | load(p))
            }
            Some(&p) => load(p),
        }
    }

    #[inline]
    fn write<const N: usize>(&mut self, region: Region, offset: usize, value: u32) {
        let Some(banks) = self.pages[region.index()].get(offset >> PAGE_SHIFT) else {
            return;
        };
        let within = offset & (PAGE_SIZE - 1);
        for &page in banks {
            let at = usize::from(page) * PAGE_SIZE + within;
            match N {
                1 => self.data[at] = value as u8,
                2 => write16(&mut self.data, at, value as u16),
                _ => write32(&mut self.data, at, value),
            }
        }
    }

    /// A CPU byte read (`arm7` selects the ARM7's view).
    #[inline]
    #[must_use]
    pub fn cpu_read8(&self, addr: u32, arm7: bool) -> u8 {
        let (region, offset) = Self::locate(addr, arm7);
        self.read::<1>(region, offset) as u8
    }

    /// A CPU halfword read.
    #[inline]
    #[must_use]
    pub fn cpu_read16(&self, addr: u32, arm7: bool) -> u16 {
        let (region, offset) = Self::locate(addr, arm7);
        self.read::<2>(region, offset) as u16
    }

    /// A CPU word read.
    #[inline]
    #[must_use]
    pub fn cpu_read32(&self, addr: u32, arm7: bool) -> u32 {
        let (region, offset) = Self::locate(addr, arm7);
        self.read::<4>(region, offset)
    }

    /// A CPU byte write. The ARM9's are ignored by the hardware; the
    /// caller drops them.
    #[inline]
    pub fn cpu_write8(&mut self, addr: u32, arm7: bool, value: u8) {
        let (region, offset) = Self::locate(addr, arm7);
        self.write::<1>(region, offset, value.into());
    }

    /// A CPU halfword write.
    #[inline]
    pub fn cpu_write16(&mut self, addr: u32, arm7: bool, value: u16) {
        let (region, offset) = Self::locate(addr, arm7);
        self.write::<2>(region, offset, value.into());
    }

    /// A CPU word write.
    #[inline]
    pub fn cpu_write32(&mut self, addr: u32, arm7: bool, value: u32) {
        let (region, offset) = Self::locate(addr, arm7);
        self.write::<4>(region, offset, value);
    }

    /// A byte as an engine reads it from `region` (`offset` wraps at the
    /// region's size).
    #[inline]
    #[must_use]
    pub fn read8(&self, region: Region, offset: usize) -> u8 {
        self.read::<1>(region, Self::wrap(region, offset)) as u8
    }

    /// A halfword as an engine reads it from `region` (`offset` wraps at
    /// the region's size).
    #[inline]
    #[must_use]
    pub fn read16(&self, region: Region, offset: usize) -> u16 {
        self.read::<2>(region, Self::wrap(region, offset)) as u16
    }

    /// Writes a halfword as display capture does (`offset` wraps).
    #[inline]
    pub fn write16(&mut self, region: Region, offset: usize, value: u16) {
        self.write::<2>(region, Self::wrap(region, offset), value.into());
    }

    #[inline]
    fn wrap(region: Region, offset: usize) -> usize {
        let size = REGION_PAGES[region.index()] * PAGE_SIZE;
        if size.is_power_of_two() { offset & (size - 1) } else { offset % size }
    }
}

/// Where bank `bank` goes for `mst`/`ofs`: a region and its first page.
fn destination(bank: usize, mst: u8, ofs: usize) -> Option<(Region, usize)> {
    use Region::{
        Arm7, BgA, BgB, BgExtPaletteA, BgExtPaletteB, Lcdc, ObjA, ObjB, ObjExtPaletteA,
        ObjExtPaletteB, Texture, TexturePalette,
    };
    let small = (ofs & 1) + (ofs >> 1) * 4; // F/G: 16K·OFS.0 + 64K·OFS.1
    Some(match (bank, mst) {
        (_, 0) => (Lcdc, BANK_START[bank]),
        (0..=3, 1) => (BgA, ofs * 8),
        (0 | 1, 2) => (ObjA, (ofs & 1) * 8),
        (2 | 3, 2) => (Arm7, (ofs & 1) * 8),
        (0..=3, 3) => (Texture, ofs * 8),
        (2, 4) => (BgB, 0),
        (3, 4) => (ObjB, 0),
        (4, 1) => (BgA, 0),
        (4, 2) => (ObjA, 0),
        (4, 3) => (TexturePalette, 0),
        (4, 4) => (BgExtPaletteA, 0),
        (5 | 6, 1) => (BgA, small),
        (5 | 6, 2) => (ObjA, small),
        (5 | 6, 3) => (TexturePalette, small),
        (5 | 6, 4) => (BgExtPaletteA, ofs & 1),
        (5 | 6, 5) => (ObjExtPaletteA, 0),
        (7, 1) => (BgB, 0),
        (7, 2) => (BgExtPaletteB, 0),
        (8, 1) => (BgB, 2),
        (8, 2) => (ObjB, 0),
        (8, 3) => (ObjExtPaletteB, 0),
        _ => return None,
    })
}

/// The banks' contents and VRAMCNT; the mapping is rebuilt from VRAMCNT.
impl nds_state::State for Vram {
    fn save(&self, w: &mut nds_state::Writer) {
        self.data.save(w);
        self.control.save(w);
    }

    fn load(&mut self, r: &mut nds_state::Reader<'_>) -> Result<(), nds_state::Error> {
        self.data.load(r)?;
        self.control.load(r)?;
        self.remap();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::Vram;

    #[test]
    fn lcdc_and_bg_mappings_share_the_bank() {
        let mut vram = Vram::new();
        vram.set_control(0, 0x80); // A → LCDC
        vram.cpu_write16(0x0680_0010, false, 0x1234);
        assert_eq!(vram.cpu_read16(0x0680_0010, false), 0x1234);
        assert_eq!(vram.cpu_read16(0x0600_0010, false), 0);
        vram.set_control(0, 0x81); // A → BG-A
        assert_eq!(vram.cpu_read16(0x0600_0010, false), 0x1234);
        assert_eq!(vram.cpu_read16(0x0608_0010, false), 0x1234, "BG-A mirrors every 512K");
        assert_eq!(vram.cpu_read16(0x0680_0010, false), 0);
    }

    #[test]
    fn overlapping_banks_or_reads_and_share_writes() {
        let mut vram = Vram::new();
        vram.set_control(5, 0x80);
        vram.set_control(6, 0x80);
        vram.cpu_write8(0x0689_0000, false, 0x0F); // F
        vram.cpu_write8(0x0689_4000, false, 0xF0); // G
        vram.set_control(5, 0x81);
        vram.set_control(6, 0x81);
        assert_eq!(vram.cpu_read8(0x0600_0000, false), 0xFF);
        vram.cpu_write8(0x0600_0001, false, 0x55);
        vram.set_control(5, 0x80);
        assert_eq!(vram.cpu_read8(0x0689_0001, false), 0x55);
    }

    #[test]
    fn banks_c_and_d_for_the_arm7() {
        let mut vram = Vram::new();
        vram.set_control(3, 0x8A); // D → ARM7, OFS 1
        assert_eq!(vram.arm7_status(), 2);
        vram.cpu_write32(0x0602_0000, true, 0xDEAD_BEEF);
        assert_eq!(vram.cpu_read32(0x0606_0000, true), 0xDEAD_BEEF);
        vram.set_control(3, 0x80);
        assert_eq!(vram.cpu_read32(0x0686_0000, false), 0xDEAD_BEEF);
    }
}
