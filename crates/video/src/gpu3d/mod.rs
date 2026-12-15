//! The 3D engine: the geometry engine ([`geometry`]) turns commands into
//! polygons, and at line [`RENDER_LINE`] (in VBlank) the rendering engine ([`render`]) draws the
//! polygons of the last swap. The picture is engine A's BG0 during the
//! next frame (DISPCNT bit 3).
//!
//! | Address | Register |
//! |---|---|
//! | `0x0400_0060` | DISP3DCNT: 0 texturing, 1 highlight (else toon) shading, 2 alpha test, 3 alpha blending, 4 anti-aliasing (not emulated), 5 edge marking, 6 fog alpha only, 7 fog, 8–11 fog depth shift, 12 colour buffer underflow (ack), 13 polygon/vertex RAM overflow (write 1 to ack), 14 rear plane is the clear image |
//! | `0x0400_0320` | RDLINES_COUNT: reads 46 (the renderer keeps up) |
//! | `0x0400_0330`–`0x033E` | EDGE_COLOR: 8 colours, one per 8 polygon IDs |
//! | `0x0400_0340` | ALPHA_TEST_REF: 0–4 |
//! | `0x0400_0350` | CLEAR_COLOR: 0–14 colour, 15 fog, 16–20 alpha, 24–29 polygon ID |
//! | `0x0400_0354` | CLEAR_DEPTH (0–14), `0x0356` CLRIMAGE_OFFSET: 0–7 x, 8–15 y |
//! | `0x0400_0358` | FOG_COLOR: 0–14 colour, 16–20 alpha |
//! | `0x0400_035C` | FOG_OFFSET: 0–14 |
//! | `0x0400_0360`–`0x037F` | FOG_TABLE: 32 densities (0–127) |
//! | `0x0400_0380`–`0x03BF` | TOON_TABLE: 32 colours |
//! | `0x0400_0400`–`0x043F` | GXFIFO: packed commands and parameters |
//! | `0x0400_0440`–`0x05FF` | Command ports, one word per command |
//! | `0x0400_0600` | GXSTAT: 0 test busy (0), 1 box test result, 8–12 position stack level, 13 projection stack level, 14 stack busy (0), 15 stack overflow/underflow (write 1 to ack), 16–24 FIFO entries, 25 FIFO less than half full, 26 FIFO empty, 27 geometry engine busy, 30–31 FIFO IRQ (1 less than half full, 2 empty) |
//! | `0x0400_0604` | RAM_COUNT: 0–11 polygons, 16–28 vertices |
//! | `0x0400_0610` | DISP_1DOT_DEPTH (ignored) |
//! | `0x0400_0620`–`0x062C` | POS_RESULT: x, y, z, w |
//! | `0x0400_0630`–`0x0634` | VEC_RESULT: x, y, z (16-bit) |
//! | `0x0400_0640`–`0x067C` | CLIPMTX_RESULT: the clip matrix |
//! | `0x0400_0680`–`0x06A0` | VECMTX_RESULT: the vector matrix's 3×3 |
//!
//! Commands run as soon as their parameters are in, so the FIFO only fills
//! while a swap waits for VBlank; the GXFIFO DMA (ARM9 timing 7) feeds it
//! 112 words at a time while it is less than half full.
//!
//! Reference: GBATEK "DS 3D Overview", "DS 3D I/O Map", "DS 3D Display
//! Control", "DS 3D Status".

mod clip;
mod geometry;
mod render;
mod texture;

use crate::{HEIGHT, WIDTH, vram::Vram};
use geometry::{FIFO_SIZE, Geometry};
use render::Renderer;

/// The line the rendering engine starts the next frame on. The hardware
/// draws 48 lines ahead of the display, so the frame starts in VBlank,
/// after the game's VBlank handler: games upload that frame's textures
/// and palettes then (into VRAM the polygons of the swap already point
/// at), and a frame drawn at the swap reads what was there before.
/// Reference: melonDS (`GPU3D::VCount215`), GBATEK "DS 3D Rendering".
pub const RENDER_LINE: u16 = 215;

/// A vertex: clip coordinates (20.12), colour (6-bit channels), texture
/// coordinates (12.4), then, once its polygon is stored, the screen
/// position (y down) and the depth value.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Vertex {
    clip: [i32; 4],
    color: [i32; 3],
    tex: [i32; 2],
    screen: [i32; 2],
    depth: i32,
}

/// A polygon in polygon RAM, with the attributes latched for it.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Polygon {
    vertices: clip::Vertices,
    /// POLYGON_ATTR.
    attr: u32,
    tex_params: u32,
    palette_base: u32,
    w_buffer: bool,
    translucent: bool,
    /// The first and last screen lines it touches.
    top: i32,
    bottom: i32,
}

/// The rendering registers.
#[derive(Clone, Debug)]
pub(crate) struct Registers {
    disp3dcnt: u16,
    edge_colors: [u16; 8],
    alpha_ref: u8,
    clear_color: u32,
    clear_depth: u16,
    clear_offset: u16,
    fog_color: u32,
    fog_offset: u16,
    fog_table: [u8; 32],
    toon_table: [u16; 32],
}

impl Default for Registers {
    fn default() -> Self {
        Self {
            disp3dcnt: 0,
            edge_colors: [0; 8],
            alpha_ref: 0,
            clear_color: 0,
            clear_depth: 0x7FFF,
            clear_offset: 0,
            fog_color: 0,
            fog_offset: 0,
            fog_table: [0; 32],
            toon_table: [0; 32],
        }
    }
}

/// The 3D engine.
#[derive(Clone)]
pub struct Gpu3d {
    geometry: Box<Geometry>,
    renderer: Renderer,
    regs: Registers,
    /// GXSTAT bits 30–31.
    irq_mode: u32,
    /// The picture: RGB555, bit 15 set where something is drawn.
    color: Box<[u16]>,
    /// Its alpha, 0–31.
    alpha: Box<[u8]>,
    /// A register the picture depends on changed since it was drawn.
    stale: bool,
    /// The last picture had polygons.
    drew_polygons: bool,
}

impl Default for Gpu3d {
    fn default() -> Self {
        Self::new()
    }
}

impl std::fmt::Debug for Gpu3d {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Gpu3d").field("regs", &self.regs).finish_non_exhaustive()
    }
}

impl Gpu3d {
    /// The engine after reset: nothing drawn.
    #[must_use]
    pub fn new() -> Self {
        Self {
            geometry: Box::default(),
            renderer: Renderer::default(),
            regs: Registers::default(),
            irq_mode: 0,
            color: vec![0; WIDTH * HEIGHT].into_boxed_slice(),
            alpha: vec![0; WIDTH * HEIGHT].into_boxed_slice(),
            stale: true,
            drew_polygons: false,
        }
    }

    // ── Registers ───────────────────────────────────────────────────────

    /// DISP3DCNT.
    #[must_use]
    pub fn disp3dcnt(&self) -> u16 {
        self.regs.disp3dcnt | if self.geometry.overflow { 0x2000 } else { 0 }
    }

    /// Writes the bytes of DISP3DCNT selected by `mask`.
    pub fn set_disp3dcnt(&mut self, value: u16, mask: u16) {
        if value & mask & 0x2000 != 0 {
            self.geometry.overflow = false;
        }
        let mask = mask & 0x4FFF;
        self.regs.disp3dcnt = (self.regs.disp3dcnt & !mask) | (value & mask);
        self.stale = true;
    }

    /// Reads the register word at `offset` from `0x0400_0000`
    /// (`0x320`–`0x6A0`, word-aligned). Write-only registers read 0.
    pub fn read32(&mut self, offset: u32) -> u32 {
        let g = &mut self.geometry;
        match offset {
            0x320 => 46,
            0x600 => self.gxstat(),
            0x604 => {
                let (polygons, vertices) = g.ram_count();
                polygons as u32 | (vertices as u32) << 16
            }
            0x620..=0x62C => g.position_result[(offset as usize - 0x620) / 4] as u32,
            0x630..=0x634 => {
                let i = (offset as usize - 0x630) / 2;
                let half = |i: usize| g.vector_result.get(i).map_or(0, |&v| u32::from(v as u16));
                half(i) | half(i + 1) << 16
            }
            0x640..=0x67C => g.clip()[(offset as usize - 0x640) / 4] as u32,
            0x680..=0x6A0 => {
                let i = (offset as usize - 0x680) / 4;
                g.vector_matrix()[i / 3 * 4 + i % 3] as u32
            }
            _ => 0,
        }
    }

    fn gxstat(&self) -> u32 {
        let g = &self.geometry;
        let count = g.fifo_len();
        u32::from(g.box_result) << 1
            | (g.position_sp & 0x1F) << 8
            | (g.projection_sp & 1) << 13
            | u32::from(g.stack_error) << 15
            | (count.min(FIFO_SIZE) as u32) << 16
            | u32::from(count < FIFO_SIZE / 2) << 25
            | u32::from(count == 0) << 26
            | u32::from(g.swap_pending || count > 0) << 27
            | self.irq_mode << 30
    }

    /// Writes the bytes of `value` selected by `mask` to the register word
    /// at `offset` from `0x0400_0000` (`0x320`–`0x6A0`).
    pub fn write32(&mut self, offset: u32, value: u32, mask: u32) {
        let merge = |old: u32| (old & !mask) | (value & mask);
        let regs = &mut self.regs;
        match offset {
            0x400..=0x43C => self.geometry.write_fifo(value),
            0x440..=0x5FC => self.geometry.write_port(offset, value),
            0x600 => {
                if value & mask & 0x8000 != 0 {
                    self.geometry.stack_error = false;
                }
                if mask & 0xC000_0000 != 0 {
                    self.irq_mode = value >> 30;
                }
            }
            0x330..=0x33C => {
                let i = (offset as usize - 0x330) / 2;
                for (half, shift) in [(i, 0), (i + 1, 16)] {
                    let old = u32::from(regs.edge_colors[half]) << shift;
                    regs.edge_colors[half] = ((merge(old) >> shift) & 0x7FFF) as u16;
                }
            }
            0x340 => regs.alpha_ref = (merge(regs.alpha_ref.into()) & 0x1F) as u8,
            0x350 => regs.clear_color = merge(regs.clear_color) & 0x3F1F_FFFF,
            0x354 => {
                let word = merge(u32::from(regs.clear_depth) | u32::from(regs.clear_offset) << 16);
                regs.clear_depth = (word & 0x7FFF) as u16;
                regs.clear_offset = (word >> 16) as u16;
            }
            0x358 => regs.fog_color = merge(regs.fog_color) & 0x001F_7FFF,
            0x35C => regs.fog_offset = (merge(regs.fog_offset.into()) & 0x7FFF) as u16,
            0x360..=0x37C => {
                let at = offset as usize - 0x360;
                let old =
                    u32::from_le_bytes(regs.fog_table[at..at + 4].try_into().unwrap_or([0; 4]));
                regs.fog_table[at..at + 4]
                    .copy_from_slice(&(merge(old) & 0x7F7F_7F7F).to_le_bytes());
            }
            0x380..=0x3BC => {
                let i = (offset as usize - 0x380) / 2;
                let old = u32::from(regs.toon_table[i]) | u32::from(regs.toon_table[i + 1]) << 16;
                let word = merge(old);
                regs.toon_table[i] = (word & 0x7FFF) as u16;
                regs.toon_table[i + 1] = (word >> 16 & 0x7FFF) as u16;
            }
            _ => return,
        }
        if offset < 0x400 {
            self.stale = true;
        }
    }

    // ── FIFO ────────────────────────────────────────────────────────────

    /// The FIFO is less than half full: a GXFIFO DMA may feed it.
    #[must_use]
    pub fn wants_data(&self) -> bool {
        self.geometry.fifo_len() < FIFO_SIZE / 2
    }

    /// Whether the GXFIFO IRQ condition GXSTAT asks for holds.
    #[must_use]
    pub fn irq(&self) -> bool {
        let count = self.geometry.fifo_len();
        match self.irq_mode {
            1 => count < FIFO_SIZE / 2,
            2 => count == 0,
            _ => false,
        }
    }

    // ── Frame ───────────────────────────────────────────────────────────

    /// VBlank: a pending swap hands its polygons over (they are drawn at
    /// [`RENDER_LINE`]).
    pub fn vblank(&mut self) {
        self.geometry.vblank();
    }

    /// Draws the polygons of the last swap for the next frame, when the
    /// engine is powered (`render`). The system calls it at
    /// [`RENDER_LINE`], with VRAM as the game left it after its VBlank work.
    pub fn render(&mut self, vram: &Vram, render: bool) {
        if !render {
            return;
        }
        let polygons = &self.geometry.rendering;
        // Without polygons the picture is the rear plane: drawn again only
        // when something it depends on changed.
        let clear_image = self.regs.disp3dcnt & 0x4000 != 0;
        if polygons.is_empty() && !self.drew_polygons && !self.stale && !clear_image {
            return;
        }
        let manual_sort = self.geometry.rendering_params & 1 != 0;
        self.renderer.render(
            polygons,
            manual_sort,
            &self.regs,
            vram,
            &mut self.color,
            &mut self.alpha,
        );
        self.drew_polygons = !polygons.is_empty();
        self.stale = false;
    }

    /// Line `y` of the picture: colours (RGB555, bit 15 = drawn) and alpha.
    #[must_use]
    pub fn line(&self, y: usize) -> (&[u16], &[u8]) {
        let range = y * WIDTH..(y + 1) * WIDTH;
        (&self.color[range.clone()], &self.alpha[range])
    }
}

nds_state::fields!(Vertex { clip, color, tex, screen, depth });
nds_state::fields!(Polygon {
    vertices,
    attr,
    tex_params,
    palette_base,
    w_buffer,
    translucent,
    top,
    bottom
});
nds_state::fields!(Registers {
    disp3dcnt,
    edge_colors,
    alpha_ref,
    clear_color,
    clear_depth,
    clear_offset,
    fog_color,
    fog_offset,
    fog_table,
    toon_table,
});
// The renderer's buffers are scratch, cleared for every picture drawn.
nds_state::fields!(Gpu3d { geometry, regs, irq_mode, color, alpha, stale, drew_polygons });

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_red_triangle_is_drawn_after_the_swap() {
        let mut gpu = Gpu3d::new();
        let vram = Vram::new();
        let mut port = |command: u32, value: u32| gpu.write32(0x400 + command * 4, value, !0);
        port(0x29, 0x001F_00C0); // opaque, both sides
        port(0x20, 0x001F); // red
        port(0x40, 0); // triangles
        for (xy, z) in [(0x0000_F000u32, 0), (0x0000_1000, 0), (0x1000_0000, 0)] {
            port(0x23, xy);
            port(0x23, z);
        }
        port(0x50, 0);
        gpu.vblank();
        gpu.render(&vram, true);
        let (color, alpha) = gpu.line(90);
        assert_eq!(color[128], 0x801F);
        assert_eq!(alpha[128], 31);
        assert_eq!(color[2], 0, "outside the triangle: the clear colour's alpha is 0");
        let (top, _) = gpu.line(0);
        assert_eq!(top[10], 0);
    }

    #[test]
    fn gxstat_and_tests() {
        let mut gpu = Gpu3d::new();
        assert_eq!(gpu.read32(0x600) >> 25 & 3, 3, "empty and less than half full");
        gpu.write32(0x600, 2 << 30, !0);
        assert!(gpu.irq());
        // POS_TEST with the identity: the point itself.
        gpu.write32(0x5C4, 0x2000_1000, !0);
        gpu.write32(0x5C4, 0x3000, !0);
        assert_eq!(
            [0x620, 0x624, 0x628, 0x62C].map(|o| gpu.read32(o)),
            [0x1000, 0x2000, 0x3000, 0x1000]
        );
        // BOX_TEST: a box around the origin is inside, one far right is not.
        gpu.write32(0x5C0, 0xF800_F800, !0);
        gpu.write32(0x5C0, 0x1000_F800, !0);
        gpu.write32(0x5C0, 0x1000_1000, !0);
        assert_eq!(gpu.read32(0x600) >> 1 & 1, 1);
        gpu.write32(0x5C0, 0x0000_4000, !0);
        gpu.write32(0x5C0, 0x1000_0000, !0);
        gpu.write32(0x5C0, 0x1000_1000, !0);
        assert_eq!(gpu.read32(0x600) >> 1 & 1, 0);
    }
}
