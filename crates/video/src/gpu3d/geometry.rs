//! The geometry engine: the command FIFO, the matrices and their stacks,
//! lighting, texture coordinates, vertices, polygon assembly, clipping,
//! the viewport and the box/position/vector tests.
//!
//! | Command | Parameters | Meaning |
//! |---|---|---|
//! | `0x10` MTX_MODE | 1 | 0 projection, 1 position, 2 position and vector, 3 texture |
//! | `0x11` MTX_PUSH, `0x12` MTX_POP | 0, 1 | The stack of the current mode; POP takes a signed 6-bit offset |
//! | `0x13` MTX_STORE, `0x14` MTX_RESTORE | 1 | Stack slot 0–30 (31 is an error) |
//! | `0x15` MTX_IDENTITY | 0 | |
//! | `0x16`–`0x17` MTX_LOAD_4x4/4x3 | 16, 12 | |
//! | `0x18`–`0x1A` MTX_MULT_4x4/4x3/3x3 | 16, 12, 9 | C = M × C |
//! | `0x1B` MTX_SCALE, `0x1C` MTX_TRANS | 3 | (scale leaves the vector matrix alone) |
//! | `0x20` COLOR, `0x21` NORMAL, `0x22` TEXCOORD | 1 | |
//! | `0x23`–`0x28` VTX_16/10/XY/XZ/YZ/DIFF | 2, 1… | Vertices |
//! | `0x29` POLYGON_ATTR | 1 | 0–3 lights, 4–5 mode, 6 back, 7 front, 11 translucent depth update, 12 far-plane, 14 depth equal, 15 fog, 16–20 alpha, 24–29 ID (latched at BEGIN_VTXS) |
//! | `0x2A` TEXIMAGE_PARAM, `0x2B` PLTT_BASE | 1 | |
//! | `0x30` DIF_AMB, `0x31` SPE_EMI, `0x32` LIGHT_VECTOR, `0x33` LIGHT_COLOR | 1 | |
//! | `0x34` SHININESS | 32 | |
//! | `0x40` BEGIN_VTXS, `0x41` END_VTXS | 1, 0 | Triangles, quads, triangle strips, quad strips |
//! | `0x50` SWAP_BUFFERS | 1 | 0 manual translucent sort, 1 W-buffering |
//! | `0x60` VIEWPORT | 1 | |
//! | `0x70` BOX_TEST, `0x71` POS_TEST, `0x72` VEC_TEST | 3, 2, 1 | |
//!
//! Matrices are 4×4 of signed 20.12, vectors are rows (v' = v × M). Each
//! command runs as soon as its parameters are in; after SWAP_BUFFERS the
//! engine waits for VBlank and later commands wait in the FIFO.
//!
//! Reference: GBATEK "DS 3D Geometry Commands", "DS 3D Matrix Load/Multiply",
//! "DS 3D Matrix Stack", "DS 3D Polygon Attributes", "DS 3D Polygon
//! Definitions by Vertices", "DS 3D Polygon Light Parameters", "DS 3D
//! Texture Coordinates", "DS 3D Tests".

use std::collections::VecDeque;

use super::{Polygon, Vertex, clip};

/// Polygons in polygon RAM.
pub(crate) const MAX_POLYGONS: usize = 2048;
/// Vertices in vertex RAM.
pub(crate) const MAX_VERTICES: usize = 6144;
/// The FIFO's entries.
pub(crate) const FIFO_SIZE: usize = 256;

/// A 4×4 matrix of 20.12 values, row-major.
pub(crate) type Matrix = [i32; 16];

const IDENTITY: Matrix = [0x1000, 0, 0, 0, 0, 0x1000, 0, 0, 0, 0, 0x1000, 0, 0, 0, 0, 0x1000];

/// Parameter words per command; `None` = not a command.
const fn parameters(command: u8) -> Option<usize> {
    Some(match command {
        0x00 | 0x11 | 0x15 | 0x41 => 0,
        0x10
        | 0x12
        | 0x13
        | 0x14
        | 0x20..=0x22
        | 0x24..=0x2B
        | 0x30..=0x33
        | 0x40
        | 0x50
        | 0x60
        | 0x72 => 1,
        0x23 | 0x71 => 2,
        0x1B | 0x1C | 0x70 => 3,
        0x1A => 9,
        0x17 | 0x19 => 12,
        0x16 | 0x18 => 16,
        0x34 => 32,
        _ => return None,
    })
}

/// a × b.
pub(crate) fn multiply(a: &Matrix, b: &Matrix) -> Matrix {
    let mut out = [0; 16];
    for row in 0..4 {
        for col in 0..4 {
            let sum: i64 =
                (0..4).map(|k| i64::from(a[row * 4 + k]) * i64::from(b[k * 4 + col])).sum();
            out[row * 4 + col] = (sum >> 12) as i32;
        }
    }
    out
}

/// A signed 10-bit field at `shift`.
fn signed10(value: u32, shift: u32) -> i32 {
    ((value >> shift) as i32) << 22 >> 22
}

/// A 5-bit colour channel widened to 6 bits.
pub(crate) fn widen(five: u32) -> i32 {
    let five = (five & 0x1F) as i32;
    if five == 0 { 0 } else { five * 2 + 1 }
}

/// A row vector (x, y, z) × the upper-left 3×3 of `m`.
fn rotate(m: &Matrix, [x, y, z]: [i32; 3]) -> [i32; 3] {
    std::array::from_fn(|col| {
        ((i64::from(x) * i64::from(m[col])
            + i64::from(y) * i64::from(m[4 + col])
            + i64::from(z) * i64::from(m[8 + col]))
            >> 12) as i32
    })
}

/// (x, y, z, 1) × `m`.
fn transform(m: &Matrix, [x, y, z]: [i32; 3]) -> [i32; 4] {
    std::array::from_fn(|col| {
        ((i64::from(x) * i64::from(m[col])
            + i64::from(y) * i64::from(m[4 + col])
            + i64::from(z) * i64::from(m[8 + col])
            + 0x1000 * i64::from(m[12 + col]))
            >> 12) as i32
    })
}

/// A light's direction, colour and half vector.
#[derive(Clone, Copy, Debug, Default)]
struct Light {
    direction: [i32; 3],
    half: [i32; 3],
    color: [i32; 3],
}

/// The geometry engine's state.
#[derive(Clone)]
pub(crate) struct Geometry {
    // ── FIFO ──
    fifo: VecDeque<(u8, u32)>,
    /// Commands of the packed GXFIFO word still waiting for parameters.
    packed: VecDeque<u8>,
    packed_left: usize,
    params: [u32; 32],
    param_count: usize,
    current: Option<u8>,
    /// SWAP_BUFFERS ran: the engine waits for VBlank.
    pub(crate) swap_pending: bool,

    // ── Matrices ──
    mode: u32,
    projection: Matrix,
    position: Matrix,
    vector: Matrix,
    texture: Matrix,
    clip: Matrix,
    clip_dirty: bool,
    projection_stack: Matrix,
    position_stack: [Matrix; 32],
    vector_stack: [Matrix; 32],
    texture_stack: Matrix,
    /// The projection stack pointer (0–1).
    pub(crate) projection_sp: u32,
    /// The position/vector stack pointer (0–63; 31 and up overflow).
    pub(crate) position_sp: u32,
    /// GXSTAT bit 15.
    pub(crate) stack_error: bool,

    // ── Vertices ──
    last: [i32; 3],
    color: [i32; 3],
    raw_tex: [i32; 2],
    tex: [i32; 2],
    attr_pending: u32,
    attr: u32,
    tex_params: u32,
    palette_base: u32,
    primitive: u32,
    in_list: bool,
    strip: [Vertex; 4],
    strip_count: usize,
    strip_odd: bool,
    viewport: [i32; 4],

    // ── Lighting ──
    lights: [Light; 4],
    diffuse: [i32; 3],
    ambient: [i32; 3],
    specular: [i32; 3],
    emission: [i32; 3],
    shininess_table: bool,
    shininess: [u8; 128],

    // ── Tests ──
    /// GXSTAT bit 1.
    pub(crate) box_result: bool,
    /// POS_RESULT.
    pub(crate) position_result: [i32; 4],
    /// VEC_RESULT.
    pub(crate) vector_result: [i16; 3],

    // ── Polygon RAM ──
    building: Vec<Polygon>,
    building_vertices: usize,
    swap_params: u32,
    /// The polygons of the last swap and its SWAP_BUFFERS parameter.
    pub(crate) rendering: Vec<Polygon>,
    pub(crate) rendering_params: u32,
    /// DISP3DCNT bit 13: polygon or vertex RAM overflowed.
    pub(crate) overflow: bool,
}

impl Default for Geometry {
    fn default() -> Self {
        Self {
            fifo: VecDeque::with_capacity(FIFO_SIZE),
            packed: VecDeque::with_capacity(4),
            packed_left: 0,
            params: [0; 32],
            param_count: 0,
            current: None,
            swap_pending: false,
            mode: 0,
            projection: IDENTITY,
            position: IDENTITY,
            vector: IDENTITY,
            texture: IDENTITY,
            clip: IDENTITY,
            clip_dirty: false,
            projection_stack: IDENTITY,
            position_stack: [IDENTITY; 32],
            vector_stack: [IDENTITY; 32],
            texture_stack: IDENTITY,
            projection_sp: 0,
            position_sp: 0,
            stack_error: false,
            last: [0; 3],
            color: [63; 3],
            raw_tex: [0; 2],
            tex: [0; 2],
            attr_pending: 0,
            attr: 0,
            tex_params: 0,
            palette_base: 0,
            primitive: 0,
            in_list: false,
            strip: [Vertex::default(); 4],
            strip_count: 0,
            strip_odd: false,
            viewport: [0, 0, 255, 191],
            lights: [Light::default(); 4],
            diffuse: [0; 3],
            ambient: [0; 3],
            specular: [0; 3],
            emission: [0; 3],
            shininess_table: false,
            shininess: [0; 128],
            box_result: false,
            position_result: [0; 4],
            vector_result: [0; 3],
            building: Vec::with_capacity(MAX_POLYGONS),
            building_vertices: 0,
            swap_params: 0,
            rendering: Vec::with_capacity(MAX_POLYGONS),
            rendering_params: 0,
            overflow: false,
        }
    }
}

impl Geometry {
    // ── Input ───────────────────────────────────────────────────────────

    /// Entries waiting in the FIFO.
    pub(crate) fn fifo_len(&self) -> usize {
        self.fifo.len()
    }

    /// Polygons and vertices in the RAM being filled (RAM_COUNT).
    pub(crate) fn ram_count(&self) -> (usize, usize) {
        (self.building.len(), self.building_vertices)
    }

    /// A word written to GXFIFO: four packed command bytes (`0x00` is
    /// skipped) followed by their parameters.
    pub(crate) fn write_fifo(&mut self, value: u32) {
        if self.packed.is_empty() {
            self.packed.extend(value.to_le_bytes().into_iter().filter(|&c| c != 0));
            self.next_packed();
            return;
        }
        let command = self.packed[0];
        self.push(command, value);
        self.packed_left -= 1;
        if self.packed_left == 0 {
            self.packed.pop_front();
            self.next_packed();
        }
    }

    /// Queues the packed commands that take no parameters, up to one that
    /// does.
    fn next_packed(&mut self) {
        while let Some(&command) = self.packed.front() {
            match parameters(command) {
                Some(0) => {
                    self.packed.pop_front();
                    self.push(command, 0);
                }
                Some(n) => {
                    self.packed_left = n;
                    return;
                }
                None => {
                    self.packed.pop_front();
                }
            }
        }
    }

    /// A word written to a command port (`0x0400_0440`–`0x05FC`).
    pub(crate) fn write_port(&mut self, offset: u32, value: u32) {
        let command = ((offset - 0x400) >> 2) as u8;
        if parameters(command).is_some() {
            self.push(command, value);
        }
    }

    fn push(&mut self, command: u8, parameter: u32) {
        if self.swap_pending || !self.fifo.is_empty() {
            self.fifo.push_back((command, parameter));
        } else {
            self.feed(command, parameter);
        }
    }

    /// Runs queued commands until the FIFO is empty or a swap waits.
    fn run(&mut self) {
        while !self.swap_pending {
            let Some((command, parameter)) = self.fifo.pop_front() else { break };
            self.feed(command, parameter);
        }
    }

    fn feed(&mut self, command: u8, parameter: u32) {
        if self.current != Some(command) {
            self.current = Some(command);
            self.param_count = 0;
        }
        let needed = parameters(command).unwrap_or(0);
        if needed > 0 {
            self.params[self.param_count] = parameter;
            self.param_count += 1;
        }
        if self.param_count >= needed {
            self.current = None;
            self.param_count = 0;
            self.execute(command);
        }
    }

    /// VBlank: a pending swap hands the polygons to the renderer and the
    /// engine goes on. Returns whether a swap happened.
    pub(crate) fn vblank(&mut self) -> bool {
        if !self.swap_pending {
            return false;
        }
        std::mem::swap(&mut self.rendering, &mut self.building);
        self.building.clear();
        self.building_vertices = 0;
        self.rendering_params = self.swap_params;
        self.swap_pending = false;
        self.run();
        true
    }

    // ── Commands ────────────────────────────────────────────────────────

    fn execute(&mut self, command: u8) {
        let p = self.params;
        let p0 = p[0];
        match command {
            0x10 => self.mode = p0 & 3,
            0x11 => self.push_matrix(),
            0x12 => self.pop_matrix(((p0 << 26) as i32) >> 26),
            0x13 => self.store(p0 as usize & 0x1F),
            0x14 => self.restore(p0 as usize & 0x1F),
            0x15 => self.load(IDENTITY),
            0x16 => self.load(std::array::from_fn(|i| p[i] as i32)),
            0x17 => self.load(Self::matrix4x3(&p)),
            0x18 => self.mult(&std::array::from_fn(|i| p[i] as i32), false),
            0x19 => self.mult(&Self::matrix4x3(&p), false),
            0x1A => {
                let mut m = IDENTITY;
                for row in 0..3 {
                    for col in 0..3 {
                        m[row * 4 + col] = p[row * 3 + col] as i32;
                    }
                }
                self.mult(&m, false);
            }
            0x1B => {
                let mut m = IDENTITY;
                (m[0], m[5], m[10]) = (p0 as i32, p[1] as i32, p[2] as i32);
                self.mult(&m, true);
            }
            0x1C => {
                let mut m = IDENTITY;
                (m[12], m[13], m[14]) = (p0 as i32, p[1] as i32, p[2] as i32);
                self.mult(&m, false);
            }
            0x20 => self.set_color(p0),
            0x21 => self.normal(p0),
            0x22 => self.tex_coord(p0),
            0x23 => self.vertex([
                i32::from(p0 as i16),
                i32::from((p0 >> 16) as i16),
                i32::from(p[1] as i16),
            ]),
            0x24 => {
                self.vertex([signed10(p0, 0) << 6, signed10(p0, 10) << 6, signed10(p0, 20) << 6]);
            }
            0x25 => self.vertex([i32::from(p0 as i16), i32::from((p0 >> 16) as i16), self.last[2]]),
            0x26 => self.vertex([i32::from(p0 as i16), self.last[1], i32::from((p0 >> 16) as i16)]),
            0x27 => self.vertex([self.last[0], i32::from(p0 as i16), i32::from((p0 >> 16) as i16)]),
            0x28 => {
                let [x, y, z] = self.last;
                // The sums wrap at 16 bits, as the vertex registers do.
                let add = |v: i32, shift| i32::from((v + (signed10(p0, shift) << 3)) as i16);
                self.vertex([add(x, 0), add(y, 10), add(z, 20)]);
            }
            0x29 => self.attr_pending = p0,
            0x2A => self.tex_params = p0,
            0x2B => self.palette_base = p0 & 0x1FFF,
            0x30 => {
                self.diffuse = [widen5(p0), widen5(p0 >> 5), widen5(p0 >> 10)];
                self.ambient = [widen5(p0 >> 16), widen5(p0 >> 21), widen5(p0 >> 26)];
                if p0 & 0x8000 != 0 {
                    self.set_color(p0);
                }
            }
            0x31 => {
                self.specular = [widen5(p0), widen5(p0 >> 5), widen5(p0 >> 10)];
                self.shininess_table = p0 & 0x8000 != 0;
                self.emission = [widen5(p0 >> 16), widen5(p0 >> 21), widen5(p0 >> 26)];
            }
            0x32 => {
                let light = &mut self.lights[(p0 >> 30) as usize];
                let l = rotate(
                    &self.vector,
                    [signed10(p0, 0) << 3, signed10(p0, 10) << 3, signed10(p0, 20) << 3],
                );
                light.direction = l;
                // The line of sight is fixed at (0, 0, -1).
                light.half = [l[0] / 2, l[1] / 2, (l[2] - 0x1000) / 2];
            }
            0x33 => {
                self.lights[(p0 >> 30) as usize].color =
                    [widen5(p0), widen5(p0 >> 5), widen5(p0 >> 10)];
            }
            0x34 => {
                for (i, byte) in self.shininess.iter_mut().enumerate() {
                    *byte = (p[i / 4] >> ((i % 4) * 8)) as u8;
                }
            }
            0x40 => {
                self.primitive = p0 & 3;
                self.attr = self.attr_pending;
                self.in_list = true;
                self.strip_count = 0;
                self.strip_odd = false;
            }
            0x50 => {
                self.swap_params = p0 & 3;
                self.in_list = false;
                self.swap_pending = true;
            }
            0x60 => {
                self.viewport = [
                    (p0 & 0xFF) as i32,
                    (p0 >> 8 & 0xFF) as i32,
                    (p0 >> 16 & 0xFF) as i32,
                    (p0 >> 24) as i32,
                ];
            }
            0x70 => self.box_test(&p),
            0x71 => {
                let v =
                    [i32::from(p0 as i16), i32::from((p0 >> 16) as i16), i32::from(p[1] as i16)];
                self.last = v;
                self.position_result = transform(self.clip(), v);
            }
            0x72 => {
                let r = rotate(
                    &self.vector,
                    [signed10(p0, 0) << 3, signed10(p0, 10) << 3, signed10(p0, 20) << 3],
                );
                // A 4-bit sign and a 12-bit fraction: 1.0 and up wrap.
                self.vector_result = r.map(|v| (((v & 0x1FFF) << 3) as i16) >> 3);
            }
            _ => {}
        }
    }

    // ── Matrices ────────────────────────────────────────────────────────

    fn matrix4x3(p: &[u32; 32]) -> Matrix {
        let mut m = IDENTITY;
        for row in 0..4 {
            for col in 0..3 {
                m[row * 4 + col] = p[row * 3 + col] as i32;
            }
        }
        m
    }

    /// The clip matrix: position × projection.
    pub(crate) fn clip(&mut self) -> &Matrix {
        if self.clip_dirty {
            self.clip = multiply(&self.position, &self.projection);
            self.clip_dirty = false;
        }
        &self.clip
    }

    /// The directional (vector) matrix.
    pub(crate) fn vector_matrix(&self) -> &Matrix {
        &self.vector
    }

    fn load(&mut self, m: Matrix) {
        match self.mode {
            0 => self.projection = m,
            1 => self.position = m,
            2 => (self.position, self.vector) = (m, m),
            _ => self.texture = m,
        }
        self.clip_dirty = true;
    }

    fn mult(&mut self, m: &Matrix, scale: bool) {
        match self.mode {
            0 => self.projection = multiply(m, &self.projection),
            1 => self.position = multiply(m, &self.position),
            2 => {
                self.position = multiply(m, &self.position);
                if !scale {
                    self.vector = multiply(m, &self.vector);
                }
            }
            _ => self.texture = multiply(m, &self.texture),
        }
        self.clip_dirty = true;
    }

    fn push_matrix(&mut self) {
        match self.mode {
            0 => {
                self.stack_error |= self.projection_sp > 0;
                self.projection_stack = self.projection;
                self.projection_sp = 1;
            }
            1 | 2 => {
                self.stack_error |= self.position_sp >= 31;
                let slot = (self.position_sp & 31) as usize;
                self.position_stack[slot] = self.position;
                self.vector_stack[slot] = self.vector;
                self.position_sp = (self.position_sp + 1) & 63;
            }
            _ => self.texture_stack = self.texture,
        }
    }

    fn pop_matrix(&mut self, offset: i32) {
        match self.mode {
            0 => {
                self.stack_error |= self.projection_sp == 0;
                self.projection_sp = 0;
                self.projection = self.projection_stack;
            }
            1 | 2 => {
                self.position_sp = (self.position_sp as i32 - offset) as u32 & 63;
                self.stack_error |= self.position_sp >= 31;
                let slot = (self.position_sp & 31) as usize;
                self.position = self.position_stack[slot];
                self.vector = self.vector_stack[slot];
            }
            _ => self.texture = self.texture_stack,
        }
        self.clip_dirty = true;
    }

    fn store(&mut self, index: usize) {
        match self.mode {
            0 => self.projection_stack = self.projection,
            1 | 2 => {
                self.stack_error |= index == 31;
                self.position_stack[index] = self.position;
                self.vector_stack[index] = self.vector;
            }
            _ => self.texture_stack = self.texture,
        }
    }

    fn restore(&mut self, index: usize) {
        match self.mode {
            0 => self.projection = self.projection_stack,
            1 | 2 => {
                self.stack_error |= index == 31;
                self.position = self.position_stack[index];
                self.vector = self.vector_stack[index];
            }
            _ => self.texture = self.texture_stack,
        }
        self.clip_dirty = true;
    }

    // ── Colour, lighting, texture coordinates ───────────────────────────

    fn set_color(&mut self, value: u32) {
        self.color = [widen(value), widen(value >> 5), widen(value >> 10)];
    }

    /// The texture coordinate transformation mode (TEXIMAGE_PARAM bits
    /// 30–31): 0 none, 1 TexCoord, 2 Normal, 3 Vertex source.
    fn tex_mode(&self) -> u32 {
        self.tex_params >> 30
    }

    fn tex_coord(&mut self, value: u32) {
        let (s, t) = (i64::from(value as i16), i64::from((value >> 16) as i16));
        self.raw_tex = [s as i32, t as i32];
        self.tex = if self.tex_mode() == 1 {
            // (S, T, 1/16, 1/16) × the texture matrix, with S and T in 12.4.
            let m = self.texture.map(i64::from);
            [
                ((s * m[0] + t * m[4] + m[8] + m[12]) >> 12) as i32,
                ((s * m[1] + t * m[5] + m[9] + m[13]) >> 12) as i32,
            ]
        } else {
            self.raw_tex
        };
    }

    fn normal(&mut self, value: u32) {
        let n = [signed10(value, 0), signed10(value, 10), signed10(value, 20)];
        if self.tex_mode() == 2 {
            let m = self.texture.map(i64::from);
            let [x, y, z] = n.map(i64::from);
            self.tex = [
                ((x * m[0] + y * m[4] + z * m[8]) >> 21) as i32 + self.raw_tex[0],
                ((x * m[1] + y * m[5] + z * m[9]) >> 21) as i32 + self.raw_tex[1],
            ];
        }
        let normal = rotate(&self.vector, n.map(|v| v << 3));
        let mut color = self.emission;
        for (i, light) in self.lights.iter().enumerate() {
            if self.attr & (1 << i) == 0 {
                continue;
            }
            let dot = |v: [i32; 3]| -> i64 {
                (0..3).map(|k| i64::from(v[k]) * i64::from(normal[k])).sum::<i64>() >> 12
            };
            let diffuse = (-dot(light.direction)).clamp(0, 0x1000);
            let reflect = (-dot(light.half)).max(0);
            let mut shine = ((reflect * reflect) >> 12).min(0x1000);
            if self.shininess_table {
                shine = i64::from(self.shininess[(shine >> 5).min(127) as usize]) << 4;
            }
            for (c, out) in color.iter_mut().enumerate() {
                let lc = i64::from(light.color[c]);
                *out += ((i64::from(self.specular[c]) * lc * shine) >> 17) as i32
                    + ((i64::from(self.diffuse[c]) * lc * diffuse) >> 17) as i32
                    + ((i64::from(self.ambient[c]) * lc) >> 5) as i32;
            }
        }
        self.color = color.map(|c| widen(c.min(31) as u32));
    }

    // ── Vertices and polygons ───────────────────────────────────────────

    fn vertex(&mut self, v: [i32; 3]) {
        self.last = v;
        if !self.in_list {
            return;
        }
        let clip = transform(self.clip(), v);
        let tex = if self.tex_mode() == 3 {
            let m = self.texture.map(i64::from);
            let [x, y, z] = v.map(i64::from);
            [
                ((x * m[0] + y * m[4] + z * m[8]) >> 24) as i32 + self.raw_tex[0],
                ((x * m[1] + y * m[5] + z * m[9]) >> 24) as i32 + self.raw_tex[1],
            ]
        } else {
            self.tex
        };
        let vertex = Vertex { clip, color: self.color, tex, ..Vertex::default() };
        let s = &mut self.strip;
        match self.primitive {
            0 | 1 => {
                s[self.strip_count] = vertex;
                self.strip_count += 1;
                let size = if self.primitive == 0 { 3 } else { 4 };
                if self.strip_count == size {
                    let polygon = self.strip;
                    self.emit(&polygon[..size]);
                    self.strip_count = 0;
                }
            }
            2 => {
                if self.strip_count < 2 {
                    s[self.strip_count] = vertex;
                    self.strip_count += 1;
                    return;
                }
                // Every other triangle is reversed to keep the winding.
                let triangle =
                    if self.strip_odd { [s[1], s[0], vertex] } else { [s[0], s[1], vertex] };
                self.strip_odd = !self.strip_odd;
                (s[0], s[1]) = (s[1], vertex);
                self.emit(&triangle);
            }
            _ => {
                if self.strip_count < 3 {
                    s[self.strip_count] = vertex;
                    self.strip_count += 1;
                    return;
                }
                // Quad strip vertices come as 0 1 2 3; the quad is 0 1 3 2.
                let quad = [s[0], s[1], vertex, s[2]];
                (s[0], s[1]) = (s[2], vertex);
                self.strip_count = 2;
                self.emit(&quad);
            }
        }
    }

    fn emit(&mut self, input: &[Vertex]) {
        let attr = self.attr;
        // Facing from the determinant of the first three vertices' (x, y, w).
        let [a, b, c] = [input[0].clip, input[1].clip, input[2].clip].map(|v| v.map(i128::from));
        let det = a[0] * (b[1] * c[3] - c[1] * b[3]) - a[1] * (b[0] * c[3] - c[0] * b[3])
            + a[3] * (b[0] * c[1] - c[0] * b[1]);
        let front = det >= 0;
        if det != 0 && attr & if front { 0x80 } else { 0x40 } == 0 {
            return;
        }
        // Polygons crossing the far plane are dropped unless bit 12 is set.
        if attr & 0x1000 == 0 && input.iter().any(|v| v.clip[2] > v.clip[3]) {
            return;
        }
        let mut vertices = clip::Vertices::from_slice(input);
        clip::clip(&mut vertices);
        if vertices.len() < 3 {
            return;
        }
        if self.building.len() >= MAX_POLYGONS
            || self.building_vertices + vertices.len() > MAX_VERTICES
        {
            self.overflow = true;
            return;
        }
        let alpha = attr >> 16 & 0x1F;
        let format = self.tex_params >> 26 & 7;
        let mut polygon = Polygon {
            vertices,
            attr,
            tex_params: self.tex_params,
            palette_base: self.palette_base,
            w_buffer: self.swap_params & 2 != 0,
            translucent: (alpha != 0 && alpha != 31) || format == 1 || format == 6,
            top: 0,
            bottom: 0,
        };
        self.project(&mut polygon);
        self.building_vertices += polygon.vertices.len();
        self.building.push(polygon);
    }

    /// Clip space to the viewport: screen x and y (y down) and the depth
    /// value (Z, or W when W-buffering).
    fn project(&self, polygon: &mut Polygon) {
        let [x1, y1, x2, y2] = self.viewport.map(i64::from);
        let (width, height) = (x2 - x1 + 1, y2 - y1 + 1);
        let (mut top, mut bottom) = (i32::MAX, i32::MIN);
        for v in polygon.vertices.as_mut_slice() {
            let [x, y, z, w] = v.clip.map(i64::from);
            let w = if w == 0 { 1 } else { w };
            let sx = (x + w) * width / (2 * w) + x1;
            let sy = (y + w) * height / (2 * w) + y1;
            v.screen = [sx.clamp(0, 256) as i32, (192 - sy).clamp(0, 192) as i32];
            v.depth = if polygon.w_buffer {
                w.clamp(0, 0xFF_FFFF) as i32
            } else {
                ((z * 0x4000 / w + 0x3FFF) * 0x200).clamp(0, 0xFF_FFFF) as i32
            };
            top = top.min(v.screen[1]);
            bottom = bottom.max(v.screen[1]);
        }
        (polygon.top, polygon.bottom) = (top, bottom);
    }

    // ── Tests ───────────────────────────────────────────────────────────

    /// Whether any part of the box may be inside the view volume: it is
    /// outside only when all eight corners are beyond the same plane.
    fn box_test(&mut self, p: &[u32; 32]) {
        let half = |word: u32, high: bool| i32::from((word >> if high { 16 } else { 0 }) as i16);
        let (x, y, z) = (half(p[0], false), half(p[0], true), half(p[1], false));
        let (w, h, d) = (half(p[1], true), half(p[2], false), half(p[2], true));
        let clip = *self.clip();
        let corners: [[i32; 4]; 8] = std::array::from_fn(|i| {
            let corner = [
                x + if i & 1 != 0 { w } else { 0 },
                y + if i & 2 != 0 { h } else { 0 },
                z + if i & 4 != 0 { d } else { 0 },
            ];
            transform(&clip, corner)
        });
        let outside = (0..6).any(|plane| {
            let axis = plane / 2;
            corners.iter().all(|c| if plane & 1 == 0 { c[axis] > c[3] } else { c[axis] < -c[3] })
        });
        self.box_result = !outside;
    }
}

/// A 5-bit field.
fn widen5(value: u32) -> i32 {
    (value & 0x1F) as i32
}

nds_state::fields!(Light { direction, half, color });
nds_state::fields!(Geometry {
    fifo,
    packed,
    packed_left,
    params,
    param_count,
    current,
    swap_pending,
    mode,
    projection,
    position,
    vector,
    texture,
    clip,
    clip_dirty,
    projection_stack,
    position_stack,
    vector_stack,
    texture_stack,
    projection_sp,
    position_sp,
    stack_error,
    last,
    color,
    raw_tex,
    tex,
    attr_pending,
    attr,
    tex_params,
    palette_base,
    primitive,
    in_list,
    strip,
    strip_count,
    strip_odd,
    viewport,
    lights,
    diffuse,
    ambient,
    specular,
    emission,
    shininess_table,
    shininess,
    box_result,
    position_result,
    vector_result,
    building,
    building_vertices,
    swap_params,
    rendering,
    rendering_params,
    overflow,
});

#[cfg(test)]
mod tests {
    use super::*;

    fn run(geometry: &mut Geometry, commands: &[(u8, &[u32])]) {
        for &(command, params) in commands {
            if params.is_empty() {
                geometry.write_port(0x400 + u32::from(command) * 4, 0);
            }
            for &p in params {
                geometry.write_port(0x400 + u32::from(command) * 4, p);
            }
        }
    }

    #[test]
    fn matrices_multiply_and_stack() {
        let mut g = Geometry::default();
        run(&mut g, &[(0x10, &[1]), (0x1C, &[0x1000, 0x2000, 0x3000])]);
        assert_eq!(&g.clip()[12..15], &[0x1000, 0x2000, 0x3000]);
        run(&mut g, &[(0x11, &[]), (0x1B, &[0x2000, 0x2000, 0x2000])]);
        assert_eq!(g.position_sp, 1);
        assert_eq!(g.clip()[0], 0x2000);
        run(&mut g, &[(0x12, &[1])]);
        assert_eq!(g.clip()[0], 0x1000);
        assert!(!g.stack_error);
        run(&mut g, &[(0x12, &[1])]);
        assert!(g.stack_error, "popping an empty stack");
    }

    #[test]
    fn packed_commands_take_their_parameters() {
        let mut g = Geometry::default();
        // MTX_MODE, IDENTITY (no parameters), COLOR, then their parameters.
        g.write_fifo(0x0020_1510);
        g.write_fifo(1);
        g.write_fifo(0x001F);
        assert_eq!(g.mode, 1);
        assert_eq!(g.color, [63, 0, 0]);
    }

    #[test]
    fn a_triangle_becomes_a_polygon_and_the_swap_waits() {
        let mut g = Geometry::default();
        run(
            &mut g,
            &[
                (0x29, &[0x001F_00C0]),
                (0x40, &[0]),
                (0x23, &[0x0000_F000, 0]),
                (0x23, &[0x0000_1000, 0]),
                (0x23, &[0x1000_0000, 0]),
                (0x50, &[0]),
            ],
        );
        assert!(g.swap_pending);
        run(&mut g, &[(0x10, &[2])]);
        assert_eq!(g.mode, 0, "commands wait for VBlank after a swap");
        assert_eq!(g.fifo_len(), 1);
        assert!(g.vblank());
        assert_eq!(g.mode, 2);
        assert_eq!(g.rendering.len(), 1);
        let screen: Vec<_> = g.rendering[0].vertices.as_slice().iter().map(|v| v.screen).collect();
        assert_eq!(screen, [[0, 96], [256, 96], [128, 0]]);
    }

    #[test]
    fn back_faces_are_culled() {
        let mut g = Geometry::default();
        // Only front faces shown; this triangle winds the other way.
        run(
            &mut g,
            &[
                (0x29, &[0x001F_0080]),
                (0x40, &[0]),
                (0x23, &[0x0000_F000, 0]),
                (0x23, &[0x1000_0000, 0]),
                (0x23, &[0x0000_1000, 0]),
            ],
        );
        assert_eq!(g.ram_count(), (0, 0));
    }
}
