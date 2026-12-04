//! Texel fetches for one polygon's TEXIMAGE_PARAM and PLTT_BASE.
//!
//! | TEXIMAGE_PARAM bits | Meaning |
//! |---|---|
//! | 0–15 | Address in texture VRAM / 8 |
//! | 16, 17 | Repeat S, T (else clamp) |
//! | 18, 19 | Flip S, T on every other repeat |
//! | 20–22, 23–25 | Width, height: 8 << n |
//! | 26–28 | Format: 0 none, 1 A3I5, 2 4 colours, 3 16 colours, 4 256 colours, 5 4×4 compressed, 6 A5I3, 7 direct colour |
//! | 29 | Palette colour 0 is transparent (formats 2–4) |
//! | 30–31 | Texture coordinate transformation (the geometry engine's) |
//!
//! PLTT_BASE counts in 16 bytes (8 for the 4-colour format) in texture
//! palette VRAM. A 4×4 compressed texture's blocks are 32-bit words of 2-bit
//! indices; each block's 16-bit palette word is in slot 1, at `0x2_0000` +
//! block offset / 2 for blocks in slot 0 and `0x3_0000` + (offset −
//! `0x4_0000`) / 2 for blocks in slot 2. Its bits 0–13 are the palette
//! offset in 4 bytes and 14–15 the mode: 0 three colours and transparent,
//! 1 colours 0, 1, their average and transparent, 2 four colours, 3
//! colours 0, 1 and two mixes (5:3, 3:5).
//!
//! Colours come out with 6-bit channels and a 5-bit alpha (0 transparent).
//!
//! Reference: GBATEK "DS 3D Texture Attributes", "DS 3D Texture Formats".

use super::geometry::widen;
use crate::vram::{Region, Vram};

/// A texel: red, green, blue (0–63) and alpha (0–31).
pub(crate) type Texel = [i32; 4];

/// A texture as one polygon uses it.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Texture {
    address: usize,
    width: i32,
    height: i32,
    format: u32,
    repeat: [bool; 2],
    flip: [bool; 2],
    transparent0: bool,
    palette: usize,
}

impl Texture {
    /// The texture of `params`, or `None` for format 0.
    pub(crate) fn new(params: u32, palette_base: u32) -> Option<Self> {
        let format = params >> 26 & 7;
        if format == 0 {
            return None;
        }
        let palette_base = palette_base as usize & 0x1FFF;
        Some(Self {
            address: (params as usize & 0xFFFF) * 8,
            width: 8 << (params >> 20 & 7),
            height: 8 << (params >> 23 & 7),
            format,
            repeat: [params & 1 << 16 != 0, params & 1 << 17 != 0],
            flip: [params & 1 << 18 != 0, params & 1 << 19 != 0],
            transparent0: params & 1 << 29 != 0,
            palette: if format == 2 { palette_base * 8 } else { palette_base * 16 },
        })
    }

    fn wrap(coordinate: i32, size: i32, repeat: bool, flip: bool) -> i32 {
        if !repeat {
            coordinate.clamp(0, size - 1)
        } else if flip {
            let period = coordinate & (size * 2 - 1);
            if period < size { period } else { size * 2 - 1 - period }
        } else {
            coordinate & (size - 1)
        }
    }

    fn color(vram: &Vram, at: usize) -> Texel {
        let c = u32::from(vram.read16(Region::TexturePalette, at));
        [widen(c), widen(c >> 5), widen(c >> 10), 31]
    }

    fn indexed(&self, vram: &Vram, index: usize) -> Texel {
        if index == 0 && self.transparent0 {
            return [0; 4];
        }
        Self::color(vram, self.palette + index * 2)
    }

    /// The texel at (`s`, `t`), in texels.
    pub(crate) fn sample(&self, vram: &Vram, s: i32, t: i32) -> Texel {
        let s = Self::wrap(s, self.width, self.repeat[0], self.flip[0]);
        let t = Self::wrap(t, self.height, self.repeat[1], self.flip[1]);
        let texel = (t * self.width + s) as usize;
        let byte = |offset: usize| vram.read8(Region::Texture, self.address + offset);
        match self.format {
            1 => {
                let value = byte(texel);
                let alpha = i32::from(value >> 5);
                let mut out = Self::color(vram, self.palette + usize::from(value & 0x1F) * 2);
                out[3] = alpha * 4 + alpha / 2;
                out
            }
            2 => self.indexed(vram, usize::from(byte(texel / 4) >> ((texel & 3) * 2) & 3)),
            3 => self.indexed(vram, usize::from(byte(texel / 2) >> ((texel & 1) * 4) & 0xF)),
            4 => self.indexed(vram, usize::from(byte(texel))),
            5 => self.compressed(vram, s, t),
            6 => {
                let value = byte(texel);
                let mut out = Self::color(vram, self.palette + usize::from(value & 7) * 2);
                out[3] = i32::from(value >> 3);
                out
            }
            _ => {
                let c = u32::from(vram.read16(Region::Texture, self.address + texel * 2));
                [widen(c), widen(c >> 5), widen(c >> 10), if c & 0x8000 != 0 { 31 } else { 0 }]
            }
        }
    }

    fn compressed(&self, vram: &Vram, s: i32, t: i32) -> Texel {
        let block = self.address + (((t >> 2) * (self.width >> 2) + (s >> 2)) * 4) as usize;
        let bits = u32::from(vram.read16(Region::Texture, block))
            | u32::from(vram.read16(Region::Texture, block + 2)) << 16;
        let index = (bits >> ((t & 3) * 8 + (s & 3) * 2)) & 3;
        let info_at = if block < 0x4_0000 { 0x2_0000 } else { 0x3_0000 } + (block & 0x1_FFFF) / 2;
        let info = vram.read16(Region::Texture, info_at);
        let palette = self.palette + usize::from(info & 0x3FFF) * 4;
        let mode = info >> 14;
        let color = |i: usize| Self::color(vram, palette + i * 2);
        match (mode, index) {
            (_, 0 | 1) | (2, _) | (0, 2) => color(index as usize),
            (0 | 1, _) => [0; 4],
            _ => {
                let ([r0, g0, b0, _], [r1, g1, b1, _]) = (color(0), color(1));
                let mix = |a: i32, b: i32| match (mode, index) {
                    (1, _) => (a + b) / 2,
                    (_, 2) => (a * 5 + b * 3) / 8,
                    _ => (a * 3 + b * 5) / 8,
                };
                [mix(r0, r1), mix(g0, g1), mix(b0, b1), 31]
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wrapping_modes() {
        assert_eq!(Texture::wrap(-3, 8, false, false), 0);
        assert_eq!(Texture::wrap(9, 8, false, false), 7);
        assert_eq!(Texture::wrap(9, 8, true, false), 1);
        assert_eq!(Texture::wrap(9, 8, true, true), 6);
        assert_eq!(Texture::wrap(-1, 8, true, true), 0);
    }

    #[test]
    fn sixteen_colour_texels() {
        let mut vram = Vram::new();
        vram.set_control(0, 0x83); // A → texture slot 0
        vram.set_control(4, 0x83); // E → texture palettes
        vram.set_control(0, 0x80);
        vram.set_control(4, 0x80);
        vram.cpu_write16(0x0680_0000, false, 0x2010); // texels 0 1 2 3: 0, 1, 0, 2
        vram.cpu_write16(0x0688_0002, false, 0x001F); // colour 1 red
        vram.cpu_write16(0x0688_0004, false, 0x7C00); // colour 2 blue
        vram.set_control(0, 0x83);
        vram.set_control(4, 0x83);
        // 8×8, 16 colours, colour 0 transparent.
        let texture = Texture::new(3 << 26 | 1 << 29, 0).unwrap();
        assert_eq!(texture.sample(&vram, 0, 0), [0, 0, 0, 0]);
        assert_eq!(texture.sample(&vram, 1, 0), [63, 0, 0, 31]);
        assert_eq!(texture.sample(&vram, 3, 0), [0, 0, 63, 31]);
    }
}
