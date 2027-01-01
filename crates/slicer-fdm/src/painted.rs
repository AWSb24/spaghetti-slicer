//! Regions of the extruders on pieces of the model whose triangles ask for
//! several extruders: one body with 3MF materials or colours per triangle.
//!
//! The triangles of one extruder do not enclose anything there, so they
//! cannot be sliced on their own. Instead such a piece is sliced whole and
//! goes to the extruder that most of its surface asks for; every other
//! extruder takes the part of the piece that lies under its own triangles,
//! down to a depth: the walls sideways, the top and bottom shells below
//! upward and above downward facing triangles.
//!
//! How deep the walls go on each layer ([`Depths::interlocking`] on every
//! other one) follows `cut_segmented_layers` of Orca Slicer (AGPL-3.0),
//! `src/libslic3r/MultiMaterialSegmentation.cpp`, commit
//! `73b509bae6e2c43388be1c17ec69117b35bbc3fa`; the rest is our own design.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use slicer_core::polygon::{self, Contour, Point};
use slicer_core::slice::{slice_mesh, slice_segments};
use slicer_core::{Mesh, Shapes, parallel_map};

/// How deep the triangles of an extruder take the piece under them, in mm.
pub(crate) struct Depths {
    /// Sideways, from the cut of a triangle on a layer.
    pub(crate) side: f64,
    /// Sideways on every other layer, starting with the first, instead of
    /// `side`; 0 for `side` on all of them.
    pub(crate) interlocking: f64,
    /// Down from a triangle that faces up.
    pub(crate) top: f64,
    /// Up from a triangle that faces down.
    pub(crate) bottom: f64,
}

/// The regions of the extruders where pieces have several of them.
pub(crate) struct Regions {
    /// For every extruder of `used`, what it prints on every layer.
    pub(crate) own: Vec<Vec<Shapes>>,
    /// On every layer, what painted or coloured triangles take away from
    /// the extruder of most of their piece.
    pub(crate) painted: Vec<Shapes>,
}

/// What every extruder of `used` prints on every layer: the slices of the
/// pieces whose triangles all ask for it, and its part of the pieces with
/// several extruders. `None` when no piece has several extruders; then the
/// region of an extruder is simply the slices of its triangles.
pub(crate) fn regions(
    mesh: &Mesh,
    used: &[u32],
    cut_heights: &[f64],
    depths: &Depths,
) -> Option<Regions> {
    let pieces = mesh.triangle_pieces();
    // The surface every piece gives to every extruder.
    let mut surface: BTreeMap<(u32, u32), f64> = BTreeMap::new();
    for (i, &piece) in pieces.iter().enumerate() {
        *surface.entry((piece, mesh.extruder(i))).or_default() += triangle_area(mesh, i);
    }
    // For every piece the extruder with the most surface (the lower one on
    // a tie) and how many extruders it has.
    let mut most: BTreeMap<u32, (u32, f64, usize)> = BTreeMap::new();
    for (&(piece, e), &area) in &surface {
        let entry = most.entry(piece).or_insert((e, area, 0));
        if area > entry.1 {
            (entry.0, entry.1) = (e, area);
        }
        entry.2 += 1;
    }
    let base: BTreeMap<u32, u32> = most
        .into_iter()
        .filter(|(_, (_, _, count))| *count > 1)
        .map(|(piece, (e, _, _))| (piece, e))
        .collect();
    if base.is_empty() {
        return None;
    }
    let base_of = |i: usize| base.get(&pieces[i]).copied();
    let part = |keep: &dyn Fn(usize) -> bool| Mesh {
        vertices: mesh.vertices.clone(),
        triangles: (0..mesh.triangles.len())
            .filter(|&i| keep(i))
            .map(|i| mesh.triangles[i])
            .collect(),
        extruders: Vec::new(),
        seams: Vec::new(),
        supports: Vec::new(),
    };
    let mut own: Vec<Vec<Shapes>> = used
        .iter()
        .map(|&e| {
            let alone = part(&|i| base_of(i).is_none() && mesh.extruder(i) == e);
            slice_mesh(&alone, cut_heights)
        })
        .collect();
    let mut painted_over: Vec<Shapes> = vec![Shapes::new(); cut_heights.len()];
    let bases: BTreeSet<u32> = base.values().copied().collect();
    for b in bases {
        let whole = slice_mesh(&part(&|i| base_of(i) == Some(b)), cut_heights);
        let mut rest = whole.clone();
        for (k, &e) in used.iter().enumerate() {
            let painted = part(&|i| base_of(i) == Some(b) && mesh.extruder(i) == e);
            if e == b || painted.triangles.is_empty() {
                continue;
            }
            let taken = under(&painted, &whole, cut_heights, depths);
            rest = parallel_map(rest.len(), |index| {
                polygon::difference(&rest[index], &taken[index])
            });
            own[k] = parallel_map(rest.len(), |index| {
                polygon::union(&own[k][index], &taken[index])
            });
            painted_over = parallel_map(rest.len(), |index| {
                polygon::union(&painted_over[index], &taken[index])
            });
        }
        if let Some(k) = used.iter().position(|&e| e == b) {
            own[k] = parallel_map(rest.len(), |index| {
                polygon::union(&own[k][index], &rest[index])
            });
        }
    }
    Some(Regions {
        own,
        painted: painted_over,
    })
}

/// Area of triangle `i` of `mesh`.
fn triangle_area(mesh: &Mesh, i: usize) -> f64 {
    let [a, b, c] = mesh.triangles[i].map(|v| mesh.vertices[v as usize]);
    let (u, v) = (
        [b[0] - a[0], b[1] - a[1], b[2] - a[2]],
        [c[0] - a[0], c[1] - a[1], c[2] - a[2]],
    );
    let n = [
        u[1] * v[2] - u[2] * v[1],
        u[2] * v[0] - u[0] * v[2],
        u[0] * v[1] - u[1] * v[0],
    ];
    0.5 * (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt()
}

/// The part of `whole` under the triangles of `painted` on every layer.
fn under(painted: &Mesh, whole: &[Shapes], cut_heights: &[f64], depths: &Depths) -> Vec<Shapes> {
    // A triangle facing up takes what lies at most `top` below it, one
    // facing down what lies at most `bottom` above it: on the layer cut
    // at z the part of the triangle between z and z + top (or z - bottom
    // and z), seen from above.
    let mut caps: Vec<Vec<Contour>> = vec![Vec::new(); cut_heights.len()];
    for t in &painted.triangles {
        let v = t.map(|i| painted.vertices[i as usize]);
        let up =
            (v[1][0] - v[0][0]) * (v[2][1] - v[0][1]) - (v[1][1] - v[0][1]) * (v[2][0] - v[0][0]);
        if up == 0.0 {
            continue;
        }
        let (low, high) = if up > 0.0 {
            (0.0, depths.top)
        } else {
            (-depths.bottom, 0.0)
        };
        let z_min = v[0][2].min(v[1][2]).min(v[2][2]);
        let z_max = v[0][2].max(v[1][2]).max(v[2][2]);
        let first = cut_heights.partition_point(|&z| z + high < z_min);
        for (index, &z) in cut_heights.iter().enumerate().skip(first) {
            if z + low > z_max {
                break;
            }
            let clipped = clip_z(&clip_z(&v, z + low, true), z + high, false);
            let mut contour: Contour = clipped.iter().map(|p| [p[0], p[1]]).collect();
            let area = polygon::signed_area(&contour);
            if contour.len() < 3 || area.abs() < 1e-9 {
                continue;
            }
            if area < 0.0 {
                contour.reverse();
            }
            caps[index].push(contour);
        }
    }
    let segments = slice_segments(painted, cut_heights);
    parallel_map(cut_heights.len(), |index| {
        let mut loops = caps[index].clone();
        let side = if index.is_multiple_of(2) && depths.interlocking > 0.0 {
            depths.interlocking
        } else {
            depths.side
        };
        strips(&segments[index], side, &mut loops);
        if loops.is_empty() {
            return Shapes::new();
        }
        polygon::intersection(&polygon::from_oriented_loops(&loops), &whole[index])
    })
}

/// The part of a flat polygon above (`above`) or below `level`.
fn clip_z(points: &[[f64; 3]], level: f64, above: bool) -> Vec<[f64; 3]> {
    let inside = |p: [f64; 3]| if above { p[2] >= level } else { p[2] <= level };
    let mut kept = Vec::with_capacity(points.len() + 2);
    for (k, &p) in points.iter().enumerate() {
        let q = points[(k + 1) % points.len()];
        if inside(p) {
            kept.push(p);
        }
        // One end inside and one outside: they lie at different heights.
        if inside(p) != inside(q) {
            let t = (level - p[2]) / (q[2] - p[2]);
            kept.push([p[0] + t * (q[0] - p[0]), p[1] + t * (q[1] - p[1]), level]);
        }
    }
    kept
}

/// Adds to `loops` a band `depth` wide on the solid side (the left) of
/// every segment, and where one segment ends and the next starts, the
/// wedge between their bands, which is open where the outline turns away
/// from the solid.
// ponytail: the wedge is a triangle, not the rounded corner of an offset;
// at a sharp inside corner the band is up to 30 % thinner there.
fn strips(segments: &[[Point; 2]], depth: f64, loops: &mut Vec<Contour>) {
    let inward = |[a, b]: &[Point; 2]| -> Option<Point> {
        let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
        let length = (dx * dx + dy * dy).sqrt();
        (length > 0.0).then(|| [-dy / length * depth, dx / length * depth])
    };
    let key = |p: Point| (p[0].to_bits(), p[1].to_bits());
    let moved = |p: Point, n: Point| [p[0] + n[0], p[1] + n[1]];
    let mut starting: HashMap<(u64, u64), Point> = HashMap::new();
    for segment in segments {
        let Some(n) = inward(segment) else { continue };
        let [a, b] = *segment;
        starting.insert(key(a), n);
        loops.push(vec![a, b, moved(b, n), moved(a, n)]);
    }
    for segment in segments {
        let (Some(n), Some(&m)) = (inward(segment), starting.get(&key(segment[1]))) else {
            continue;
        };
        let b = segment[1];
        let mut wedge = vec![b, moved(b, n), moved(b, m)];
        let area = polygon::signed_area(&wedge);
        if area.abs() < 1e-12 {
            continue;
        }
        if area < 0.0 {
            wedge.reverse();
        }
        loops.push(wedge);
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    const DEPTHS: Depths = Depths {
        side: 1.0,
        interlocking: 0.0,
        top: 1.0,
        bottom: 0.5,
    };

    /// A cube of `size` mm with the triangles whose corners all pass
    /// `painted` on extruder 1.
    fn painted_cube(size: f64, painted: impl Fn([f64; 3]) -> bool) -> Mesh {
        let mut cube = Mesh::cuboid(size, size, size);
        cube.extruders = (cube.triangles.iter())
            .map(|t| u32::from(t.iter().all(|&v| painted(cube.vertices[v as usize]))))
            .collect();
        cube
    }

    #[test]
    fn pieces_with_one_extruder_each_are_left_alone() {
        let mut mesh = Mesh::cuboid(10.0, 10.0, 10.0);
        let mut other = Mesh::cuboid(10.0, 10.0, 10.0);
        other.translate([20.0, 0.0, 0.0]);
        other.set_extruder(0, 1);
        mesh.merge(&other);
        assert!(regions(&mesh, &[0, 1], &[5.0], &DEPTHS).is_none());
    }

    #[test]
    fn a_painted_side_takes_a_band_of_the_piece() {
        // The side at X = 10 on extruder 1: a band 1 mm deep goes to it,
        // the rest to extruder 0, which has more of the surface.
        let cube = painted_cube(10.0, |v| v[0] == 10.0);
        let own = regions(&cube, &[0, 1], &[5.0], &DEPTHS).unwrap().own;
        let area = |shapes: &Shapes| polygon::area(shapes);
        assert!((area(&own[1][0]) - 10.0).abs() < 1e-6, "{own:?}");
        assert!((area(&own[0][0]) - 90.0).abs() < 1e-6, "{own:?}");
        assert!(
            own[1][0]
                .iter()
                .flatten()
                .flatten()
                .all(|p| p[0] >= 9.0 - 1e-9)
        );
    }

    #[test]
    fn interlocking_takes_turns_layer_by_layer() {
        let cube = painted_cube(10.0, |v| v[0] == 10.0);
        let depths = Depths {
            interlocking: 2.0,
            ..DEPTHS
        };
        let heights = [0.5, 1.5, 2.5, 3.5];
        let own = regions(&cube, &[0, 1], &heights, &depths).unwrap().own;
        let areas: Vec<f64> = own[1].iter().map(|l| polygon::area(l).round()).collect();
        assert_eq!(areas, [20.0, 10.0, 20.0, 10.0]);
    }

    #[test]
    fn painted_tops_and_bottoms_take_their_shells() {
        // Top and bottom on extruder 1: the layers within 1 mm under the
        // top and 0.5 mm over the bottom go to it whole.
        let top = painted_cube(10.0, |v| v[2] == 10.0);
        let mut cube = painted_cube(10.0, |v| v[2] == 0.0);
        cube.extruders = (0..top.triangles.len())
            .map(|i| top.extruder(i).max(cube.extruder(i)))
            .collect();
        let heights = [0.1, 0.3, 0.7, 5.0, 8.9, 9.1, 9.9];
        let own = regions(&cube, &[0, 1], &heights, &DEPTHS).unwrap().own;
        let on_one: Vec<bool> = own[1].iter().map(|l| polygon::area(l) > 99.9).collect();
        assert_eq!(on_one, [true, true, false, false, false, true, true]);
        for (index, (first, second)) in own[0].iter().zip(&own[1]).enumerate() {
            let total = polygon::area(first) + polygon::area(second);
            assert!((total - 100.0).abs() < 1e-6, "layer {index}: {total}");
        }
    }

    #[test]
    fn inside_corners_are_filled() {
        // An L-shaped slab 1 mm thick with its sides on extruder 1; its
        // top and bottom have more surface and keep it on extruder 0.
        let outline = [
            [0.0, 0.0],
            [10.0, 0.0],
            [10.0, 4.0],
            [4.0, 4.0],
            [4.0, 10.0],
            [0.0, 10.0],
        ];
        let mut l = slicer_core::primitives::extrude(&outline, [2.0, 2.0], 1.0, 1, 0.0);
        l.extruders = (l.triangles.iter())
            .map(|t| {
                let z = t.map(|v| l.vertices[v as usize][2]);
                u32::from(z[0] != z[1] || z[1] != z[2])
            })
            .collect();
        let own = regions(&l, &[0, 1], &[0.5], &DEPTHS).unwrap().own;
        let slice = polygon::union(&own[0][0], &own[1][0]);
        assert!((polygon::area(&slice) - 64.0).abs() < 1e-6);
        // The band is 1 mm wide: what is left is the slice shrunk by 1 mm,
        // whose inside corner is round where the band's is cut straight.
        let core = polygon::area(&polygon::offset(&slice, -1.0));
        let base = polygon::area(&own[0][0]);
        let corner = std::f64::consts::FRAC_PI_4 - 0.5;
        assert!((base - core - corner).abs() < 0.01, "{base} {core}");
    }
}
