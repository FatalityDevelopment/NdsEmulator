//! Clipping a polygon against the six planes of the view volume in clip
//! space (−w ≤ x, y, z ≤ w), one plane at a time. A new vertex sits where
//! an edge crosses the plane, with its colour and texture coordinates
//! interpolated linearly in clip space. A convex polygon gains at most one
//! vertex per plane: a quad ends with at most 10.
//!
//! Reference: GBATEK "DS 3D Polygon Definitions by Vertices" (clipping).

use super::Vertex;

/// The most vertices a clipped polygon has.
pub(crate) const MAX: usize = 10;

/// A polygon's vertices, stored inline.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Vertices {
    vertices: [Vertex; MAX],
    len: usize,
}

impl Vertices {
    /// The vertices of `input` (at most 4).
    pub(crate) fn from_slice(input: &[Vertex]) -> Self {
        let mut vertices = [Vertex::default(); MAX];
        vertices[..input.len()].copy_from_slice(input);
        Self { vertices, len: input.len() }
    }

    pub(crate) fn len(&self) -> usize {
        self.len
    }

    pub(crate) fn as_slice(&self) -> &[Vertex] {
        &self.vertices[..self.len]
    }

    pub(crate) fn as_mut_slice(&mut self) -> &mut [Vertex] {
        &mut self.vertices[..self.len]
    }

    fn push(&mut self, vertex: Vertex) {
        if self.len < MAX {
            self.vertices[self.len] = vertex;
            self.len += 1;
        }
    }
}

/// The signed distance of `v` to `plane` (0 right, 1 left, 2 top, 3
/// bottom, 4 far, 5 near); inside when ≥ 0.
fn distance(v: &Vertex, plane: usize) -> i64 {
    let [x, y, z, w] = v.clip.map(i64::from);
    match plane {
        0 => w - x,
        1 => w + x,
        2 => w - y,
        3 => w + y,
        4 => w - z,
        _ => w + z,
    }
}

/// Clips `polygon` in place; fewer than 3 vertices means nothing is left.
pub(crate) fn clip(polygon: &mut Vertices) {
    for plane in 0..6 {
        if polygon.as_slice().iter().all(|v| distance(v, plane) >= 0) {
            continue;
        }
        let input = *polygon;
        let input = input.as_slice();
        polygon.len = 0;
        for (i, a) in input.iter().enumerate() {
            let b = &input[(i + 1) % input.len()];
            let (da, db) = (distance(a, plane), distance(b, plane));
            if da >= 0 {
                polygon.push(*a);
            }
            if (da >= 0) != (db >= 0) {
                // Always from the inside vertex, so an edge two polygons
                // share is cut at the same point for both.
                polygon.push(if da >= 0 {
                    interpolate(a, b, da, da - db)
                } else {
                    interpolate(b, a, db, db - da)
                });
            }
        }
        if polygon.len < 3 {
            return;
        }
    }
}

/// The point `numerator / denominator` of the way from `a` to `b`.
fn interpolate(a: &Vertex, b: &Vertex, numerator: i64, denominator: i64) -> Vertex {
    let lerp = |x: i32, y: i32| -> i32 {
        if denominator == 0 {
            return x;
        }
        // In 64 bits: clip coordinates near or behind the eye are large
        // enough for their 32-bit difference to wrap.
        let delta = (i64::from(y) - i64::from(x)) * numerator;
        // Rounded to the nearest, halves away from zero.
        let half = denominator / 2;
        let step =
            if delta >= 0 { (delta + half) / denominator } else { (delta - half) / denominator };
        (i64::from(x) + step) as i32
    };
    Vertex {
        clip: std::array::from_fn(|i| lerp(a.clip[i], b.clip[i])),
        color: std::array::from_fn(|i| lerp(a.color[i], b.color[i])),
        tex: std::array::from_fn(|i| lerp(a.tex[i], b.tex[i])),
        ..Vertex::default()
    }
}

nds_state::fields!(Vertices { vertices, len });

#[cfg(test)]
mod tests {
    use super::*;

    fn vertex(x: i32, y: i32) -> Vertex {
        Vertex { clip: [x, y, 0, 0x1000], color: [x.max(0) >> 6, 0, 0], ..Vertex::default() }
    }

    #[test]
    fn a_triangle_across_the_right_edge_becomes_a_quad() {
        let mut polygon =
            Vertices::from_slice(&[vertex(0, 0), vertex(0x2000, 0), vertex(0, 0x800)]);
        clip(&mut polygon);
        let points: Vec<_> = polygon.as_slice().iter().map(|v| [v.clip[0], v.clip[1]]).collect();
        assert_eq!(points, [[0, 0], [0x1000, 0], [0x1000, 0x400], [0, 0x800]]);
        assert_eq!(polygon.as_slice()[1].color[0], 0x40, "colour is interpolated");
    }

    #[test]
    fn a_polygon_outside_disappears() {
        let mut polygon =
            Vertices::from_slice(&[vertex(0x2000, 0), vertex(0x3000, 0), vertex(0x2000, 0x800)]);
        clip(&mut polygon);
        assert!(polygon.len() < 3);
    }

    #[test]
    fn edges_far_apart_in_clip_space_are_cut_where_they_cross() {
        // x runs from -2^30 to 2^30: the 32-bit difference would wrap.
        let far = |x: i32, w: i32| Vertex { clip: [x, 0, 0, w], ..Vertex::default() };
        let mut polygon = Vertices::from_slice(&[
            far(-0x4000_0000, 0x1000),
            far(0x4000_0000, 0x1000),
            far(0, 0x1000),
        ]);
        clip(&mut polygon);
        assert!(polygon.as_slice().iter().all(|v| v.clip[0].abs() <= 0x1000), "{polygon:?}");
    }
}
