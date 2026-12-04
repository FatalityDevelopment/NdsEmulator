//! The rendering engine: draws a frame's polygons into colour, depth and
//! attribute buffers, then applies edge marking and fog.
//!
//! The order: the rear plane (the clear colour and depth, or the clear
//! image in texture slots 2 and 3), the opaque polygons, the translucent
//! ones (sorted by their lowest then highest line unless SWAP_BUFFERS asked
//! for manual sorting), edge marking, fog.
//!
//! Each pixel: the depth test (less, or equal within `0x200` with
//! POLYGON_ATTR bit 14), the texel, blending by the polygon's mode
//! (modulation, decal, toon/highlight, shadow), the alpha test, blending
//! with what is drawn for translucent pixels (once per polygon ID), and the
//! depth, ID and fog updates POLYGON_ATTR asks for. Colours have 6-bit
//! channels, alpha 5 bits and depth 24.
//!
//! Attributes are interpolated with 1/w (perspective-correct); Z depth
//! linearly on the screen. A polygon with alpha 0 is drawn as wireframe.
//!
//! Reference: GBATEK "DS 3D Texture Blending", "DS 3D Toon, Edge, Fog,
//! Alpha-Blending, Anti-Aliasing", "DS 3D Rear-Plane", "DS 3D Shadow
//! Polygons".

use super::{Polygon, Registers, Vertex, geometry::widen, texture::Texture};
use crate::{
    HEIGHT, WIDTH,
    vram::{Region, Vram},
};

const PIXELS: usize = WIDTH * HEIGHT;

/// A colour: red, green, blue (0–63) and alpha (0–31).
type Rgba = [i32; 4];

/// The frame's buffers.
#[derive(Clone)]
pub(crate) struct Renderer {
    color: Box<[Rgba]>,
    depth: Box<[i32]>,
    opaque_id: Box<[u8]>,
    translucent_id: Box<[u8]>,
    /// Bit 0 fog, 1 edge, 2 shadow stencil, 3 a translucent pixel is
    /// drawn.
    flags: Box<[u8]>,
}

const FOG: u8 = 1;
const EDGE: u8 = 2;
const STENCIL: u8 = 4;
const TRANSLUCENT: u8 = 8;

impl Default for Renderer {
    fn default() -> Self {
        Self {
            color: vec![[0; 4]; PIXELS].into_boxed_slice(),
            depth: vec![0; PIXELS].into_boxed_slice(),
            opaque_id: vec![0; PIXELS].into_boxed_slice(),
            translucent_id: vec![0; PIXELS].into_boxed_slice(),
            flags: vec![0; PIXELS].into_boxed_slice(),
        }
    }
}

/// A point on a polygon's edge: x and the attributes, divided by w.
#[derive(Clone, Copy, Debug, Default)]
struct Point {
    x: f64,
    inv_w: f64,
    /// Red, green, blue, s, t over w.
    attrs: [f64; 5],
    depth: f64,
}

impl Point {
    fn new(v: &Vertex) -> Self {
        let inv_w = 1.0 / f64::from(v.clip[3].max(1));
        let a = |value: i32| f64::from(value) * inv_w;
        Self {
            x: f64::from(v.screen[0]),
            inv_w,
            attrs: [a(v.color[0]), a(v.color[1]), a(v.color[2]), a(v.tex[0]), a(v.tex[1])],
            depth: f64::from(v.depth),
        }
    }

    fn lerp(&self, other: &Self, t: f64) -> Self {
        let mix = |a: f64, b: f64| a + (b - a) * t;
        Self {
            x: mix(self.x, other.x),
            inv_w: mix(self.inv_w, other.inv_w),
            attrs: std::array::from_fn(|i| mix(self.attrs[i], other.attrs[i])),
            depth: mix(self.depth, other.depth),
        }
    }
}

/// 15-bit depth widened to 24 (`0x7FFF` becomes `0xFF_FFFF`).
fn widen_depth(depth: u16) -> i32 {
    let d = i32::from(depth & 0x7FFF);
    d * 0x200 + (d + 1) / 0x8000 * 0x1FF
}

fn rgb555(color: u32) -> [i32; 3] {
    [widen(color), widen(color >> 5), widen(color >> 10)]
}

impl Renderer {
    /// Draws `polygons` and writes the picture into `out` (RGB555, bit 15
    /// set where something is drawn) and `alpha` (0–31).
    pub(crate) fn render(
        &mut self,
        polygons: &[Polygon],
        manual_sort: bool,
        regs: &Registers,
        vram: &Vram,
        out: &mut [u16],
        alpha: &mut [u8],
    ) {
        self.clear(regs, vram);
        for polygon in polygons.iter().filter(|p| !p.translucent) {
            self.polygon(polygon, regs, vram);
        }
        let mut translucent: Vec<&Polygon> = polygons.iter().filter(|p| p.translucent).collect();
        if !manual_sort {
            translucent.sort_by_key(|p| (p.bottom, p.top));
        }
        for polygon in translucent {
            self.polygon(polygon, regs, vram);
        }
        if regs.disp3dcnt & 0x20 != 0 {
            self.edge_marking(regs);
        }
        if regs.disp3dcnt & 0x80 != 0 {
            self.fog(regs);
        }
        for (i, &[r, g, b, a]) in self.color.iter().enumerate() {
            alpha[i] = a as u8;
            out[i] =
                if a == 0 { 0 } else { (r >> 1 | (g >> 1) << 5 | (b >> 1) << 10) as u16 | 0x8000 };
        }
    }

    fn clear(&mut self, regs: &Registers, vram: &Vram) {
        let clear = regs.clear_color;
        self.opaque_id.fill((clear >> 24 & 0x3F) as u8);
        self.translucent_id.fill(0xFF);
        if regs.disp3dcnt & 0x4000 != 0 {
            // The clear image: colours in slot 2, depth and fog in slot 3.
            let [ox, oy] =
                [usize::from(regs.clear_offset & 0xFF), usize::from(regs.clear_offset >> 8)];
            for y in 0..HEIGHT {
                for x in 0..WIDTH {
                    let i = y * WIDTH + x;
                    let at = ((y + oy) & 0xFF) * 512 + ((x + ox) & 0xFF) * 2;
                    let color = vram.read16(Region::Texture, 0x4_0000 + at);
                    let depth = vram.read16(Region::Texture, 0x6_0000 + at);
                    let [r, g, b] = rgb555(color.into());
                    self.color[i] = [r, g, b, if color & 0x8000 != 0 { 31 } else { 0 }];
                    self.depth[i] = widen_depth(depth);
                    self.flags[i] = u8::from(depth & 0x8000 != 0);
                }
            }
            return;
        }
        let [r, g, b] = rgb555(clear);
        self.color.fill([r, g, b, (clear >> 16 & 0x1F) as i32]);
        self.depth.fill(widen_depth(regs.clear_depth));
        self.flags.fill(u8::from(clear & 0x8000 != 0));
    }

    fn polygon(&mut self, polygon: &Polygon, regs: &Registers, vram: &Vram) {
        let vertices = polygon.vertices.as_slice();
        let count = vertices.len();
        let points: Vec<Point> = vertices.iter().map(Point::new).collect();
        let (top, bottom) = (polygon.top, polygon.bottom);
        let poly_alpha = (polygon.attr >> 16 & 0x1F) as i32;
        let wireframe = poly_alpha == 0;
        let poly_alpha = if wireframe { 31 } else { poly_alpha };
        let mode = polygon.attr >> 4 & 3;
        let texture = if regs.disp3dcnt & 1 != 0 {
            Texture::new(polygon.tex_params, polygon.palette_base)
        } else {
            None
        };
        let last_line = bottom.saturating_sub(1).max(top);
        for y in top.max(0)..=last_line.min(HEIGHT as i32 - 1) {
            let sample = if top == bottom { f64::from(top) } else { f64::from(y) + 0.5 };
            let mut span: Option<(Point, Point)> = None;
            let mut consider = |p: Point| match &mut span {
                None => span = Some((p, p)),
                Some((left, right)) => {
                    if p.x < left.x {
                        *left = p;
                    }
                    if p.x > right.x {
                        *right = p;
                    }
                }
            };
            for i in 0..count {
                let (a, b) = (i, (i + 1) % count);
                let (ya, yb) = (vertices[a].screen[1], vertices[b].screen[1]);
                if ya == yb {
                    if top == bottom {
                        consider(points[a]);
                        consider(points[b]);
                    }
                    continue;
                }
                // Each edge is walked from its upper vertex, so two polygons
                // sharing it get the same x and no gap.
                let (upper, lower) = if ya < yb { (a, b) } else { (b, a) };
                let (y0, y1) = (vertices[upper].screen[1], vertices[lower].screen[1]);
                if sample < f64::from(y0) || sample > f64::from(y1) {
                    continue;
                }
                let t = (sample - f64::from(y0)) / f64::from(y1 - y0);
                consider(points[upper].lerp(&points[lower], t));
            }
            let Some((left, right)) = span else { continue };
            let start = left.x.round() as i32;
            let end = (right.x.round() as i32).max(start + 1);
            let (start, end) = (start.max(0), end.min(WIDTH as i32));
            let edge_line = y == top || y == last_line;
            let width = (right.x - left.x).max(1e-9);
            for x in start..end {
                let edge = edge_line || x == start || x == end - 1;
                if wireframe && !edge {
                    continue;
                }
                let p = left.lerp(&right, ((f64::from(x) + 0.5 - left.x) / width).clamp(0.0, 1.0));
                let w = 1.0 / p.inv_w.max(1e-12);
                let depth =
                    if polygon.w_buffer { w } else { p.depth }.clamp(0.0, 16_777_215.0) as i32;
                let channel = |i: usize| ((p.attrs[i] * w) as i32).clamp(0, 63);
                let vertex = [channel(0), channel(1), channel(2), poly_alpha];
                let color = match &texture {
                    Some(texture) => {
                        let s = ((p.attrs[3] * w).floor() as i32) >> 4;
                        let t = ((p.attrs[4] * w).floor() as i32) >> 4;
                        blend(mode, regs, vertex, texture.sample(vram, s, t))
                    }
                    None if mode == 2 => blend(2, regs, vertex, [63, 63, 63, 31]),
                    None => vertex,
                };
                let a = color[3];
                if a == 0 || (regs.disp3dcnt & 4 != 0 && a <= i32::from(regs.alpha_ref)) {
                    continue;
                }
                self.pixel(polygon, regs, y as usize * WIDTH + x as usize, depth, color, edge);
            }
        }
    }

    fn depth_test(polygon: &Polygon, old: i32, depth: i32) -> bool {
        if polygon.attr & 0x4000 != 0 { (depth - old).abs() <= 0x200 } else { depth < old }
    }

    fn pixel(
        &mut self,
        polygon: &Polygon,
        regs: &Registers,
        i: usize,
        depth: i32,
        [r, g, b, a]: Rgba,
        edge: bool,
    ) {
        let attr = polygon.attr;
        let id = (attr >> 24 & 0x3F) as u8;
        let passes = Self::depth_test(polygon, self.depth[i], depth);
        if attr >> 4 & 3 == 3 {
            if id == 0 {
                // A shadow mask marks where the volume's back is hidden.
                if !passes {
                    self.flags[i] |= STENCIL;
                }
                return;
            }
            let marked = self.flags[i] & STENCIL != 0;
            self.flags[i] &= !STENCIL;
            if !marked || self.opaque_id[i] == id {
                return;
            }
        }
        if !passes {
            return;
        }
        let fog = attr & 0x8000 != 0;
        if a >= 31 {
            self.color[i] = [r, g, b, 31];
            self.depth[i] = depth;
            self.opaque_id[i] = id;
            self.flags[i] =
                (self.flags[i] & STENCIL) | (u8::from(fog) * FOG) | if edge { EDGE } else { 0 };
            return;
        }
        // Translucent: each polygon ID blends once per pixel.
        if self.flags[i] & TRANSLUCENT != 0 && self.translucent_id[i] == id {
            return;
        }
        let old = self.color[i];
        self.color[i] = if regs.disp3dcnt & 8 != 0 && old[3] > 0 {
            let mix = |new: i32, old: i32| (new * (a + 1) + old * (31 - a)) >> 5;
            [mix(r, old[0]), mix(g, old[1]), mix(b, old[2]), a.max(old[3])]
        } else {
            [r, g, b, a]
        };
        if attr & 0x800 != 0 {
            self.depth[i] = depth;
        }
        self.translucent_id[i] = id;
        self.flags[i] |= TRANSLUCENT;
        if !fog {
            self.flags[i] &= !FOG;
        }
    }

    fn edge_marking(&mut self, regs: &Registers) {
        let mut marked = Vec::new();
        for y in 0..HEIGHT {
            for x in 0..WIDTH {
                let i = y * WIDTH + x;
                if self.flags[i] & EDGE == 0 || self.color[i][3] == 0 {
                    continue;
                }
                let (id, depth) = (self.opaque_id[i], self.depth[i]);
                let differs = |j: usize| self.opaque_id[j] != id && depth < self.depth[j];
                if (x > 0 && differs(i - 1))
                    || (x + 1 < WIDTH && differs(i + 1))
                    || (y > 0 && differs(i - WIDTH))
                    || (y + 1 < HEIGHT && differs(i + WIDTH))
                {
                    marked.push(i);
                }
            }
        }
        for i in marked {
            let [r, g, b] = rgb555(regs.edge_colors[usize::from(self.opaque_id[i] >> 3)].into());
            let a = self.color[i][3];
            self.color[i] = [r, g, b, a];
        }
    }

    fn fog(&mut self, regs: &Registers) {
        let [fr, fg, fb] = rgb555(regs.fog_color);
        let fa = (regs.fog_color >> 16 & 0x1F) as i32;
        let shift = regs.disp3dcnt >> 8 & 0xF;
        let step = if shift >= 11 { 0 } else { 0x400 >> shift };
        let offset = i32::from(regs.fog_offset);
        let table = |n: usize| i32::from(regs.fog_table[n] & 0x7F);
        let alpha_only = regs.disp3dcnt & 0x40 != 0;
        for (i, color) in self.color.iter_mut().enumerate() {
            if self.flags[i] & FOG == 0 {
                continue;
            }
            // The density table has 32 entries `step` apart, from
            // FOG_OFFSET + step, in the 15-bit depth units.
            let depth = self.depth[i] >> 9;
            let density = if step == 0 {
                if depth <= offset { table(0) } else { table(31) }
            } else {
                let position = depth - offset - step;
                let index = position / step;
                if position < 0 {
                    table(0)
                } else if index >= 31 {
                    table(31)
                } else {
                    let (d0, d1) = (table(index as usize), table(index as usize + 1));
                    d0 + (d1 - d0) * (position % step) / step
                }
            };
            let density = if density >= 127 { 128 } else { density };
            let mix = |fog: i32, c: i32| (fog * density + c * (128 - density)) >> 7;
            if !alpha_only {
                color[0] = mix(fr, color[0]);
                color[1] = mix(fg, color[1]);
                color[2] = mix(fb, color[2]);
            }
            color[3] = mix(fa, color[3]);
        }
    }
}

/// A texel blended with the vertex colour by polygon mode `mode`.
fn blend(mode: u32, regs: &Registers, [vr, vg, vb, va]: Rgba, [tr, tg, tb, ta]: Rgba) -> Rgba {
    let modulate = |t: i32, v: i32| ((t + 1) * (v + 1) - 1) >> 6;
    let alpha = ((ta + 1) * (va + 1) - 1) >> 5;
    match mode {
        1 => {
            // Decal: the texture over the vertex colour by its alpha.
            let mix = |t: i32, v: i32| match ta {
                0 => v,
                31 => t,
                _ => (t * ta + v * (31 - ta)) >> 5,
            };
            [mix(tr, vr), mix(tg, vg), mix(tb, vb), va]
        }
        2 => {
            // The vertex red picks a toon table colour. Toon shading uses
            // it as the vertex colour; highlight shading modulates by the
            // red as a grey and adds the table colour.
            let [sr, sg, sb] = rgb555(regs.toon_table[(vr >> 1) as usize].into());
            if regs.disp3dcnt & 2 != 0 {
                let add = |t: i32, s: i32| (modulate(t, vr) + s).min(63);
                [add(tr, sr), add(tg, sg), add(tb, sb), alpha]
            } else {
                [modulate(tr, sr), modulate(tg, sg), modulate(tb, sb), alpha]
            }
        }
        _ => [modulate(tr, vr), modulate(tg, vg), modulate(tb, vb), alpha],
    }
}
