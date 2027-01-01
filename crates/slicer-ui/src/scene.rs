//! Vertex data for the 3D view, built once per model, bed or slice and
//! then handed to the GPU: the model as triangles with flat normals, the
//! bed with its grid, and every extrusion as a solid strand.

use std::ops::Range;

use slicer_core::Mesh;
use slicer_fdm::{Layer, Path, PathKind, Toolpaths};

use crate::camera::Mat4;
use crate::plate::{MeshTransform, Model, Placement, bounds_2d};

/// Grid spacing on the bed in millimetres.
const GRID_STEP: f64 = 10.0;

/// Triangles to draw, three corners each, with the normal of the triangle
/// at every corner.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Triangles {
    /// Corner positions.
    pub positions: Vec<[f32; 3]>,
    /// Unit normal at each corner.
    pub normals: Vec<[f32; 3]>,
}

impl Triangles {
    /// Adds a triangle; one without area is left out.
    pub(crate) fn push(&mut self, corners: [[f32; 3]; 3]) {
        let [a, b, c] = corners;
        let u = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
        let v = [c[0] - a[0], c[1] - a[1], c[2] - a[2]];
        let n = [
            u[1] * v[2] - u[2] * v[1],
            u[2] * v[0] - u[0] * v[2],
            u[0] * v[1] - u[1] * v[0],
        ];
        let length = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
        // Also false for NaN.
        if length.partial_cmp(&0.0) != Some(std::cmp::Ordering::Greater) {
            return;
        }
        let n = [n[0] / length, n[1] / length, n[2] / length];
        self.positions.extend(corners);
        self.normals.extend([n; 3]);
    }
}

/// Line segments to draw, two ends each.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Lines {
    /// Segment ends.
    pub positions: Vec<[f32; 3]>,
    /// RGBA colour at each end.
    pub colors: Vec<[u8; 4]>,
}

impl Lines {
    fn push(&mut self, a: [f32; 3], b: [f32; 3], color: [u8; 4]) {
        self.positions.extend([a, b]);
        self.colors.extend([color, color]);
    }
}

/// Corners per strand segment.
pub const CORNERS_PER_SEGMENT: usize = 8;

/// Indices per strand segment: four sides of two triangles.
pub const INDICES_PER_SEGMENT: usize = 24;

/// Strand segments in one set of GPU buffers. Few enough that 16 bits hold
/// the number of every corner, without 65535, which WebGL 2 reserves.
pub const SEGMENTS_PER_CHUNK: usize = 8000;

/// The triangles of [`SEGMENTS_PER_CHUNK`] segments as corner numbers. All
/// segments are built alike, so every chunk of [`Strands`] shares them.
pub fn strand_indices() -> Vec<u16> {
    (0..SEGMENTS_PER_CHUNK * CORNERS_PER_SEGMENT)
        .step_by(CORNERS_PER_SEGMENT)
        .flat_map(|base| {
            (0..4).flat_map(move |i| {
                let j = (i + 1) % 4;
                [i, j, 4 + j, i, 4 + j, 4 + i].map(|corner| (base + corner) as u16)
            })
        })
        .collect()
}

/// Splits a range of segments at the chunks of [`SEGMENTS_PER_CHUNK`]: the
/// number of each chunk and the segments in it, counted from its start.
pub fn chunks_of(segments: Range<usize>) -> impl Iterator<Item = (usize, Range<usize>)> {
    let chunks = if segments.is_empty() {
        0..0
    } else {
        segments.start / SEGMENTS_PER_CHUNK..segments.end.div_ceil(SEGMENTS_PER_CHUNK)
    };
    chunks.map(move |chunk| {
        let first = chunk * SEGMENTS_PER_CHUNK;
        let start = segments.start.max(first) - first;
        let end = segments.end.min(first + SEGMENTS_PER_CHUNK) - first;
        (chunk, start..end)
    })
}

/// Extrusions as solid strands, grouped by layer: every segment is a prism
/// with a diamond cross-section as wide as its line and as high as its
/// layer. The normals at the four corners point outwards, so the strand
/// looks round when lit. The triangles are in [`strand_indices`].
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Strands {
    /// Corner positions, eight per segment.
    pub positions: Vec<[f32; 3]>,
    /// Unit normal at each corner, in 127ths; the fourth number only fills
    /// up to four bytes.
    pub normals: Vec<[i8; 4]>,
    /// RGBA colour at each corner.
    pub colors: Vec<[u8; 4]>,
    /// Number of segments up to the end of each layer.
    pub layer_ends: Vec<usize>,
}

impl Strands {
    /// Segments of the layers below `layer`.
    pub fn below(&self, layer: usize) -> Range<usize> {
        0..self.start_of(layer)
    }

    /// Segments of `layer`; empty past the last layer.
    pub fn layer(&self, layer: usize) -> Range<usize> {
        let start = self.start_of(layer);
        start..self.layer_ends.get(layer).copied().unwrap_or(start)
    }

    /// Number of segments in every layer.
    pub fn segments_per_layer(&self) -> Vec<usize> {
        (0..self.layer_ends.len())
            .map(|layer| self.layer(layer).len())
            .collect()
    }

    fn start_of(&self, layer: usize) -> usize {
        match layer.checked_sub(1) {
            None => 0,
            Some(previous) => self
                .layer_ends
                .get(previous)
                .or(self.layer_ends.last())
                .copied()
                .unwrap_or(0),
        }
    }

    /// Adds the segment from `a` to `b` with its centre at the heights `z`
    /// at `a` and at `b`; one without length is left out.
    fn push(
        &mut self,
        a: [f64; 2],
        b: [f64; 2],
        z: [f64; 2],
        [width, height]: [f64; 2],
        color: [u8; 4],
    ) {
        if !has_length(a, b) {
            return;
        }
        let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
        let length = (dx * dx + dy * dy).sqrt();
        let side = [-dy / length, dx / length];
        let (w, h) = (width / 2.0, height / 2.0);
        for (p, z) in [(a, z[0]), (b, z[1])] {
            for (offset, normal) in [
                ([side[0] * w, side[1] * w, 0.0], [side[0], side[1], 0.0]),
                ([0.0, 0.0, h], [0.0, 0.0, 1.0]),
                ([-side[0] * w, -side[1] * w, 0.0], [-side[0], -side[1], 0.0]),
                ([0.0, 0.0, -h], [0.0, 0.0, -1.0]),
            ] {
                self.positions.push([
                    (p[0] + offset[0]) as f32,
                    (p[1] + offset[1]) as f32,
                    (z + offset[2]) as f32,
                ]);
                let [x, y, z] = normal.map(|v| (v * 127.0).round() as i8);
                self.normals.push([x, y, z, 0]);
                self.colors.push(color);
            }
        }
    }
}

/// The triangles of a mesh in its own coordinates. Triangles without area
/// are left out; their normal is undefined.
pub fn mesh_triangles(mesh: &Mesh) -> Triangles {
    let corners = 3 * mesh.triangles.len();
    let mut triangles = Triangles {
        positions: Vec::with_capacity(corners),
        normals: Vec::with_capacity(corners),
    };
    let corner = |i: u32| {
        let v = mesh.vertices.get(i as usize).copied().unwrap_or_default();
        [v[0] as f32, v[1] as f32, v[2] as f32]
    };
    for t in &mesh.triangles {
        triangles.push([corner(t[0]), corner(t[1]), corner(t[2])]);
    }
    triangles
}

/// Maps the model's own coordinates to the bed for a placement: scaled,
/// turned around Z, and moved so that the middle of its outline is at the
/// placement's centre, as [`crate::plate::placed_outline`] shows it.
pub fn model_matrix(model: &Model, placement: &Placement) -> Mat4 {
    let (sin, cos) = placement.rotation_deg.to_radians().sin_cos();
    let s = placement.scale;
    let turn = |p: [f64; 2]| [(p[0] * cos - p[1] * sin) * s, (p[0] * sin + p[1] * cos) * s];
    let (lo, hi) = bounds_2d(model.hull.iter().map(|&p| turn(p))).unwrap_or_default();
    let shift = [
        placement.center[0] - (lo[0] + hi[0]) / 2.0,
        placement.center[1] - (lo[1] + hi[1]) / 2.0,
    ];
    [
        (cos * s) as f32,
        (sin * s) as f32,
        0.0,
        0.0,
        (-sin * s) as f32,
        (cos * s) as f32,
        0.0,
        0.0,
        0.0,
        0.0,
        s as f32,
        0.0,
        shift[0] as f32,
        shift[1] as f32,
        0.0,
        1.0,
    ]
}

/// Maps a mesh to the object's coordinates for a part or volume transform:
/// scaled and turned around the centre of its bounding box, then moved by
/// the transform's offset. This is the matrix form of
/// [`MeshTransform::applied`].
pub fn mesh_matrix(transform: &MeshTransform, mesh: &Mesh) -> Mat4 {
    let center = mesh.bounds().map_or([0.0; 3], |(lo, hi)| {
        [0, 1, 2].map(|axis| (lo[axis] + hi[axis]) / 2.0)
    });
    let rotation = transform.rotation();
    let translation = transform.translation(center);
    [
        rotation[0][0] as f32,
        rotation[1][0] as f32,
        rotation[2][0] as f32,
        0.0,
        rotation[0][1] as f32,
        rotation[1][1] as f32,
        rotation[2][1] as f32,
        0.0,
        rotation[0][2] as f32,
        rotation[1][2] as f32,
        rotation[2][2] as f32,
        0.0,
        translation[0] as f32,
        translation[1] as f32,
        translation[2] as f32,
        1.0,
    ]
}

/// The first model that a ray from `origin` in direction `dir` hits, and
/// how far along the ray: `models` are each model's matrix (see
/// [`model_matrix`]) and mesh.
pub fn pick(
    models: &[(Mat4, &Mesh)],
    origin: [f32; 3],
    dir: [f32; 3],
) -> Option<(usize, f32, usize)> {
    let mut best: Option<(usize, f32, usize)> = None;
    for (index, (matrix, mesh)) in models.iter().enumerate() {
        let corners: Vec<[f32; 3]> = mesh
            .vertices
            .iter()
            .map(|v| {
                let p = [v[0] as f32, v[1] as f32, v[2] as f32];
                let row = |r: usize| {
                    matrix[r] * p[0] + matrix[4 + r] * p[1] + matrix[8 + r] * p[2] + matrix[12 + r]
                };
                [row(0), row(1), row(2)]
            })
            .collect();
        for (triangle, t) in mesh.triangles.iter().enumerate() {
            let [Some(&a), Some(&b), Some(&c)] = t.map(|i| corners.get(i as usize)) else {
                continue;
            };
            if let Some(distance) = ray_triangle(origin, dir, [a, b, c])
                && best.is_none_or(|(_, d, _)| distance < d)
            {
                best = Some((index, distance, triangle));
            }
        }
    }
    best
}

/// Distance along the ray to the triangle, if the ray hits it from either
/// side (Möller and Trumbore 1997).
fn ray_triangle(origin: [f32; 3], dir: [f32; 3], [a, b, c]: [[f32; 3]; 3]) -> Option<f32> {
    let sub = |p: [f32; 3], q: [f32; 3]| [p[0] - q[0], p[1] - q[1], p[2] - q[2]];
    let cross = |p: [f32; 3], q: [f32; 3]| {
        [
            p[1] * q[2] - p[2] * q[1],
            p[2] * q[0] - p[0] * q[2],
            p[0] * q[1] - p[1] * q[0],
        ]
    };
    let dot = |p: [f32; 3], q: [f32; 3]| p[0] * q[0] + p[1] * q[1] + p[2] * q[2];
    let (e1, e2) = (sub(b, a), sub(c, a));
    let p = cross(dir, e2);
    let det = dot(e1, p);
    if det.abs() < 1e-12 {
        return None;
    }
    let s = sub(origin, a);
    let u = dot(s, p) / det;
    let q = cross(s, e1);
    let v = dot(dir, q) / det;
    let t = dot(e2, q) / det;
    (u >= 0.0 && v >= 0.0 && u + v <= 1.0 && t > 0.0).then_some(t)
}

/// How many segments a round bed is drawn with: its border and the fan of
/// the plate.
const BED_SEGMENTS: usize = 72;

/// The middle of the bed in view coordinates, where the origin stays the
/// front left corner of the bed's bounding box.
fn bed_centre(bed: [f64; 2]) -> [f64; 2] {
    [bed[0] / 2.0, bed[1] / 2.0]
}

/// The points of the circle a round bed is drawn as, `BED_SEGMENTS` of them
/// counter-clockwise from the front.
fn bed_circle(bed: [f64; 2]) -> Vec<[f64; 2]> {
    let centre = bed_centre(bed);
    let radius = bed[0] / 2.0;
    (0..BED_SEGMENTS)
        .map(|i| {
            let angle = i as f64 / BED_SEGMENTS as f64 * std::f64::consts::TAU;
            [
                centre[0] + radius * angle.cos(),
                centre[1] + radius * angle.sin(),
            ]
        })
        .collect()
}

/// The bed surface, just below Z = 0 so that the grid and the first
/// layer stay visible on it. A round bed is a circle of the diameter
/// `bed[0]` around the middle of the bed, drawn as a fan of
/// `BED_SEGMENTS` triangles.
pub fn bed_plate(bed: [f64; 2], round: bool) -> Triangles {
    let z = -0.05;
    let mut triangles = Triangles::default();
    if round {
        let centre = bed_centre(bed);
        let middle = [centre[0] as f32, centre[1] as f32, z];
        let circle = bed_circle(bed);
        for i in 0..circle.len() {
            let a = circle[i];
            let b = circle[(i + 1) % circle.len()];
            triangles.push([
                middle,
                [a[0] as f32, a[1] as f32, z],
                [b[0] as f32, b[1] as f32, z],
            ]);
        }
        return triangles;
    }
    let (x, y) = (bed[0] as f32, bed[1] as f32);
    triangles.push([[0.0, 0.0, z], [x, 0.0, z], [x, y, z]]);
    triangles.push([[0.0, 0.0, z], [x, y, z], [0.0, y, z]]);
    triangles
}

/// A grid on the bed every 10 mm and its border, in `grid` and `border`
/// colours. On a round bed the border is the circle and every grid line is
/// cut to the chord of the circle.
pub fn bed_grid(bed: [f64; 2], round: bool, grid: [u8; 4], border: [u8; 4]) -> Lines {
    let mut lines = Lines::default();
    let (x, y) = (bed[0] as f32, bed[1] as f32);
    let centre = bed_centre(bed);
    let radius = bed[0] / 2.0;
    for (axis, size) in bed.into_iter().enumerate() {
        let steps = (size / GRID_STEP).ceil() as usize;
        for step in 1..steps {
            let at = step as f64 * GRID_STEP;
            let (a, b): ([f64; 3], [f64; 3]) = if round {
                // Half the length of the chord of the circle at `at`.
                let offset = at - centre[axis];
                let half = radius * radius - offset * offset;
                if half <= 0.0 {
                    continue;
                }
                let half = half.sqrt();
                let (low, high) = (centre[1 - axis] - half, centre[1 - axis] + half);
                if axis == 0 {
                    ([at, low, 0.0], [at, high, 0.0])
                } else {
                    ([low, at, 0.0], [high, at, 0.0])
                }
            } else if axis == 0 {
                ([at, 0.0, 0.0], [at, y as f64, 0.0])
            } else {
                ([0.0, at, 0.0], [x as f64, at, 0.0])
            };
            lines.push(
                [a[0] as f32, a[1] as f32, a[2] as f32],
                [b[0] as f32, b[1] as f32, b[2] as f32],
                grid,
            );
        }
    }
    if round {
        let circle = bed_circle(bed);
        for i in 0..circle.len() {
            let a = circle[i];
            let b = circle[(i + 1) % circle.len()];
            lines.push(
                [a[0] as f32, a[1] as f32, 0.0],
                [b[0] as f32, b[1] as f32, 0.0],
                border,
            );
        }
        return lines;
    }
    let corners = [[0.0, 0.0, 0.0], [x, 0.0, 0.0], [x, y, 0.0], [0.0, y, 0.0]];
    for i in 0..4 {
        lines.push(corners[i], corners[(i + 1) % 4], border);
    }
    lines
}

/// Adds the outline of the prime tower to the lines of the bed. `contours`
/// are the closed outlines of its wall in bed coordinates (see
/// `slicer_fdm::tower_footprint`), drawn as they are; without them the tower
/// is a square of side `tower[2]` around `(tower[0], tower[1])`, with its
/// diagonals.
pub fn tower_outline(
    lines: &mut Lines,
    tower: [f64; 3],
    contours: &[Vec<[f64; 2]>],
    colour: [u8; 4],
) {
    let (cx, cy, side) = (tower[0], tower[1], tower[2]);
    if side <= 0.0 {
        return;
    }
    if !contours.is_empty() {
        for contour in contours.iter().filter(|c| c.len() >= 2) {
            for (i, a) in contour.iter().enumerate() {
                let b = contour[(i + 1) % contour.len()];
                lines.push(
                    [a[0] as f32, a[1] as f32, 0.02],
                    [b[0] as f32, b[1] as f32, 0.02],
                    colour,
                );
            }
        }
        return;
    }
    let half = side / 2.0;
    let (x0, x1) = ((cx - half) as f32, (cx + half) as f32);
    let (y0, y1) = ((cy - half) as f32, (cy + half) as f32);
    let z = 0.02;
    let corners = [[x0, y0, z], [x1, y0, z], [x1, y1, z], [x0, y1, z]];
    for i in 0..4 {
        lines.push(corners[i], corners[(i + 1) % 4], colour);
    }
    lines.push(corners[0], corners[2], colour);
    lines.push(corners[1], corners[3], colour);
}

/// Every extrusion of every layer as a strand, leaving out the kinds in
/// `hidden`; `color` gives each path's colour from the path, the number of
/// its layer, the layer and the number of the path in [`Layer::paths`].
/// Lines are `line_width` wide unless the path has its own width, and as
/// high as their layer. The loops of a layer of vase mode that rises
/// ([`Layer::rises`]) climb from the height of the layer below to their own
/// as they go round, like the nozzle.
pub fn toolpath_strands(
    toolpaths: &Toolpaths,
    line_width: f64,
    hidden: &[PathKind],
    color: impl Fn(&Path, usize, &Layer, usize) -> [u8; 3],
) -> Strands {
    let mut strands = Strands::default();
    for (index, layer) in toolpaths.layers.iter().enumerate() {
        let z = layer.z - layer.height / 2.0;
        let rises = layer.rises();
        let shown = (layer.paths.iter().enumerate()).filter(|(_, p)| !hidden.contains(&p.kind));
        for (number, path) in shown {
            let [r, g, b] = color(path, index, layer, number);
            let size = [path.width.unwrap_or(line_width), layer.height];
            let climb = if rises {
                climb(&path.points, z - layer.height, layer.height)
            } else {
                Vec::new()
            };
            let at = |i: usize| climb.get(i).copied().unwrap_or(z);
            for (i, pair) in path.points.windows(2).enumerate() {
                strands.push(pair[0], pair[1], [at(i), at(i + 1)], size, [r, g, b, 255]);
            }
            if let (true, Some(&first), Some(&last)) = (
                path.closed && path.points.len() > 2,
                path.points.first(),
                path.points.last(),
            ) {
                let n = path.points.len();
                strands.push(last, first, [at(n - 1), at(n)], size, [r, g, b, 255]);
            }
        }
        strands
            .layer_ends
            .push(strands.positions.len() / CORNERS_PER_SEGMENT);
    }
    strands
}

/// Whether the segment from `a` to `b` is long enough to be drawn; one
/// with a length of NaN is not.
fn has_length(a: [f64; 2], b: [f64; 2]) -> bool {
    let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
    let length = (dx * dx + dy * dy).sqrt();
    length.partial_cmp(&1e-9) == Some(std::cmp::Ordering::Greater)
}

/// The number of segments [`toolpath_strands`] draws for `path`: one
/// between every two points and one back to the first point of a loop,
/// leaving out those without length.
pub fn path_segments(path: &Path) -> usize {
    let mut segments = path
        .points
        .windows(2)
        .filter(|pair| has_length(pair[0], pair[1]))
        .count();
    if path.closed
        && path.points.len() > 2
        && let (Some(&first), Some(&last)) = (path.points.first(), path.points.last())
        && has_length(last, first)
    {
        segments += 1;
    }
    segments
}

/// The path that segment `segment` of `layer` belongs to, counted from 0 in
/// the order [`toolpath_strands`] draws them without the kinds in `hidden`:
/// the index of the path in [`Layer::paths`] and the number of the segment
/// in the path. `None` past the last segment.
pub fn segment_owner(layer: &Layer, hidden: &[PathKind], segment: usize) -> Option<(usize, usize)> {
    let mut remaining = segment;
    for (index, path) in layer.paths.iter().enumerate() {
        if hidden.contains(&path.kind) {
            continue;
        }
        let count = path_segments(path);
        if remaining < count {
            return Some((index, remaining));
        }
        remaining -= count;
    }
    None
}

/// Heights of a closed loop through `points` that climbs by `rise` from
/// `from` as it goes round, in proportion to the length gone: one for every
/// point and one more for the way back to the first.
fn climb(points: &[[f64; 2]], from: f64, rise: f64) -> Vec<f64> {
    let length = |a: [f64; 2], b: [f64; 2]| {
        let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
        (dx * dx + dy * dy).sqrt()
    };
    let mut done = vec![0.0];
    for (i, &p) in points.iter().enumerate() {
        let next = points[(i + 1) % points.len()];
        let last = done.last().copied().unwrap_or(0.0);
        done.push(last + length(p, next));
    }
    let total = done.last().copied().unwrap_or(0.0).max(1e-9);
    done.iter().map(|d| from + rise * d / total).collect()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use slicer_fdm::{Layer, Path, PathKind};
    use slicer_profiles::Settings;

    use super::*;
    use crate::camera::transform_point;
    use crate::plate::placed_outline;
    use crate::view::path_color;

    #[test]
    fn segments_of_paths_match_the_strands() {
        let path = |kind, points: Vec<[f64; 2]>, closed| Path {
            kind,
            points,
            closed,
            travel_inside: false,
            extruder: 0,
            object: 0,
            width: None,
            height: None,
            travel: Vec::new(),
            hanging: false,
            overhang: 0,
            loop_length: None,
        };
        let layer = Layer {
            z: 0.2,
            height: 0.2,
            paths: vec![
                path(
                    PathKind::OuterWall,
                    vec![[0.0, 0.0], [1.0, 0.0], [1.0, 1.0]],
                    false,
                ),
                path(
                    PathKind::OuterWall,
                    vec![[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]],
                    true,
                ),
                // Two equal points: one segment without length.
                path(
                    PathKind::OuterWall,
                    vec![[0.0, 0.0], [0.0, 0.0], [1.0, 0.0]],
                    false,
                ),
                path(PathKind::SparseInfill, vec![[0.0, 0.0], [1.0, 0.0]], false),
            ],
            spiral: false,
        };
        let hidden = [PathKind::SparseInfill];
        let toolpaths = Toolpaths {
            layers: vec![layer.clone()],
            ..Default::default()
        };
        let strands = toolpath_strands(&toolpaths, 0.4, &hidden, |_, _, _, _| [0, 0, 0]);
        let visible: usize = (layer.paths.iter())
            .filter(|path| !hidden.contains(&path.kind))
            .map(path_segments)
            .sum();
        assert_eq!(visible, 7);
        assert_eq!(strands.segments_per_layer(), vec![visible]);
        assert_eq!(segment_owner(&layer, &hidden, 0), Some((0, 0)));
        assert_eq!(segment_owner(&layer, &hidden, 2), Some((1, 0)));
        assert_eq!(segment_owner(&layer, &hidden, 5), Some((1, 3)));
        assert_eq!(segment_owner(&layer, &hidden, 6), Some((2, 0)));
        assert_eq!(segment_owner(&layer, &hidden, 7), None);
        // Shown, the infill comes last.
        assert_eq!(segment_owner(&layer, &[], 7), Some((3, 0)));
    }

    #[test]
    fn mesh_matrix_matches_the_transformed_mesh() {
        let mesh = Mesh::cuboid(10.0, 4.0, 6.0);
        let transform = MeshTransform {
            offset: [3.0, -2.0, 5.0],
            rotation_deg: [10.0, 20.0, 30.0],
            scale: 1.5,
        };
        let matrix = mesh_matrix(&transform, &mesh);
        let applied = transform.applied(&mesh);
        for (corner, expected) in mesh.vertices.iter().zip(&applied.vertices) {
            let point = transform_point(&matrix, corner.map(|value| value as f32)).unwrap();
            for axis in 0..3 {
                assert!(
                    (point[axis] - expected[axis] as f32).abs() < 1e-4,
                    "{point:?} {expected:?}"
                );
            }
        }
    }

    fn path(kind: PathKind, points: Vec<[f64; 2]>, closed: bool) -> Path {
        Path {
            kind,
            points,
            closed,
            travel_inside: false,
            extruder: 0,
            object: 0,
            width: None,
            height: None,
            travel: Vec::new(),
            hanging: false,
            overhang: 0,
            loop_length: None,
        }
    }

    #[test]
    fn mesh_has_flat_normals_and_skips_slivers() {
        let mut mesh = Mesh::cuboid(10.0, 20.0, 5.0);
        mesh.triangles.push([0, 0, 1]);
        let triangles = mesh_triangles(&mesh);
        assert_eq!(triangles.positions.len(), 36);
        assert_eq!(triangles.normals.len(), 36);
        for (corners, normals) in triangles
            .positions
            .chunks(3)
            .zip(triangles.normals.chunks(3))
        {
            let n = normals[0];
            assert!(normals.iter().all(|&m| m == n));
            assert!((n[0] * n[0] + n[1] * n[1] + n[2] * n[2] - 1.0).abs() < 1e-6);
            // The cuboid's faces are axis-aligned and point outwards.
            let axis = (0..3).find(|&a| n[a].abs() > 0.99).unwrap();
            let centre = corners.iter().map(|c| c[axis]).sum::<f32>() / 3.0;
            let (lo, hi) = (
                mesh.bounds().unwrap().0[axis],
                mesh.bounds().unwrap().1[axis],
            );
            let mid = ((lo + hi) / 2.0) as f32;
            assert_eq!(n[axis] > 0.0, centre > mid);
        }
    }

    #[test]
    fn model_matrix_matches_the_outline() {
        let mut mesh = Mesh::cuboid(20.0, 10.0, 5.0);
        mesh.translate([3.0, 4.0, 0.0]);
        let model = Model::from_mesh("cube", mesh).unwrap();
        let placement = Placement {
            center: [70.0, 40.0],
            rotation_deg: 30.0,
            scale: 1.5,
        };
        let m = model_matrix(&model, &placement);
        let outline = placed_outline(&model, &placement);
        for (corner, expected) in model.hull.iter().zip(&outline) {
            let p = transform_point(&m, [corner[0] as f32, corner[1] as f32, 2.0]).unwrap();
            assert!((p[0] - expected[0] as f32).abs() < 1e-3);
            assert!((p[1] - expected[1] as f32).abs() < 1e-3);
            assert!((p[2] - 3.0).abs() < 1e-6);
        }
    }

    #[test]
    fn rays_pick_the_nearest_model() {
        let model = Model::from_mesh("cube", Mesh::cuboid(10.0, 10.0, 10.0)).unwrap();
        let place = |x: f64| Placement {
            center: [x, 50.0],
            rotation_deg: 0.0,
            scale: 1.0,
        };
        let (left, right) = (
            model_matrix(&model, &place(30.0)),
            model_matrix(&model, &place(70.0)),
        );
        let models = [(left, &model.mesh), (right, &model.mesh)];
        // Straight down onto the right cube: hits its top at Z = 10.
        let (index, distance, triangle) =
            pick(&models, [70.0, 50.0, 100.0], [0.0, 0.0, -1.0]).unwrap();
        assert_eq!(index, 1);
        assert!((distance - 90.0).abs() < 1e-3);
        // The top face, pointing up.
        assert_eq!(
            crate::plate::face_normal(&model.mesh, triangle),
            Some([0.0, 0.0, 1.0])
        );
        // Along X through both: the left one is first.
        let (index, ..) = pick(&models, [0.0, 50.0, 5.0], [1.0, 0.0, 0.0]).unwrap();
        assert_eq!(index, 0);
        // Between them nothing is hit.
        assert!(pick(&models, [50.0, 50.0, 100.0], [0.0, 0.0, -1.0]).is_none());
    }

    #[test]
    fn bed_grid_and_plate() {
        let lines = bed_grid([25.0, 20.0], false, [1, 1, 1, 255], [2, 2, 2, 255]);
        // Lines at x = 10, 20 and y = 10, plus four border edges.
        assert_eq!(lines.positions.len(), 2 * (3 + 4));
        assert_eq!(lines.colors[0], [1, 1, 1, 255]);
        assert_eq!(lines.colors[13], [2, 2, 2, 255]);
        let plate = bed_plate([25.0, 20.0], false);
        assert_eq!(plate.positions.len(), 6);
        assert!(plate.normals.iter().all(|n| *n == [0.0, 0.0, 1.0]));
    }

    #[test]
    fn tower_outline_has_four_sides_and_two_diagonals() {
        let mut lines = Lines::default();
        tower_outline(&mut lines, [50.0, 60.0, 10.0], &[], [230, 140, 40, 255]);
        // Four sides and two diagonals, two ends each.
        assert_eq!(lines.positions.len(), 2 * 6);
        assert_eq!(lines.colors.len(), 2 * 6);
        assert!(lines.colors.iter().all(|c| *c == [230, 140, 40, 255]));
        assert!(lines.positions.iter().all(|p| p[2] == 0.02));
        // The square spans 45..55 and 55..65.
        let xs: Vec<f32> = lines.positions.iter().map(|p| p[0]).collect();
        let ys: Vec<f32> = lines.positions.iter().map(|p| p[1]).collect();
        assert!(xs.iter().all(|x| *x == 45.0 || *x == 55.0));
        assert!(ys.iter().all(|y| *y == 55.0 || *y == 65.0));
        // No side, no lines.
        let mut none = Lines::default();
        tower_outline(&mut none, [50.0, 60.0, 0.0], &[], [230, 140, 40, 255]);
        assert!(none.positions.is_empty());
    }

    #[test]
    fn tower_outline_draws_given_contours_closed() {
        let mut lines = Lines::default();
        let triangle = vec![vec![[0.0, 0.0], [10.0, 0.0], [5.0, 8.0]]];
        tower_outline(&mut lines, [5.0, 3.0, 10.0], &triangle, [1, 2, 3, 255]);
        // Three sides, two ends each, no diagonals.
        assert_eq!(lines.positions.len(), 6);
        assert!(lines.colors.iter().all(|c| *c == [1, 2, 3, 255]));
        assert!(lines.positions.iter().all(|p| p[2] == 0.02));
        assert_eq!(lines.positions[5], [0.0, 0.0, 0.02]);
    }

    #[test]
    fn round_bed_stays_inside_its_circle() {
        let bed = [40.0, 40.0];
        let centre = bed_centre(bed);
        let radius = bed[0] / 2.0;
        let inside = |p: [f32; 3]| {
            let (dx, dy) = (p[0] as f64 - centre[0], p[1] as f64 - centre[1]);
            (dx * dx + dy * dy).sqrt() <= radius + 1e-3
        };
        let plate = bed_plate(bed, true);
        assert_eq!(plate.positions.len(), BED_SEGMENTS * 3);
        assert!(plate.positions.iter().all(|p| inside(*p)));
        assert!(plate.normals.iter().all(|n| *n == [0.0, 0.0, 1.0]));
        let lines = bed_grid(bed, true, [1, 1, 1, 255], [2, 2, 2, 255]);
        // Every grid line and every border segment ends on or in the circle.
        assert!(lines.positions.iter().all(|p| inside(*p)));
        // The border is the circle itself: its points sit on the radius.
        let border = &lines.positions[lines.positions.len() - BED_SEGMENTS * 2..];
        assert!(border.iter().all(|p| {
            let (dx, dy) = (p[0] as f64 - centre[0], p[1] as f64 - centre[1]);
            ((dx * dx + dy * dy).sqrt() - radius).abs() < 1e-3
        }));
    }

    #[test]
    fn toolpaths_become_strands_per_layer() {
        let square = vec![[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]];
        let mut thin = path(PathKind::GapFill, vec![[0.0, 0.0], [2.0, 0.0]], false);
        thin.width = Some(0.2);
        let toolpaths = Toolpaths {
            layers: vec![
                Layer {
                    z: 0.2,
                    height: 0.2,
                    spiral: false,
                    paths: vec![path(PathKind::OuterWall, square.clone(), true)],
                },
                Layer {
                    z: 0.4,
                    height: 0.2,
                    spiral: false,
                    paths: vec![],
                },
                Layer {
                    z: 0.6,
                    height: 0.2,
                    spiral: false,
                    paths: vec![
                        path(PathKind::SparseInfill, square, false),
                        path(PathKind::Bridge, vec![[5.0, 5.0]], false),
                        thin,
                    ],
                },
            ],
            object_settings: Vec::new(),
            range_settings: Vec::new(),
        };
        let by_kind = |path: &Path, _: usize, _: &Layer, _: usize| path_color(path.kind);
        let strands = toolpath_strands(&toolpaths, 0.4, &[], by_kind);
        // Closed square: 4 segments; open: 3; a single point: none; thin: 1.
        assert_eq!(strands.layer_ends, [4, 4, 8]);
        assert_eq!(strands.segments_per_layer(), [4, 0, 4]);
        assert_eq!(strands.positions.len(), 8 * 8);
        assert_eq!(strands.normals.len(), strands.positions.len());
        assert_eq!(strands.colors.len(), strands.positions.len());
        // The first segment runs along +X at the middle of layer 0: its
        // corners lie 0.2 to the side and 0.1 above and below.
        assert_eq!(strands.positions[0], [0.0, 0.2, 0.1]);
        assert_eq!(strands.positions[1], [0.0, 0.0, 0.2]);
        assert_eq!(strands.positions[2], [0.0, -0.2, 0.1]);
        assert!((strands.positions[3][2]).abs() < 1e-6);
        assert_eq!(strands.normals[0], [0, 127, 0, 0]);
        assert_eq!(strands.normals[3], [0, 0, -127, 0]);
        // The thin line keeps its own width.
        let last = strands.positions.len() - 8;
        assert!((strands.positions[last][1] - 0.1).abs() < 1e-6);
        let [r, g, b] = path_color(PathKind::OuterWall);
        assert_eq!(strands.colors[0], [r, g, b, 255]);
        assert_eq!(strands.below(0), 0..0);
        assert_eq!(strands.layer(0), 0..4);
        assert_eq!(strands.layer(1), 4..4);
        assert_eq!(strands.below(2), 0..4);
        // Past the top everything counts as below.
        assert_eq!(strands.below(7), 0..8);
        assert_eq!(strands.layer(7), 8..8);
        // Hidden kinds are left out.
        let walls_only = toolpath_strands(
            &toolpaths,
            0.4,
            &[PathKind::SparseInfill, PathKind::GapFill],
            by_kind,
        );
        assert_eq!(walls_only.segments_per_layer(), [4, 0, 0]);
    }

    #[test]
    fn chunks_share_indices_that_fit_16_bits() {
        let indices = strand_indices();
        assert_eq!(indices.len(), SEGMENTS_PER_CHUNK * INDICES_PER_SEGMENT);
        assert_eq!(indices[..6], [0, 1, 5, 0, 5, 4]);
        assert_eq!(indices[18..30], [3, 0, 4, 3, 4, 7, 8, 9, 13, 8, 13, 12]);
        let last = SEGMENTS_PER_CHUNK * CORNERS_PER_SEGMENT - 1;
        assert_eq!(indices.iter().max().map(|&i| usize::from(i)), Some(last));
        assert!(last < usize::from(u16::MAX));
    }

    #[test]
    fn segments_are_split_at_the_chunks() {
        let n = SEGMENTS_PER_CHUNK;
        let split = |range| chunks_of(range).collect::<Vec<_>>();
        assert_eq!(split(0..0), []);
        assert_eq!(split(n..n), []);
        assert_eq!(split(3..7), [(0, 3..7)]);
        // Up to the end of a chunk, and from there on.
        assert_eq!(split(5..n), [(0, 5..n)]);
        assert_eq!(split(n..n + 1), [(1, 0..1)]);
        assert_eq!(
            split(n - 1..2 * n + 4),
            [(0, n - 1..n), (1, 0..n), (2, 0..4)]
        );
    }

    #[test]
    fn vase_loops_climb_round_the_layer() {
        let square = [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]];
        let island = |x: f64| {
            let points = square.iter().map(|p| [p[0] + x, p[1]]).collect();
            path(PathKind::OuterWall, points, true)
        };
        let mut layer = Layer {
            z: 1.0,
            height: 0.2,
            spiral: true,
            paths: vec![island(0.0), island(5.0)],
        };
        let toolpaths = |layer: &Layer| Toolpaths {
            layers: vec![layer.clone()],
            object_settings: Vec::new(),
            range_settings: Vec::new(),
        };
        let centre = |strands: &Strands, segment: usize, end: usize| {
            // The second corner of each end lies on top of the strand.
            strands.positions[segment * 8 + end * 4 + 1][2] - 0.1
        };
        let strands = toolpath_strands(&toolpaths(&layer), 0.4, &[], |_, _, _, _| [0; 3]);
        for island in 0..2 {
            for side in 0..4 {
                let segment = island * 4 + side;
                let (start, end) = (centre(&strands, segment, 0), centre(&strands, segment, 1));
                // From 0.7 (the middle of the layer below) to 0.9.
                let expected = 0.7 + 0.05 * side as f32;
                assert!((start - expected).abs() < 1e-5, "{island} {side} {start}");
                assert!(
                    (end - expected - 0.05).abs() < 1e-5,
                    "{island} {side} {end}"
                );
            }
        }
        // A layer that does not rise stays flat.
        layer.paths[1].closed = false;
        let flat = toolpath_strands(&toolpaths(&layer), 0.4, &[], |_, _, _, _| [0; 3]);
        assert!((centre(&flat, 0, 0) - 0.9).abs() < 1e-5);
    }

    #[test]
    fn sliced_cube_draws_every_layer() {
        let mesh = Mesh::cuboid(10.0, 10.0, 2.0);
        let toolpaths = slicer_fdm::generate(&mesh, &Settings::default()).unwrap();
        let strands =
            toolpath_strands(&toolpaths, 0.45, &[], |path, _, _, _| path_color(path.kind));
        assert_eq!(strands.layer_ends.len(), toolpaths.layers.len());
        assert!(strands.layer_ends.windows(2).all(|w| w[0] < w[1]));
        // The top of the strands is the top of the last layer.
        let top = strands.positions.iter().map(|p| p[2]).fold(0.0, f32::max);
        assert!((top - 2.0).abs() < 1e-4, "{top}");
    }
}

/// What the measuring tool reports for two points in bed coordinates.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Measurement {
    /// The straight distance in millimetres.
    pub distance: f64,
    /// The distance along X, Y and Z, from the first point to the second.
    pub delta: [f64; 3],
}

/// The distance between two points, and along each axis.
pub fn measure(a: [f64; 3], b: [f64; 3]) -> Measurement {
    let delta = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
    Measurement {
        distance: delta.iter().map(|d| d * d).sum::<f64>().sqrt(),
        delta,
    }
}

/// The angle at `vertex` between the rays to `a` and to `b`, in degrees from
/// 0 to 180. `None` if `a` or `b` falls on `vertex`: a point closer than a
/// nanometre leaves no direction.
pub fn angle_between(a: [f64; 3], vertex: [f64; 3], b: [f64; 3]) -> Option<f64> {
    /// The shortest ray that still has a direction, in millimetres.
    const SHORTEST: f64 = 1e-9;

    let ray = |p: [f64; 3]| [p[0] - vertex[0], p[1] - vertex[1], p[2] - vertex[2]];
    let length = |v: [f64; 3]| v.iter().map(|c| c * c).sum::<f64>().sqrt();
    let (to_a, to_b) = (ray(a), ray(b));
    let (la, lb) = (length(to_a), length(to_b));
    if la < SHORTEST || lb < SHORTEST {
        return None;
    }
    let dot: f64 = to_a.iter().zip(&to_b).map(|(x, y)| x * y).sum();
    Some((dot / (la * lb)).clamp(-1.0, 1.0).acos().to_degrees())
}

#[cfg(test)]
mod measure_tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn two_points_give_their_distance_and_offsets() {
        let m = measure([1.0, 2.0, 3.0], [4.0, 6.0, 3.0]);
        assert_eq!(m.delta, [3.0, 4.0, 0.0]);
        assert!((m.distance - 5.0).abs() < 1e-12);
        assert_eq!(measure([5.0; 3], [5.0; 3]).distance, 0.0);
    }

    #[test]
    fn the_angle_at_a_vertex_runs_from_nought_to_half_a_turn() {
        // A right angle.
        let right = angle_between([1.0, 0.0, 0.0], [0.0; 3], [0.0, 1.0, 0.0]).unwrap();
        assert!((right - 90.0).abs() < 1e-9, "{right}");
        // Straight on.
        let straight = angle_between([1.0, 0.0, 0.0], [0.0; 3], [-1.0, 0.0, 0.0]).unwrap();
        assert!((straight - 180.0).abs() < 1e-9, "{straight}");
        // The same direction.
        let same = angle_between([1.0, 0.0, 0.0], [0.0; 3], [2.0, 0.0, 0.0]).unwrap();
        assert!((same - 0.0).abs() < 1e-9, "{same}");
        // The vertex counts from any point, not just the origin.
        let shifted = angle_between([1.0, 2.0, 3.0], [1.0, 1.0, 3.0], [2.0, 1.0, 3.0]).unwrap();
        assert!((shifted - 90.0).abs() < 1e-9, "{shifted}");
        // A point on the vertex leaves no angle.
        assert_eq!(angle_between([0.0; 3], [0.0; 3], [1.0, 0.0, 0.0]), None);
        assert_eq!(angle_between([1.0, 0.0, 0.0], [0.0; 3], [0.0; 3]), None);
        assert_eq!(
            angle_between([1.0, 0.0, 0.0], [0.0; 3], [1e-12, 0.0, 0.0]),
            None
        );
    }

    #[test]
    fn the_ray_of_a_click_lands_on_the_face_of_a_cube() {
        // The tool measures the points the picking ray hits; on a 10 mm cube
        // the top face is at 10 mm whatever the XY of the hit.
        let cube = slicer_core::Mesh::cuboid(10.0, 10.0, 10.0);
        let hit = cube.ray_hit([1.0, 1.0, 50.0], [0.0, 0.0, -1.0]).unwrap();
        assert!((50.0 - hit.1 - 10.0).abs() < 1e-9, "{hit:?}");
    }
}
