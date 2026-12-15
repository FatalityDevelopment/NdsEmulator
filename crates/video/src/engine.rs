//! One of the two 2D engines: A at `0x0400_0000`, B at `0x0400_1000`.
//!
//! | Offset | Register |
//! |---|---|
//! | `0x00` | DISPCNT (32-bit): 0–2 BG mode, 3 BG0 is 3D (A), 4 tile OBJ 1D mapping, 5 bitmap OBJ 2D width (256/128 dots), 6 bitmap OBJ 1D mapping, 7 forced blank, 8–12 BG0–3/OBJ on, 13–15 WIN0/WIN1/OBJ window on, 16–17 display mode, 18–19 VRAM block (A, mode 2), 20–21 tile OBJ 1D boundary, 22 bitmap OBJ 1D boundary (A), 24–26 character base (A, 64K steps), 27–29 screen base (A, 64K steps), 30 BG extended palettes, 31 OBJ extended palettes |
//! | `0x08`–`0x0E` | BG0CNT–BG3CNT: 0–1 priority, 2–5 character base (16K steps), 6 mosaic, 7 256 colours, 8–12 screen base (2K steps), 13 extended palette slot (BG0/1) or wraparound (BG2/3), 14–15 size |
//! | `0x10`–`0x1E` | BGxHOFS, BGxVOFS (write-only) |
//! | `0x20`–`0x2E` | BG2 PA, PB, PC, PD, X, Y (write-only; X/Y 28-bit signed) |
//! | `0x30`–`0x3E` | BG3 affine (the same) |
//! | `0x40`–`0x46` | WIN0H, WIN1H, WIN0V, WIN1V (write-only) |
//! | `0x48`, `0x4A` | WININ, WINOUT |
//! | `0x4C` | MOSAIC (write-only) |
//! | `0x50`–`0x54` | BLDCNT, BLDALPHA, BLDY (write-only) |
//! | `0x60` | DISP3DCNT (A; the 3D engine's, [`crate::Gpu3d`]) |
//! | `0x64` | DISPCAPCNT (A; stored, capture not emulated yet) |
//! | `0x6C` | MASTER_BRIGHT: 0–4 factor, 14–15 mode (1 up, 2 down) |
//!
//! Display modes: 0 off (white), 1 the layers, 2 a VRAM bank shown as a
//! bitmap (A), 3 the main memory FIFO (A; not emulated: black).
//!
//! The output is one 256×192 framebuffer of `0xFFRRGGBB` pixels, the 15-bit
//! colours widened to the LCD's 18 bits, put through master brightness and
//! scaled to 8 bits per channel.
//!
//! Reference: GBATEK "DS Video BG Modes / Control", "DS Video Display
//! System Block Diagram", "GBA LCD Video Controller", "DS Video Extended
//! Palettes", "DS Video OBJs", "DS Master Brightness".

use crate::{
    WIDTH,
    vram::{Region, Vram},
};

/// Visible lines.
pub const HEIGHT: usize = 192;

/// Bit 15 of a layer pixel: something is drawn there.
pub(crate) const OPAQUE: u16 = 0x8000;

/// The memories an engine reads.
#[derive(Clone, Copy)]
pub struct Memory<'a> {
    /// VRAM.
    pub vram: &'a Vram,
    /// This engine's palettes: 512 bytes of BG colours, then 512 of OBJ.
    pub palette: &'a [u8],
    /// This engine's OAM (1 KiB).
    pub oam: &'a [u8],
    /// The 3D engine, for engine A's BG0.
    pub gpu3d: Option<&'a crate::Gpu3d>,
}

impl Memory<'_> {
    #[inline]
    pub(crate) fn palette(&self, index: usize) -> u16 {
        let at = (index * 2) & 0x3FE;
        u16::from_le_bytes([self.palette[at], self.palette[at + 1]])
    }

    #[inline]
    pub(crate) fn oam16(&self, offset: usize) -> u16 {
        u16::from_le_bytes([self.oam[offset & 0x3FF], self.oam[(offset + 1) & 0x3FF]])
    }
}

/// One engine's registers, line buffers and framebuffer.
pub struct Engine {
    engine_a: bool,
    pub(crate) regs: [u16; 0x38],
    /// The internal affine reference points of BG2 and BG3: latched from
    /// BGxX/BGxY on writes and at VBlank, advanced by PB/PD every line.
    pub(crate) affine: [[i32; 2]; 2],
    framebuffer: Box<[u32]>,
    pub(crate) lines: crate::layers::Lines,
}

impl Engine {
    /// Engine A (`engine_a`) or B, with zeroed registers.
    #[must_use]
    pub fn new(engine_a: bool) -> Self {
        Self {
            engine_a,
            regs: [0; 0x38],
            affine: [[0; 2]; 2],
            framebuffer: vec![0xFF00_0000; WIDTH * HEIGHT].into_boxed_slice(),
            lines: crate::layers::Lines::default(),
        }
    }

    /// Whether this is engine A.
    #[must_use]
    pub fn is_engine_a(&self) -> bool {
        self.engine_a
    }

    /// The 256×192 picture, `0xFFRRGGBB`.
    #[must_use]
    pub fn framebuffer(&self) -> &[u32] {
        &self.framebuffer
    }

    /// The VRAM regions this engine draws from: BG, OBJ, BG extended
    /// palettes, OBJ extended palettes.
    pub(crate) fn regions(&self) -> [Region; 4] {
        if self.engine_a {
            [Region::BgA, Region::ObjA, Region::BgExtPaletteA, Region::ObjExtPaletteA]
        } else {
            [Region::BgB, Region::ObjB, Region::BgExtPaletteB, Region::ObjExtPaletteB]
        }
    }

    // ── Registers ───────────────────────────────────────────────────────

    #[inline]
    pub(crate) fn reg(&self, offset: usize) -> u16 {
        self.regs[offset >> 1]
    }

    pub(crate) fn reg32(&self, offset: usize) -> u32 {
        u32::from(self.regs[offset >> 1]) | u32::from(self.regs[(offset >> 1) + 1]) << 16
    }

    /// DISPCNT.
    #[must_use]
    pub fn dispcnt(&self) -> u32 {
        self.reg32(0)
    }

    /// Reads the register word at `offset` (word-aligned, `0x00`–`0x6C`).
    /// Write-only registers read as 0.
    #[must_use]
    pub fn read32(&self, offset: u32) -> u32 {
        let offset = offset as usize & 0x7C;
        let readable = |o: usize| match o {
            0x00..=0x0E | 0x48 | 0x4A | 0x50 | 0x52 | 0x6C => true,
            0x60 | 0x64 | 0x66 => self.engine_a,
            _ => false,
        };
        let half = |o: usize| if readable(o) { u32::from(self.regs[o >> 1]) } else { 0 };
        half(offset) | half(offset + 2) << 16
    }

    /// Writes the bytes of `value` selected by `mask` to the register word
    /// at `offset`.
    pub fn write32(&mut self, offset: u32, value: u32, mask: u32) {
        let offset = offset as usize & 0x7C;
        for (half, shift) in [(offset, 0), (offset + 2, 16)] {
            let m = (mask >> shift) as u16;
            if m == 0 {
                continue;
            }
            let reg = &mut self.regs[half >> 1];
            *reg = (*reg & !m) | ((value >> shift) as u16 & m);
            // Writing BGxX/BGxY reloads the internal reference point.
            match half {
                0x28 | 0x2A => self.affine[0][0] = sign_extend_28(self.reg32(0x28)),
                0x2C | 0x2E => self.affine[0][1] = sign_extend_28(self.reg32(0x2C)),
                0x38 | 0x3A => self.affine[1][0] = sign_extend_28(self.reg32(0x38)),
                0x3C | 0x3E => self.affine[1][1] = sign_extend_28(self.reg32(0x3C)),
                _ => {}
            }
        }
    }

    // ── Rendering ───────────────────────────────────────────────────────

    /// VBlank started: the affine reference points reload.
    pub fn vblank(&mut self) {
        self.affine[0] = [sign_extend_28(self.reg32(0x28)), sign_extend_28(self.reg32(0x2C))];
        self.affine[1] = [sign_extend_28(self.reg32(0x38)), sign_extend_28(self.reg32(0x3C))];
    }

    /// Draws visible line `line`. `powered` is the engine's POWCNT1 bit;
    /// an unpowered engine shows black.
    pub fn render_line(&mut self, line: usize, powered: bool, memory: &Memory<'_>) {
        if line >= HEIGHT {
            return;
        }
        let mut rgb = [0u16; WIDTH];
        let dispcnt = self.dispcnt();
        let mode = (dispcnt >> 16) & if self.engine_a { 3 } else { 1 };
        if !powered {
            rgb.fill(0);
        } else if dispcnt & (1 << 7) != 0 {
            rgb.fill(0x7FFF); // forced blank: white
        } else {
            match mode {
                0 => rgb.fill(0x7FFF),
                1 => self.render_layers(line, memory, &mut rgb),
                2 => {
                    let base = ((dispcnt >> 18) & 3) as usize * 0x2_0000 + line * WIDTH * 2;
                    for (x, pixel) in rgb.iter_mut().enumerate() {
                        *pixel = memory.vram.read16(Region::Lcdc, base + x * 2);
                    }
                }
                _ => rgb.fill(0),
            }
        }
        let bright = self.reg(0x6C);
        let row = &mut self.framebuffer[line * WIDTH..(line + 1) * WIDTH];
        for (out, &color) in row.iter_mut().zip(&rgb) {
            *out = to_argb(brightness(color, bright));
        }
        // The reference points move by PB/PD every line.
        for (bg, base) in [(0, 0x20), (1, 0x30)] {
            self.affine[bg][0] += i32::from(self.reg(base + 2) as i16);
            self.affine[bg][1] += i32::from(self.reg(base + 6) as i16);
        }
    }

    /// Fills the framebuffer with black (both engines off, or the LCDs).
    pub fn clear(&mut self) {
        self.framebuffer.fill(0xFF00_0000);
    }
}

fn sign_extend_28(value: u32) -> i32 {
    ((value << 4) as i32) >> 4
}

/// Widens a 15-bit colour to 6-bit channels (a non-zero channel gets its
/// low bit set, as the LCD does) and applies master brightness.
fn brightness(color: u16, control: u16) -> [u32; 3] {
    let factor = u32::from(control & 0x1F).min(16);
    let widen = |c: u16| {
        let c = u32::from(c & 0x1F) << 1;
        if c != 0 { c | 1 } else { 0 }
    };
    let mut channels = [widen(color), widen(color >> 5), widen(color >> 10)];
    for c in &mut channels {
        match control >> 14 {
            1 => *c += (63 - *c) * factor / 16,
            2 => *c -= *c * factor / 16,
            _ => {}
        }
    }
    channels
}

/// 6-bit channels to `0xFFRRGGBB`.
fn to_argb([r, g, b]: [u32; 3]) -> u32 {
    let scale = |c: u32| (c << 2) | (c >> 4);
    0xFF00_0000 | scale(r) << 16 | scale(g) << 8 | scale(b)
}

// The line buffers are scratch, rewritten for every line drawn.
nds_state::fields!(Engine { regs, affine, framebuffer });

#[cfg(test)]
mod tests {
    use super::{brightness, to_argb};

    #[test]
    fn colour_conversion_and_master_brightness() {
        assert_eq!(to_argb(brightness(0x7FFF, 0)), 0xFFFF_FFFF);
        assert_eq!(to_argb(brightness(0x001F, 0)), 0xFFFF_0000);
        assert_eq!(to_argb(brightness(0, 0)), 0xFF00_0000);
        assert_eq!(to_argb(brightness(0, 0x4010)), 0xFFFF_FFFF, "fully brightened");
        assert_eq!(to_argb(brightness(0x7FFF, 0x8010)), 0xFF00_0000, "fully darkened");
    }
}
