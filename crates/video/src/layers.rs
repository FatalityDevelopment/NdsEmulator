//! Display mode 1: the four backgrounds and the sprites, windows,
//! priorities and colour effects of one line.
//!
//! Per line: each enabled BG layer into its line buffer (text, affine,
//! extended affine with 16-bit map entries, 256-colour or direct-colour
//! bitmap, the large bitmap of mode 6; on engine A BG0 is the 3D engine's
//! picture when DISPCNT bit 3 is set, scrolled by BG0HOFS), then the
//! sprites (normal and affine, 16/256 colours, bitmap sprites, the OBJ
//! window), then the window mask, then per pixel the two topmost layers (a
//! sprite beats a BG of the same priority, a lower BG number beats a higher
//! one) and BLDCNT's effect. A translucent 3D pixel on top of a second
//! target blends by its own alpha, like a semi-transparent sprite.
//!
//! | BG mode | BG0 | BG1 | BG2 | BG3 |
//! |---|---|---|---|---|
//! | 0 | text/3D | text | text | text |
//! | 1 | text/3D | text | text | affine |
//! | 2 | text/3D | text | affine | affine |
//! | 3 | text/3D | text | text | extended |
//! | 4 | text/3D | text | affine | extended |
//! | 5 | text/3D | text | extended | extended |
//! | 6 (A) | 3D | — | large bitmap | — |
//!
//! Layer pixels are 15-bit colours with bit 15 set where something is
//! drawn.
//!
//! Reference: GBATEK "LCD VRAM Character Data", "LCD VRAM BG Screen Data
//! Format (BG Map)", "LCD OBJ - OAM Attributes", "LCD I/O Window Feature",
//! "LCD I/O Color Special Effects", "DS Video BG Modes / Control",
//! "DS Video OBJs", "DS Video Extended Palettes".

use crate::{
    WIDTH,
    engine::{Engine, Memory, OPAQUE},
};

const LAYER_OBJ: usize = 4;
const LAYER_BACKDROP: usize = 5;

/// The line buffers, kept in the engine so drawing allocates nothing.
pub(crate) struct Lines {
    bg: [[u16; WIDTH]; 4],
    obj: [u16; WIDTH],
    obj_priority: [u8; WIDTH],
    /// Bit 0: semi-transparent sprite. Bit 1: bitmap sprite (its alpha in
    /// `obj_alpha`).
    obj_flags: [u8; WIDTH],
    obj_alpha: [u8; WIDTH],
    obj_window: [bool; WIDTH],
    /// The 3D layer's alpha (0–31), where BG0 is 3D.
    alpha3d: [u8; WIDTH],
    /// The layers (bits 0–4) and effects (bit 5) each pixel's window allows.
    window: [u8; WIDTH],
}

impl Default for Lines {
    fn default() -> Self {
        Self {
            bg: [[0; WIDTH]; 4],
            obj: [0; WIDTH],
            obj_priority: [0; WIDTH],
            obj_flags: [0; WIDTH],
            obj_alpha: [0; WIDTH],
            obj_window: [false; WIDTH],
            alpha3d: [0; WIDTH],
            window: [0; WIDTH],
        }
    }
}

/// Sprite sizes by shape (attribute 0 bits 14–15) and size (attribute 1
/// bits 14–15).
const OBJ_SIZES: [[(usize, usize); 4]; 4] = [
    [(8, 8), (16, 16), (32, 32), (64, 64)],
    [(16, 8), (32, 8), (32, 16), (64, 32)],
    [(8, 16), (8, 32), (16, 32), (32, 64)],
    [(8, 8); 4],
];

/// The kind of a background layer in the current BG mode.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    None,
    Text,
    Affine,
    Extended,
    LargeBitmap,
    ThreeD,
}

impl Engine {
    fn bg_kind(&self, bg: usize, mode: u32) -> Kind {
        let dispcnt = self.dispcnt();
        if bg == 0 && self.is_engine_a() && (dispcnt & 8 != 0 || mode == 6) {
            return Kind::ThreeD;
        }
        match (bg, mode) {
            (0 | 1, 6) if bg == 1 => Kind::None,
            (0 | 1, _) => Kind::Text,
            (2, 0 | 1 | 3) | (3, 0) => Kind::Text,
            (2, 2 | 4) | (3, 1 | 2) => Kind::Affine,
            (2, 5) | (3, 3..=5) => Kind::Extended,
            (2, 6) if self.is_engine_a() => Kind::LargeBitmap,
            _ => Kind::None,
        }
    }

    fn bgcnt(&self, bg: usize) -> u16 {
        self.reg(0x08 + bg * 2)
    }

    fn char_base(&self, bgcnt: u16) -> usize {
        let mut base = usize::from((bgcnt >> 2) & 0xF) * 0x4000;
        if self.is_engine_a() {
            base += ((self.dispcnt() >> 24) & 7) as usize * 0x1_0000;
        }
        base
    }

    fn screen_base(&self, bgcnt: u16) -> usize {
        let mut base = usize::from((bgcnt >> 8) & 0x1F) * 0x800;
        if self.is_engine_a() {
            base += ((self.dispcnt() >> 27) & 7) as usize * 0x1_0000;
        }
        base
    }

    /// Draws the layers of `line` and composes them into `rgb`.
    pub(crate) fn render_layers(&mut self, line: usize, mem: &Memory<'_>, rgb: &mut [u16; WIDTH]) {
        let dispcnt = self.dispcnt();
        let mode = dispcnt & 7;
        for bg in 0..4 {
            self.lines.bg[bg].fill(0);
            if dispcnt & (0x100 << bg) == 0 {
                continue;
            }
            match self.bg_kind(bg, mode) {
                Kind::Text => self.text(bg, line, mem),
                Kind::Affine => self.affine_bg(bg, mem),
                Kind::Extended => self.extended(bg, mem),
                Kind::LargeBitmap => self.large_bitmap(mem),
                Kind::ThreeD => self.three_d(line, mem),
                Kind::None => {}
            }
        }
        self.lines.obj.fill(0);
        self.lines.obj_window.fill(false);
        if dispcnt & 0x1000 != 0 {
            self.objects(line, mem);
        }
        self.window_mask(line);
        // Composing with or without the 3D layer's own blending, chosen
        // once per line so the 2D-only path pays nothing for it.
        if self.bg_kind(0, mode) == Kind::ThreeD {
            self.compose::<true>(mem, rgb);
        } else {
            self.compose::<false>(mem, rgb);
        }
    }

    // ── Backgrounds ─────────────────────────────────────────────────────

    /// BG0 as the 3D engine's picture, scrolled by BG0HOFS.
    fn three_d(&mut self, line: usize, mem: &Memory<'_>) {
        let Some(gpu3d) = mem.gpu3d else { return };
        let (color, alpha) = gpu3d.line(line);
        let hofs = usize::from(self.reg(0x10) & 0x1FF);
        for x in 0..WIDTH {
            // A 512-dot wide layer: the right half is empty.
            let sx = (x + hofs) & 0x1FF;
            if sx < WIDTH {
                self.lines.bg[0][x] = color[sx];
                self.lines.alpha3d[x] = alpha[sx];
            }
        }
    }

    fn ext_palette_color(&self, mem: &Memory<'_>, bg: usize, palette: usize, index: usize) -> u16 {
        let mut slot = bg;
        if bg < 2 && self.bgcnt(bg) & 0x2000 != 0 {
            slot += 2;
        }
        mem.vram.read16(self.regions()[2], slot * 0x2000 + palette * 512 + index * 2)
    }

    fn text(&mut self, bg: usize, line: usize, mem: &Memory<'_>) {
        let bgcnt = self.bgcnt(bg);
        let region = self.regions()[0];
        let hofs = usize::from(self.reg(0x10 + bg * 4) & 0x1FF);
        let vofs = usize::from(self.reg(0x12 + bg * 4) & 0x1FF);
        let mosaic = self.reg(0x4C);
        let (mosaic_h, mosaic_v) = if bgcnt & 0x40 != 0 {
            (usize::from(mosaic & 0xF) + 1, usize::from((mosaic >> 4) & 0xF) + 1)
        } else {
            (1, 1)
        };
        let size = bgcnt >> 14;
        let wide = size & 1 != 0;
        let width_mask = if wide { 511 } else { 255 };
        let height_mask = if size & 2 != 0 { 511 } else { 255 };
        let color256 = bgcnt & 0x80 != 0;
        let ext_palette = color256 && self.dispcnt() & (1 << 30) != 0;
        let (char_base, screen_base) = (self.char_base(bgcnt), self.screen_base(bgcnt));
        let sy = (line - line % mosaic_v + vofs) & height_mask;
        for x in 0..WIDTH {
            let sx = (x - x % mosaic_h + hofs) & width_mask;
            // 32×32-entry blocks (2 KiB); a 512-wide map puts the right half next.
            let block = (sx >> 8) + (sy >> 8) * if wide { 2 } else { 1 };
            let entry_at =
                screen_base + block * 0x800 + ((sy & 0xFF) >> 3) * 64 + ((sx & 0xFF) >> 3) * 2;
            let entry = mem.vram.read16(region, entry_at);
            let tile = usize::from(entry & 0x3FF);
            let tx = if entry & 0x400 != 0 { 7 - (sx & 7) } else { sx & 7 };
            let ty = if entry & 0x800 != 0 { 7 - (sy & 7) } else { sy & 7 };
            let palette = usize::from(entry >> 12);
            let color = if color256 {
                let index =
                    usize::from(mem.vram.read8(region, char_base + tile * 64 + ty * 8 + tx));
                if index == 0 {
                    continue;
                }
                if ext_palette {
                    self.ext_palette_color(mem, bg, palette, index)
                } else {
                    mem.palette(index)
                }
            } else {
                let byte = mem.vram.read8(region, char_base + tile * 32 + ty * 4 + tx / 2);
                let index = usize::from(if tx & 1 != 0 { byte >> 4 } else { byte & 0xF });
                if index == 0 {
                    continue;
                }
                mem.palette(palette * 16 + index)
            };
            self.lines.bg[bg][x] = color | OPAQUE;
        }
    }

    /// The texture coordinates of each pixel of an affine layer, or `None`
    /// outside a non-wrapping layer.
    fn affine_coords(
        &self,
        bg: usize,
        width: i32,
        height: i32,
    ) -> impl Iterator<Item = Option<(usize, usize)>> {
        let base = if bg == 2 { 0x20 } else { 0x30 };
        let pa = i32::from(self.reg(base) as i16);
        let pc = i32::from(self.reg(base + 4) as i16);
        let [ref_x, ref_y] = self.affine[bg - 2];
        let wrap = self.bgcnt(bg) & 0x2000 != 0;
        (0..WIDTH as i32).map(move |x| {
            let (mut tx, mut ty) = ((ref_x + pa * x) >> 8, (ref_y + pc * x) >> 8);
            if wrap {
                tx &= width - 1;
                ty &= height - 1;
            } else if !(0..width).contains(&tx) || !(0..height).contains(&ty) {
                return None;
            }
            Some((tx as usize, ty as usize))
        })
    }

    fn affine_bg(&mut self, bg: usize, mem: &Memory<'_>) {
        let bgcnt = self.bgcnt(bg);
        let region = self.regions()[0];
        let size = 128 << (bgcnt >> 14);
        let (char_base, screen_base) = (self.char_base(bgcnt), self.screen_base(bgcnt));
        let mut out = [0u16; WIDTH];
        for (x, coords) in self.affine_coords(bg, size, size).enumerate() {
            let Some((tx, ty)) = coords else { continue };
            let tile = usize::from(
                mem.vram.read8(region, screen_base + (ty >> 3) * (size as usize >> 3) + (tx >> 3)),
            );
            let index = usize::from(
                mem.vram.read8(region, char_base + tile * 64 + (ty & 7) * 8 + (tx & 7)),
            );
            if index != 0 {
                out[x] = mem.palette(index) | OPAQUE;
            }
        }
        self.lines.bg[bg] = out;
    }

    fn extended(&mut self, bg: usize, mem: &Memory<'_>) {
        let bgcnt = self.bgcnt(bg);
        let region = self.regions()[0];
        let size_code = bgcnt >> 14;
        let mut out = [0u16; WIDTH];
        if bgcnt & 0x80 == 0 {
            // Affine, with text-style 16-bit map entries and 256-colour tiles.
            let size = 128 << size_code;
            let (char_base, screen_base) = (self.char_base(bgcnt), self.screen_base(bgcnt));
            let ext_palette = self.dispcnt() & (1 << 30) != 0;
            for (x, coords) in self.affine_coords(bg, size, size).enumerate() {
                let Some((tx, ty)) = coords else { continue };
                let entry_at = screen_base + ((ty >> 3) * (size as usize >> 3) + (tx >> 3)) * 2;
                let entry = mem.vram.read16(region, entry_at);
                let px = if entry & 0x400 != 0 { 7 - (tx & 7) } else { tx & 7 };
                let py = if entry & 0x800 != 0 { 7 - (ty & 7) } else { ty & 7 };
                let tile = usize::from(entry & 0x3FF);
                let index =
                    usize::from(mem.vram.read8(region, char_base + tile * 64 + py * 8 + px));
                if index == 0 {
                    continue;
                }
                let color = if ext_palette {
                    self.ext_palette_color(mem, bg, usize::from(entry >> 12), index)
                } else {
                    mem.palette(index)
                };
                out[x] = color | OPAQUE;
            }
        } else {
            // Bitmaps start at the screen base in 16 KiB steps.
            let base = usize::from((bgcnt >> 8) & 0x1F) * 0x4000;
            let (width, height) =
                [(128, 128), (256, 256), (512, 256), (512, 512)][usize::from(size_code)];
            let direct = bgcnt & 0x04 != 0;
            for (x, coords) in self.affine_coords(bg, width, height).enumerate() {
                let Some((tx, ty)) = coords else { continue };
                let at = ty * width as usize + tx;
                if direct {
                    let color = mem.vram.read16(region, base + at * 2);
                    if color & 0x8000 != 0 {
                        out[x] = color;
                    }
                } else {
                    let index = usize::from(mem.vram.read8(region, base + at));
                    if index != 0 {
                        out[x] = mem.palette(index) | OPAQUE;
                    }
                }
            }
        }
        self.lines.bg[bg] = out;
    }

    /// Mode 6 BG2: a 512×1024 or 1024×512 256-colour bitmap filling the
    /// 512 KiB of engine A's BG VRAM.
    fn large_bitmap(&mut self, mem: &Memory<'_>) {
        let region = self.regions()[0];
        let (width, height) = if self.bgcnt(2) >> 14 == 1 { (1024, 512) } else { (512, 1024) };
        let mut out = [0u16; WIDTH];
        for (x, coords) in self.affine_coords(2, width, height).enumerate() {
            let Some((tx, ty)) = coords else { continue };
            let index = usize::from(mem.vram.read8(region, ty * width as usize + tx));
            if index != 0 {
                out[x] = mem.palette(index) | OPAQUE;
            }
        }
        self.lines.bg[2] = out;
    }

    // ── Sprites ─────────────────────────────────────────────────────────

    fn objects(&mut self, line: usize, mem: &Memory<'_>) {
        let dispcnt = self.dispcnt();
        let [_, obj_region, _, ext_region] = self.regions();
        let one_d = dispcnt & 0x10 != 0;
        let tile_shift = if one_d { 5 + ((dispcnt >> 20) & 3) as usize } else { 5 };
        let ext_palette = dispcnt & (1 << 31) != 0;
        let bitmap_1d = dispcnt & 0x40 != 0;
        let bitmap_boundary = 128 << if self.is_engine_a() { (dispcnt >> 22) & 1 } else { 0 };
        let bitmap_wide = dispcnt & 0x20 != 0;
        for i in 0..128 {
            let attr0 = mem.oam16(i * 8);
            let attr1 = mem.oam16(i * 8 + 2);
            let attr2 = mem.oam16(i * 8 + 4);
            let affine = attr0 & 0x100 != 0;
            if !affine && attr0 & 0x200 != 0 {
                continue; // hidden
            }
            let mode = (attr0 >> 10) & 3;
            let (width, height) = OBJ_SIZES[usize::from(attr0 >> 14)][usize::from(attr1 >> 14)];
            let double = affine && attr0 & 0x200 != 0;
            let (bounds_w, bounds_h) =
                if double { (width * 2, height * 2) } else { (width, height) };
            let row = (line.wrapping_sub(usize::from(attr0 & 0xFF))) & 0xFF;
            if row >= bounds_h {
                continue;
            }
            let x0 = i32::from(attr1 & 0x1FF) - if attr1 & 0x100 != 0 { 512 } else { 0 };
            let [pa, pb, pc, pd] = if affine {
                let group = usize::from((attr1 >> 9) & 0x1F) * 32;
                [6, 14, 22, 30].map(|o| i32::from(mem.oam16(group + o) as i16))
            } else {
                [0x100, 0, 0, 0x100]
            };
            let hflip = !affine && attr1 & 0x1000 != 0;
            let vflip = !affine && attr1 & 0x2000 != 0;
            let tile = usize::from(attr2 & 0x3FF);
            let priority = ((attr2 >> 10) & 3) as u8;
            let palette = usize::from(attr2 >> 12);
            let color256 = attr0 & 0x2000 != 0;
            for bx in 0..bounds_w {
                let sx = x0 + bx as i32;
                if !(0..WIDTH as i32).contains(&sx) {
                    continue;
                }
                let sx = sx as usize;
                let (tx, ty) = if affine {
                    let (cx, cy) =
                        (bx as i32 - bounds_w as i32 / 2, row as i32 - bounds_h as i32 / 2);
                    let tx = ((pa * cx + pb * cy) >> 8) + width as i32 / 2;
                    let ty = ((pc * cx + pd * cy) >> 8) + height as i32 / 2;
                    if !(0..width as i32).contains(&tx) || !(0..height as i32).contains(&ty) {
                        continue;
                    }
                    (tx as usize, ty as usize)
                } else {
                    (
                        if hflip { width - 1 - bx } else { bx },
                        if vflip { height - 1 - row } else { row },
                    )
                };
                let mut alpha = None;
                let color = if mode == 3 {
                    let at = if bitmap_1d {
                        tile * bitmap_boundary + (ty * width + tx) * 2
                    } else {
                        let (mask_x, stride) = if bitmap_wide { (0x1F, 512) } else { (0x0F, 256) };
                        (tile & mask_x) * 0x10 + (tile & !mask_x) * 0x80 + ty * stride + tx * 2
                    };
                    let color = mem.vram.read16(obj_region, at);
                    if color & 0x8000 == 0 || palette == 0 {
                        continue;
                    }
                    alpha = Some(palette as u8);
                    color
                } else {
                    let (tile_x, tile_y, px, py) = (tx >> 3, ty >> 3, tx & 7, ty & 7);
                    if color256 {
                        let at = if one_d {
                            (tile << tile_shift) + (tile_y * (width >> 3) + tile_x) * 64
                        } else {
                            ((tile & !1) + tile_y * 32 + tile_x * 2) * 32
                        };
                        let index = usize::from(mem.vram.read8(obj_region, at + py * 8 + px));
                        if index == 0 {
                            continue;
                        }
                        if ext_palette {
                            mem.vram.read16(ext_region, palette * 512 + index * 2)
                        } else {
                            mem.palette(256 + index)
                        }
                    } else {
                        let at = if one_d {
                            (tile << tile_shift) + (tile_y * (width >> 3) + tile_x) * 32
                        } else {
                            (tile + tile_y * 32 + tile_x) * 32
                        };
                        let byte = mem.vram.read8(obj_region, at + py * 4 + px / 2);
                        let index = usize::from(if px & 1 != 0 { byte >> 4 } else { byte & 0xF });
                        if index == 0 {
                            continue;
                        }
                        mem.palette(256 + palette * 16 + index)
                    }
                };
                if mode == 2 {
                    self.lines.obj_window[sx] = true;
                    continue;
                }
                let l = &mut self.lines;
                if l.obj[sx] & OPAQUE != 0 && l.obj_priority[sx] <= priority {
                    continue; // a lower-numbered sprite of no lower priority wins
                }
                l.obj[sx] = color | OPAQUE;
                l.obj_priority[sx] = priority;
                l.obj_flags[sx] = u8::from(mode == 1) | u8::from(alpha.is_some()) << 1;
                l.obj_alpha[sx] = alpha.map_or(0, |a| a + 1);
            }
        }
    }

    // ── Windows and composition ─────────────────────────────────────────

    fn window_mask(&mut self, line: usize) {
        let dispcnt = self.dispcnt();
        let (win0, win1, obj_win) =
            (dispcnt & 0x2000 != 0, dispcnt & 0x4000 != 0, dispcnt & 0x8000 != 0);
        if !win0 && !win1 && !obj_win {
            self.lines.window.fill(0x3F);
            return;
        }
        let (winin, winout) = (self.reg(0x48), self.reg(0x4A));
        let inside_v = |reg: u16| {
            let (y1, y2, y) = (usize::from(reg >> 8), usize::from(reg & 0xFF), line & 0xFF);
            if y1 <= y2 { (y1..y2).contains(&y) } else { y >= y1 || y < y2 }
        };
        let inside_h = |reg: u16, x: usize| {
            let (x1, mut x2) = (usize::from(reg >> 8), usize::from(reg & 0xFF));
            if x1 == 0 && x2 == 0 {
                return false;
            }
            if x2 == 0 {
                x2 = 256;
            }
            if x1 <= x2 { (x1..x2).contains(&x) } else { x >= x1 || x < x2 }
        };
        let v0 = win0 && inside_v(self.reg(0x44));
        let v1 = win1 && inside_v(self.reg(0x46));
        let (h0, h1) = (self.reg(0x40), self.reg(0x42));
        for x in 0..WIDTH {
            self.lines.window[x] = if v0 && inside_h(h0, x) {
                winin as u8 & 0x3F
            } else if v1 && inside_h(h1, x) {
                (winin >> 8) as u8 & 0x3F
            } else if obj_win && self.lines.obj_window[x] {
                (winout >> 8) as u8 & 0x3F
            } else {
                winout as u8 & 0x3F
            };
        }
    }

    fn compose<const THREE_D: bool>(&self, mem: &Memory<'_>, rgb: &mut [u16; WIDTH]) {
        let backdrop = mem.palette(0);
        let bldcnt = self.reg(0x50);
        let effect = (bldcnt >> 6) & 3;
        let alpha = self.reg(0x52);
        let eva = u32::from(alpha & 0x1F).min(16);
        let evb = u32::from((alpha >> 8) & 0x1F).min(16);
        let evy = u32::from(self.reg(0x54) & 0x1F).min(16);
        // The shown BGs from the front: by priority, then by number.
        let mut order = [(0usize, 0u8); 4];
        let mut shown = 0;
        for priority in 0..4 {
            for bg in 0..4 {
                if self.dispcnt() & (0x100 << bg) != 0 && self.bgcnt(bg) & 3 == priority {
                    order[shown] = (bg, priority as u8);
                    shown += 1;
                }
            }
        }
        let order = &order[..shown];
        let l = &self.lines;
        for (x, out) in rgb.iter_mut().enumerate() {
            let enabled = l.window[x];
            // The two topmost layers as (layer, colour); a sprite goes in
            // front of the BGs of its priority.
            let mut top = [(LAYER_BACKDROP, backdrop); 2];
            let mut found = 0;
            let mut obj_pending = l.obj[x] & OPAQUE != 0 && enabled & 0x10 != 0;
            for &(bg, priority) in order {
                if obj_pending && l.obj_priority[x] <= priority {
                    obj_pending = false;
                    top[found] = (LAYER_OBJ, l.obj[x]);
                    found += 1;
                    if found == 2 {
                        break;
                    }
                }
                let pixel = l.bg[bg][x];
                if enabled & (1 << bg) != 0 && pixel & OPAQUE != 0 {
                    top[found] = (bg, pixel);
                    found += 1;
                    if found == 2 {
                        break;
                    }
                }
            }
            if obj_pending && found < 2 {
                top[found] = (LAYER_OBJ, l.obj[x]);
            }
            let [(top_layer, top_color), (second_layer, second_color)] = top;
            let second_is_target = bldcnt & (0x100 << second_layer) != 0;
            let flags = l.obj_flags[x];
            let result = if THREE_D && top_layer == 0 && l.alpha3d[x] < 31 && second_is_target {
                let alpha3d = u32::from(l.alpha3d[x]);
                // A translucent 3D pixel blends by its own alpha, whatever
                // BLDCNT's effect and the window say.
                let (a, b) = (channels(top_color), channels(second_color));
                pack(std::array::from_fn(|i| (a[i] * (alpha3d + 1) + b[i] * (31 - alpha3d)) >> 5))
            } else if top_layer == LAYER_OBJ && flags & 3 != 0 && second_is_target {
                // Semi-transparent and bitmap sprites always blend onto a
                // second target, whatever the window says.
                let (a, b) = if flags & 2 != 0 {
                    let a = u32::from(l.obj_alpha[x]);
                    (a, 16 - a)
                } else {
                    (eva, evb)
                };
                blend(top_color, second_color, a, b)
            } else if enabled & 0x20 != 0 && bldcnt & (1 << top_layer) != 0 {
                match effect {
                    1 if second_is_target => blend(top_color, second_color, eva, evb),
                    2 => fade(top_color, evy, true),
                    3 => fade(top_color, evy, false),
                    _ => top_color,
                }
            } else {
                top_color
            };
            *out = result & 0x7FFF;
        }
    }
}

fn channels(color: u16) -> [u32; 3] {
    [u32::from(color & 0x1F), u32::from((color >> 5) & 0x1F), u32::from((color >> 10) & 0x1F)]
}

fn pack([r, g, b]: [u32; 3]) -> u16 {
    (r | g << 5 | b << 10) as u16
}

/// Alpha blending: (a × eva + b × evb) / 16 per channel, at most 31.
fn blend(a: u16, b: u16, eva: u32, evb: u32) -> u16 {
    let (a, b) = (channels(a), channels(b));
    pack(std::array::from_fn(|i| ((a[i] * eva + b[i] * evb) >> 4).min(31)))
}

/// Brightness increase (towards white) or decrease (towards black).
fn fade(color: u16, evy: u32, up: bool) -> u16 {
    pack(
        channels(color)
            .map(|c| if up { c + (((31 - c) * evy) >> 4) } else { c - ((c * evy) >> 4) }),
    )
}

#[cfg(test)]
mod tests {
    use super::{blend, fade};

    #[test]
    fn colour_effects() {
        assert_eq!(blend(0x001F, 0x7C00, 8, 8), 0x3C0F);
        assert_eq!(blend(0x7FFF, 0x7FFF, 16, 16), 0x7FFF, "saturates");
        assert_eq!(fade(0, 16, true), 0x7FFF);
        assert_eq!(fade(0x7FFF, 16, false), 0);
    }
}
