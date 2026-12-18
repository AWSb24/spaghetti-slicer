//! Local mesh refinement for brush strokes.
//!
//! Before a brush colours triangles, the triangles at the rim of the brush are
//! split so that a stroke can be finer than the original triangles. Splitting is
//! done by longest-edge bisection (Rivara): every pass marks a set of edges,
//! closes that set so that no triangle is left with a hanging node, and then
//! splits all marked edges at once.

use std::collections::{HashMap, HashSet};

use slicer_core::{Mesh, SeamPaint};

use crate::paint::{cross, distance_to_triangle, dot, sub};

/// Maximum number of refinement passes.
const MAX_PASSES: usize = 32;
/// Hard limit on the triangle count; refinement stops above this.
const MAX_TRIANGLES: usize = 1_000_000;

fn dist(a: [f64; 3], b: [f64; 3]) -> f64 {
    let d = sub(a, b);
    dot(d, d).sqrt()
}

/// The index of the vertex in the middle of the edge from `a` to `b`,
/// added to `vertices` if it is new.
fn midpoint(
    a: u32,
    b: u32,
    vertices: &mut Vec<[f64; 3]>,
    midpoints: &mut HashMap<(u32, u32), u32>,
) -> u32 {
    *midpoints.entry(edge_key(a, b)).or_insert_with(|| {
        let (p, q) = (vertices[a as usize], vertices[b as usize]);
        vertices.push([0, 1, 2].map(|i| (p[i] + q[i]) / 2.0));
        (vertices.len() - 1) as u32
    })
}

/// Face normal of a triangle (not normalised).
fn face_normal(mesh: &Mesh, tri: [u32; 3]) -> [f64; 3] {
    let a = mesh.vertices[tri[0] as usize];
    let b = mesh.vertices[tri[1] as usize];
    let c = mesh.vertices[tri[2] as usize];
    cross(sub(b, a), sub(c, a))
}

/// Canonical edge key: smaller vertex index first.
#[inline]
fn edge_key(u: u32, v: u32) -> (u32, u32) {
    if u <= v { (u, v) } else { (v, u) }
}

/// Longest edge of triangle `i` as a canonical vertex pair.
/// On a tie the edge with the smallest `(min, max)` pair wins, so that both
/// neighbours of an edge agree on which edge is the longest.
fn longest_edge(mesh: &Mesh, i: usize) -> (u32, u32) {
    let tri = mesh.triangles[i];
    let mut best: Option<((u32, u32), f64)> = None;
    for k in 0..3 {
        let u = tri[k];
        let v = tri[(k + 1) % 3];
        let key = edge_key(u, v);
        let len = dist(mesh.vertices[u as usize], mesh.vertices[v as usize]);
        best = match best {
            None => Some((key, len)),
            Some((bk, bl)) => {
                if len > bl || (len == bl && key < bk) {
                    Some((key, len))
                } else {
                    Some((bk, bl))
                }
            }
        };
    }
    match best {
        Some((k, _)) => k,
        None => edge_key(tri[0], tri[1]),
    }
}

/// One pass of splitting. Bit k (0..3) of `masks[i]` puts a vertex in the
/// middle of the edge from corner k to corner `(k+1)%3` of triangle `i`;
/// `masks` has one entry per triangle. The children stand in the triangle
/// list where the parent stood and get its extruder, seam and support. The
/// masks alone decide the result, so the same masks split a copy of the same
/// triangles the same way.
pub(crate) fn split_edges(mesh: &mut Mesh, masks: &[u8]) {
    let count = mesh.triangles.len();
    let mut triangles: Vec<[u32; 3]> = Vec::with_capacity(count + count / 4);
    // For every new triangle the old one it is part of.
    let mut parents: Vec<usize> = Vec::with_capacity(count + count / 4);
    let mut midpoints = HashMap::new();
    for (i, &[a, b, c]) in mesh.triangles.iter().enumerate() {
        let mask = masks.get(i).copied().unwrap_or(0) & 7;
        let mut middle = |bit: u8, p: u32, q: u32| {
            if mask & bit == 0 {
                p
            } else {
                midpoint(p, q, &mut mesh.vertices, &mut midpoints)
            }
        };
        let (x, y, z) = (middle(1, a, b), middle(2, b, c), middle(4, c, a));
        let children: &[[u32; 3]] = match mask {
            0 => &[[a, b, c]],
            1 => &[[a, x, c], [x, b, c]],
            2 => &[[a, b, y], [a, y, c]],
            3 => &[[a, x, c], [x, y, c], [x, b, y]],
            4 => &[[a, b, z], [z, b, c]],
            5 => &[[a, x, z], [x, b, z], [z, b, c]],
            6 => &[[a, b, y], [a, y, z], [z, y, c]],
            _ => &[[a, x, z], [x, b, y], [z, y, c], [x, y, z]],
        };
        triangles.extend_from_slice(children);
        parents.resize(triangles.len(), i);
    }
    mesh.triangles = triangles;
    if !mesh.extruders.is_empty() {
        let old = std::mem::take(&mut mesh.extruders);
        mesh.extruders = (parents.iter())
            .map(|&i| old.get(i).copied().unwrap_or(0))
            .collect();
    }
    for paint in [&mut mesh.seams, &mut mesh.supports] {
        if !paint.is_empty() {
            let old = std::mem::take(paint);
            *paint = (parents.iter())
                .map(|&i| old.get(i).copied().unwrap_or(SeamPaint::None))
                .collect();
        }
    }
}

/// Splits until the rim of the brush is fine enough, by longest-edge bisection
/// (Rivara). `normal` is the face normal of the triangle the brush touches,
/// `point` the touched point, `radius` the brush radius, `resolution` the
/// longest edge that is no longer split. `needs(mesh, i)` says whether the brush
/// would change triangle `i`. Returns the masks of every pass in order, so that
/// the caller can repeat the splits on a copy of part of the mesh.
pub(crate) fn refine(
    mesh: &mut Mesh,
    normal: [f64; 3],
    point: [f64; 3],
    radius: f64,
    resolution: f64,
    needs: &dyn Fn(&Mesh, usize) -> bool,
) -> Vec<Vec<u8>> {
    if radius <= 0.0 {
        return Vec::new();
    }
    refine_where(mesh, resolution, &|mesh, i| {
        if !needs(mesh, i) {
            return false;
        }
        let tri = mesh.triangles[i];
        if dot(face_normal(mesh, tri), normal) <= 0.0 {
            return false;
        }
        let p = tri.map(|v| mesh.vertices[v as usize]);
        // The rim runs through the triangle: it reaches into the brush and
        // some corner lies outside of it.
        distance_to_triangle(point, p) <= radius && p.iter().any(|&c| dist(point, c) > radius)
    })
}

/// Splits the triangles for which `rim(mesh, i)` holds until their longest edge
/// is at most `resolution`; see [`refine`] for the result.
pub(crate) fn refine_where(
    mesh: &mut Mesh,
    resolution: f64,
    rim: &dyn Fn(&Mesh, usize) -> bool,
) -> Vec<Vec<u8>> {
    let mut passes: Vec<Vec<u8>> = Vec::new();

    if resolution <= 0.0 {
        return passes;
    }

    for _ in 0..MAX_PASSES {
        if mesh.triangles.len() > MAX_TRIANGLES {
            break;
        }

        // 1. Seed: mark the longest edge of every triangle on the rim
        //    that is still too coarse.
        let mut marked: HashSet<(u32, u32)> = HashSet::new();

        for i in 0..mesh.triangles.len() {
            if !rim(mesh, i) {
                continue;
            }
            let le = longest_edge(mesh, i);
            let le_len = dist(mesh.vertices[le.0 as usize], mesh.vertices[le.1 as usize]);
            if le_len <= resolution {
                continue;
            }
            marked.insert(le);
        }

        if marked.is_empty() {
            break;
        }

        // 2. Closure: every triangle that has a marked edge also gets its
        //    longest edge marked, until nothing is added.
        let mut touched = vec![false; mesh.vertices.len()];
        for &(a, b) in &marked {
            touched[a as usize] = true;
            touched[b as usize] = true;
        }
        let mask_of = |tri: [u32; 3], marked: &HashSet<(u32, u32)>, touched: &[bool]| {
            (0..3).fold(0u8, |mask, k| {
                let (a, b) = (tri[k], tri[(k + 1) % 3]);
                let cut =
                    touched[a as usize] && touched[b as usize] && marked.contains(&edge_key(a, b));
                mask | (u8::from(cut) << k)
            })
        };
        loop {
            let mut grew = false;
            for i in 0..mesh.triangles.len() {
                if mask_of(mesh.triangles[i], &marked, &touched) != 0 {
                    let (a, b) = longest_edge(mesh, i);
                    if marked.insert((a, b)) {
                        touched[a as usize] = true;
                        touched[b as usize] = true;
                        grew = true;
                    }
                }
            }
            if !grew {
                break;
            }
        }

        // 3. Build the masks and split.
        let masks: Vec<u8> = (mesh.triangles.iter())
            .map(|&tri| mask_of(tri, &marked, &touched))
            .collect();

        split_edges(mesh, &masks);
        passes.push(masks);
    }

    passes
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    fn area(mesh: &Mesh) -> f64 {
        let mut total = 0.0;
        for tri in &mesh.triangles {
            let a = mesh.vertices[tri[0] as usize];
            let b = mesh.vertices[tri[1] as usize];
            let c = mesh.vertices[tri[2] as usize];
            let n = cross(sub(b, a), sub(c, a));
            total += 0.5 * dot(n, n).sqrt();
        }
        total
    }

    #[test]
    fn split_edges_mask7_gives_four_children() {
        let mut mesh = Mesh::cuboid(1.0, 1.0, 1.0);
        // Keep only one triangle, with an extruder.
        let tri = mesh.triangles[0];
        mesh.triangles = vec![tri];
        mesh.extruders = vec![7];
        mesh.seams = vec![SeamPaint::Enforce];
        mesh.supports = vec![SeamPaint::Block];

        let parent = face_normal(&mesh, tri);
        let masks = vec![7u8];
        split_edges(&mut mesh, &masks);

        assert_eq!(mesh.triangles.len(), 4);
        assert_eq!(mesh.extruders, vec![7, 7, 7, 7]);
        assert_eq!(mesh.seams, vec![SeamPaint::Enforce; 4]);
        assert_eq!(mesh.supports, vec![SeamPaint::Block; 4]);

        for i in 0..mesh.triangles.len() {
            let n = face_normal(&mesh, mesh.triangles[i]);
            assert!(dot(n, parent) > 0.0, "child {i} faces {n:?}");
        }
    }

    #[test]
    fn refine_cube_is_watertight_and_area_preserving() {
        let mut mesh = Mesh::cuboid(20.0, 20.0, 20.0);
        let original = mesh.clone();

        let passes = refine(
            &mut mesh,
            [0.0, 0.0, 1.0],
            [10.0, 10.0, 20.0],
            3.0,
            0.75,
            &|_m, _i| true,
        );

        assert!(mesh.triangles.len() > 12, "no refinement happened");
        assert!(!passes.is_empty());

        // Watertight: every edge shared by exactly two triangles.
        let mut edge_count: HashMap<(u32, u32), usize> = HashMap::new();
        for tri in &mesh.triangles {
            for k in 0..3 {
                let key = edge_key(tri[k], tri[(k + 1) % 3]);
                *edge_count.entry(key).or_insert(0) += 1;
            }
        }
        for (edge, count) in &edge_count {
            assert_eq!(*count, 2, "edge {edge:?} shared by {count} triangles");
        }

        // Total area preserved.
        let a = area(&mesh);
        assert!((a - 2400.0).abs() < 1e-6, "area = {a}");

        // Replay the masks on a clone of the original cube.
        let mut replay = original;
        for masks in &passes {
            split_edges(&mut replay, masks);
        }
        assert_eq!(replay.triangles, mesh.triangles);
        assert_eq!(replay.vertices, mesh.vertices);
    }
}
