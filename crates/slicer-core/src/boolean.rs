//! Boolean operations on closed meshes (union, difference, intersection)
//! and splitting a mesh into its pieces.
//!
//! The surfaces of both meshes are cut along the curves where they cross,
//! the pieces of each surface between those curves are sorted into inside
//! and outside the other mesh by their winding number, and the pieces the
//! operation keeps are joined. Every point where an edge of one mesh
//! passes through a triangle of the other is computed once, so both
//! triangles of the edge and the triangle it passes through share it and
//! the result is closed.
//!
//! Faces of the two meshes in one plane, edges on one line and corners on
//! a face make it ambiguous where they cross. The second mesh is therefore
//! first grown by a tiny amount ([`GROW`] of its size) along the normals of
//! its corners and moved by a far smaller one in a direction along no axis
//! or diagonal: faces flush with each other then overlap, so touching
//! solids join and a cutter flush with a face cuts through it. The slivers
//! this leaves are collapsed at the end. The second mesh keeps that
//! growth, so a volume it bounds comes out larger by its area times
//! [`GROW`] of its size (on a model 80 mm across, 8 nm).
//!
//! Own design from textbook methods: segment–triangle crossing by the signs
//! of orientation determinants (as in Möller–Trumbore and Ericson,
//! *Real-Time Collision Detection*), cutting each triangle along its
//! crossing segments by walking the faces of a plane graph and ear
//! clipping, inside and outside by the generalized winding number
//! (Jacobson et al., "Robust inside-outside segmentation using generalized
//! winding numbers", 2013, after the solid angle formula of Van Oosterom
//! and Strackee, 1983), and resolving degenerate cases by perturbation
//! (Edelsbrunner and Mücke, "Simulation of Simplicity", 1990, here with a
//! small real displacement instead of a symbolic one).
// ponytail: inside and outside is decided once per piece between curves,
// each against every triangle of the other mesh, so many crossing curves
// on large meshes take long; a face of the second mesh whose corners all
// turn away from it (a needle tip) may move inward instead of outward.

use std::collections::{HashMap, HashSet};

use crate::diagnostics::Diagnostic;
use crate::mesh::{Mesh, SeamPaint, cross, dot, sub};

/// How far the second mesh grows along the normals of its corners, as a
/// share of the diagonal of its bounding box.
const GROW: f64 = 1e-7;
/// How far it moves in [`SHIFT_DIRECTION`], as such a share.
const SHIFT: f64 = 1e-10;
/// A direction along no axis, plane of two axes or diagonal.
const SHIFT_DIRECTION: [f64; 3] = [0.5862, 0.4425, 0.6786];
/// Edges shorter than this many times the growth collapse afterwards.
const CLEAN: f64 = 20.0;

/// What a boolean operation keeps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Operation {
    Union,
    Difference,
    Intersection,
}

impl Mesh {
    /// The solid this mesh and `other` fill together. Both must be closed
    /// and must not cut through themselves; touching faces join. Every
    /// triangle keeps the extruder and painting of the triangle it comes
    /// from.
    ///
    /// # Errors
    ///
    /// `mesh.boolean_open` if a mesh is not closed, `mesh.boolean_failed`
    /// if the crossings of the two cannot be resolved.
    pub fn union(&self, other: &Mesh) -> Result<Mesh, Diagnostic> {
        combine(self, other, Operation::Union)
    }

    /// The solid of this mesh without what `other` fills; faces of `other`
    /// flush with faces of this one cut through them. Like
    /// [`Mesh::union`] otherwise; the faces `other` leaves behind keep its
    /// extruder and painting.
    ///
    /// # Errors
    ///
    /// As [`Mesh::union`].
    pub fn difference(&self, other: &Mesh) -> Result<Mesh, Diagnostic> {
        combine(self, other, Operation::Difference)
    }

    /// The solid both this mesh and `other` fill. Like [`Mesh::union`]
    /// otherwise.
    ///
    /// # Errors
    ///
    /// As [`Mesh::union`].
    pub fn intersection(&self, other: &Mesh) -> Result<Mesh, Diagnostic> {
        combine(self, other, Operation::Intersection)
    }

    /// The pieces of the mesh: triangles joined through shared corners,
    /// in the order of their first triangle, each with the extruders and
    /// painting of its triangles. A closed piece turned inward (the inner
    /// wall of a hollow solid) stays with the piece around it.
    pub fn split_connected(&self) -> Vec<Mesh> {
        let piece = self.triangle_pieces();
        let mut numbers: Vec<u32> = Vec::new();
        for &p in &piece {
            if !numbers.contains(&p) {
                numbers.push(p);
            }
        }
        let parts: Vec<Mesh> = (numbers.iter())
            .map(|&p| self.subset(|t| piece[t] == p))
            .collect();
        let volumes: Vec<f64> = parts.iter().map(Mesh::signed_volume).collect();
        // Every piece turned inward goes with the smallest piece around it.
        let mut owner: Vec<usize> = (0..parts.len()).collect();
        for (i, part) in parts.iter().enumerate() {
            if volumes[i] >= 0.0 || part.open_edge_count() > 0 {
                continue;
            }
            let probe = part.vertices[part.triangles[0][0] as usize];
            owner[i] = (0..parts.len())
                .filter(|&j| volumes[j] > -volumes[i] && parts[j].open_edge_count() == 0)
                .filter(|&j| winding(&parts[j].vertices, &parts[j].triangles, probe) > 0.5)
                .min_by(|&x, &y| volumes[x].total_cmp(&volumes[y]))
                .unwrap_or(i);
        }
        let mut joined: Vec<Option<Mesh>> = parts.into_iter().map(Some).collect();
        for i in 0..joined.len() {
            if owner[i] != i
                && let Some(inner) = joined[i].take()
                && let Some(outer) = joined[owner[i]].as_mut()
            {
                outer.merge(&inner);
            }
        }
        joined.into_iter().flatten().collect()
    }

    /// The triangles `keep` picks with their extruders and painting, and
    /// only the corners they use.
    fn subset(&self, keep: impl Fn(usize) -> bool) -> Mesh {
        let mut out = Mesh::default();
        let mut index: HashMap<u32, u32> = HashMap::new();
        for (t, triangle) in self.triangles.iter().enumerate() {
            if !keep(t) {
                continue;
            }
            let corners = triangle.map(|v| {
                *index.entry(v).or_insert_with(|| {
                    out.vertices.push(self.vertices[v as usize]);
                    (out.vertices.len() - 1) as u32
                })
            });
            out.triangles.push(corners);
            let at = out.triangles.len() - 1;
            if !self.extruders.is_empty() {
                out.extruders.push(self.extruder(t));
            }
            if self.seam(t) != SeamPaint::None {
                out.set_seam(at, self.seam(t));
            }
            if self.support(t) != SeamPaint::None {
                out.set_support(at, self.support(t));
            }
        }
        out
    }
}

/// The error for crossings that cannot be resolved.
fn failed() -> Diagnostic {
    Diagnostic::error(
        "mesh.boolean_failed",
        "the surfaces of the two meshes cross in a way that cannot be resolved; repair them or move one slightly",
    )
}

fn combine(a: &Mesh, b: &Mesh, operation: Operation) -> Result<Mesh, Diagnostic> {
    for (mesh, name) in [(a, "first"), (b, "second")] {
        if mesh.open_edge_count() > 0 {
            return Err(Diagnostic::error(
                "mesh.boolean_open",
                format!("the {name} mesh is not closed, so what is inside it is not known"),
            )
            .with("mesh", name));
        }
    }
    let Some((low, high)) = b.bounds().filter(|_| !a.triangles.is_empty()) else {
        return Ok(match operation {
            Operation::Union if a.triangles.is_empty() => b.clone(),
            Operation::Union | Operation::Difference => a.clone(),
            Operation::Intersection => Mesh::default(),
        });
    };
    let size = dot(sub(high, low), sub(high, low)).sqrt();
    let mut cutting = Cutting {
        triangles: [&a.triangles, &b.triangles],
        base: [0, a.vertices.len() as u32],
        pos: a.vertices.clone(),
        points: HashMap::new(),
        edge_of: Vec::new(),
    };
    cutting.pos.extend(grown(b, GROW * size, SHIFT * size));
    let first_point = cutting.pos.len() as u32;

    // The segments along which every triangle is cut.
    let mut segments: [Vec<Vec<(u32, u32)>>; 2] = [
        vec![Vec::new(); a.triangles.len()],
        vec![Vec::new(); b.triangles.len()],
    ];
    let grid = Grid::new(&cutting.pos[a.vertices.len()..], &b.triangles);
    for (ta, triangle) in a.triangles.iter().enumerate() {
        let corners = triangle.map(|v| a.vertices[v as usize]);
        for tb in grid.near(&corners) {
            let mut found: Vec<u32> = Vec::with_capacity(2);
            for k in 0..3 {
                found.extend(cutting.pierce(0, edge(triangle, k), tb));
            }
            for k in 0..3 {
                found.extend(cutting.pierce(1, edge(&b.triangles[tb], k), ta));
            }
            match found[..] {
                [] => {}
                [p, q] => {
                    segments[0][ta].push((p, q));
                    segments[1][tb].push((p, q));
                }
                _ => return Err(failed()),
            }
        }
    }

    // Every triangle cut into pieces along its segments.
    let mut pieces: Vec<Piece> = Vec::new();
    for (side, lists) in segments.iter().enumerate() {
        for (t, list) in lists.iter().enumerate() {
            let corners = cutting.triangles[side][t].map(|v| cutting.base[side] + v);
            if list.is_empty() {
                pieces.push(Piece {
                    corners,
                    side,
                    source: t,
                });
                continue;
            }
            for corners in cutting
                .split(side, t, list, first_point)
                .ok_or_else(failed)?
            {
                pieces.push(Piece {
                    corners,
                    side,
                    source: t,
                });
            }
        }
    }

    // Pieces joined by edges that are not on a crossing curve share their
    // side of the other mesh.
    let curve: HashSet<(u32, u32)> = (segments[0].iter().flatten())
        .map(|&(p, q)| (p.min(q), p.max(q)))
        .collect();
    let mut by_edge: HashMap<(usize, u32, u32), Vec<usize>> = HashMap::new();
    for (i, piece) in pieces.iter().enumerate() {
        for k in 0..3 {
            let (p, q) = (piece.corners[k], piece.corners[(k + 1) % 3]);
            by_edge
                .entry((piece.side, p.min(q), p.max(q)))
                .or_default()
                .push(i);
        }
    }
    let mut inside: Vec<Option<bool>> = vec![None; pieces.len()];
    for start in 0..pieces.len() {
        if inside[start].is_some() {
            continue;
        }
        let side = pieces[start].side;
        let mut patch = vec![start];
        let mut seen: HashSet<usize> = HashSet::from([start]);
        let mut next = 0;
        while let Some(&i) = patch.get(next) {
            next += 1;
            let corners = pieces[i].corners;
            for k in 0..3 {
                let (p, q) = (corners[k], corners[(k + 1) % 3]);
                let key = (p.min(q), p.max(q));
                if curve.contains(&key) {
                    continue;
                }
                for &j in &by_edge[&(side, key.0, key.1)] {
                    if seen.insert(j) {
                        patch.push(j);
                    }
                }
            }
        }
        // The largest piece decides, by its middle.
        let area = |i: &usize| {
            let [p, q, r] = pieces[*i].corners.map(|v| cutting.pos[v as usize]);
            let n = cross(sub(q, p), sub(r, p));
            dot(n, n)
        };
        let Some(largest) = patch.iter().max_by(|x, y| area(x).total_cmp(&area(y))) else {
            continue;
        };
        let [p, q, r] = pieces[*largest].corners.map(|v| cutting.pos[v as usize]);
        let middle = [0, 1, 2].map(|i| (p[i] + q[i] + r[i]) / 3.0);
        let other = 1 - side;
        let start = cutting.base[other] as usize;
        let end = start + [a, b][other].vertices.len();
        let within = winding(&cutting.pos[start..end], cutting.triangles[other], middle);
        for &i in &patch {
            inside[i] = Some(within.abs() > 0.5);
        }
    }

    // The pieces the operation keeps, joined.
    let sources = [a, b];
    let mut out = Mesh::default();
    let mut index: HashMap<u32, u32> = HashMap::new();
    let painted = !a.extruders.is_empty() || !b.extruders.is_empty();
    for (piece, within) in pieces.iter().zip(inside) {
        let within = within.unwrap_or(false);
        let (keep, flip) = match (operation, piece.side) {
            (Operation::Union, _) => (!within, false),
            (Operation::Intersection, _) => (within, false),
            (Operation::Difference, 0) => (!within, false),
            (Operation::Difference, _) => (within, true),
        };
        if !keep {
            continue;
        }
        let mut corners = piece.corners.map(|v| {
            *index.entry(v).or_insert_with(|| {
                out.vertices.push(cutting.pos[v as usize]);
                (out.vertices.len() - 1) as u32
            })
        });
        if flip {
            corners.swap(1, 2);
        }
        out.triangles.push(corners);
        let at = out.triangles.len() - 1;
        let source = sources[piece.side];
        if painted {
            out.extruders.push(source.extruder(piece.source));
        }
        if source.seam(piece.source) != SeamPaint::None {
            out.set_seam(at, source.seam(piece.source));
        }
        if source.support(piece.source) != SeamPaint::None {
            out.set_support(at, source.support(piece.source));
        }
    }
    out.remove_degenerate(CLEAN * GROW * size);
    Ok(out)
}

/// A triangle of the cut surfaces: its corners (see [`Cutting::pos`]), the
/// mesh it comes from (0 the first, 1 the second) and its triangle there.
struct Piece {
    corners: [u32; 3],
    side: usize,
    source: usize,
}

/// Edge `k` of `triangle`, lower corner first.
fn edge(triangle: &[u32; 3], k: usize) -> (u32, u32) {
    let (p, q) = (triangle[k], triangle[(k + 1) % 3]);
    (p.min(q), p.max(q))
}

/// The corners of `mesh` moved `grow` along their normals and `shift` in
/// [`SHIFT_DIRECTION`].
fn grown(mesh: &Mesh, grow: f64, shift: f64) -> Vec<[f64; 3]> {
    let mut normals = vec![[0.0; 3]; mesh.vertices.len()];
    for t in &mesh.triangles {
        let [p, q, r] = t.map(|v| mesh.vertices[v as usize]);
        let n = cross(sub(q, p), sub(r, p));
        let length = dot(n, n).sqrt();
        if length == 0.0 {
            continue;
        }
        for &v in t {
            for i in 0..3 {
                normals[v as usize][i] += n[i] / length;
            }
        }
    }
    (mesh.vertices.iter().zip(normals))
        .map(|(v, n)| {
            let length = dot(n, n).sqrt();
            let scale = if length > 0.0 { grow / length } else { 0.0 };
            [0, 1, 2].map(|i| v[i] + n[i] * scale + SHIFT_DIRECTION[i] * shift)
        })
        .collect()
}

/// The two meshes being cut, with their corners and the points where they
/// cross.
struct Cutting<'a> {
    /// The triangles of the first and the second mesh.
    triangles: [&'a [[u32; 3]]; 2],
    /// Where the corners of each mesh start in [`Cutting::pos`].
    base: [u32; 2],
    /// The corners of the first mesh, those of the moved second mesh, then
    /// the crossing points.
    pos: Vec<[f64; 3]>,
    /// The crossing point of an edge (mesh, lower and higher corner) with
    /// a triangle of the other mesh.
    points: HashMap<(usize, u32, u32, usize), u32>,
    /// The edge every crossing point lies on, from the first one on.
    edge_of: Vec<(usize, u32, u32)>,
}

impl Cutting<'_> {
    fn at(&self, side: usize, v: u32) -> [f64; 3] {
        self.pos[(self.base[side] + v) as usize]
    }

    /// Which side of the plane of triangle `t` of mesh `side` corner `v`
    /// of the other mesh lies on (the length of the normal times the
    /// distance).
    fn plane(&self, side: usize, t: usize, v: u32) -> f64 {
        let [p, q, r] = self.triangles[side][t].map(|c| self.at(side, c));
        dot(cross(sub(q, p), sub(r, p)), sub(self.at(1 - side, v), p))
    }

    /// Whether the edges `a` of the first mesh and `b` of the second, each
    /// lower corner first, turn positively around each other: the sign of
    /// the determinant of the four corners. Every pair is computed in this
    /// one order, so the answer is the same wherever it is asked.
    fn turn(&self, a: (u32, u32), b: (u32, u32)) -> bool {
        let (u, v) = (self.at(0, a.0), self.at(0, a.1));
        let (p, q) = (self.at(1, b.0), self.at(1, b.1));
        dot(cross(sub(v, u), sub(p, u)), sub(q, u)) >= 0.0
    }

    /// The point where edge `(u, v)` (lower corner first) of mesh `side`
    /// passes through triangle `t` of the other mesh, if it does: its ends
    /// lie on opposite sides of the plane of `t`, and the line through it
    /// turns the same way around all three edges of `t`.
    fn pierce(&mut self, side: usize, (u, v): (u32, u32), t: usize) -> Option<u32> {
        let other = 1 - side;
        let (du, dv) = (self.plane(other, t, u), self.plane(other, t, v));
        if (du >= 0.0) == (dv >= 0.0) {
            return None;
        }
        let corners = self.triangles[other][t];
        let mut turns = (0..3).map(|k| {
            let (p, q) = (corners[k], corners[(k + 1) % 3]);
            let around = (p.min(q), p.max(q));
            let positive = match side {
                0 => self.turn((u, v), around),
                _ => self.turn(around, (u, v)),
            };
            positive != (p > q)
        });
        let first = turns.next()?;
        if !turns.all(|turn| turn == first) {
            return None;
        }
        let key = (side, u, v, t);
        if let Some(&id) = self.points.get(&key) {
            return Some(id);
        }
        let (p, q) = (self.at(side, u), self.at(side, v));
        let s = du / (du - dv);
        let id = self.pos.len() as u32;
        self.pos.push([0, 1, 2].map(|i| p[i] + s * (q[i] - p[i])));
        self.edge_of.push((side, u, v));
        self.points.insert(key, id);
        Some(id)
    }

    /// Triangle `t` of mesh `side` cut along `segments` (crossing points
    /// from `first_point` on), as triangles of the same orientation; `None`
    /// if the cut cannot be made.
    fn split(
        &self,
        side: usize,
        t: usize,
        segments: &[(u32, u32)],
        first_point: u32,
    ) -> Option<Vec<[u32; 3]>> {
        let local = self.triangles[side][t];
        let corners = local.map(|v| self.base[side] + v);
        let [p, q, r] = corners.map(|v| self.pos[v as usize]);
        let normal = cross(sub(q, p), sub(r, p));
        // Seen along the largest component of the normal, counter-clockwise.
        let axis = (0..3).max_by(|&i, &j| normal[i].abs().total_cmp(&normal[j].abs()))?;
        let (mut x, mut y) = ((axis + 1) % 3, (axis + 2) % 3);
        if normal[axis] < 0.0 {
            std::mem::swap(&mut x, &mut y);
        }
        let mut ids: Vec<u32> = corners.to_vec();
        for &(a, b) in segments {
            for id in [a, b] {
                if !ids.contains(&id) {
                    ids.push(id);
                }
            }
        }
        let flat: Vec<[f64; 2]> = (ids.iter())
            .map(|&v| {
                let p = self.pos[v as usize];
                [p[x], p[y]]
            })
            .collect();
        let at = |id: u32| ids.iter().position(|&v| v == id);
        let mut edges: Vec<(usize, usize)> = Vec::new();
        let join = |edges: &mut Vec<(usize, usize)>, a: usize, b: usize| {
            if a != b && !edges.contains(&(a.min(b), a.max(b))) {
                edges.push((a.min(b), a.max(b)));
            }
        };
        // The sides of the triangle, through the crossing points on them.
        for k in 0..3 {
            let (s, e) = (local[k], local[(k + 1) % 3]);
            let key = (side, s.min(e), s.max(e));
            let (start, end) = (flat[k], flat[(k + 1) % 3]);
            let along = [end[0] - start[0], end[1] - start[1]];
            let mut on: Vec<(f64, usize)> = (3..ids.len())
                .filter(|&i| {
                    let id = ids[i] - first_point;
                    self.edge_of.get(id as usize) == Some(&key)
                })
                .map(|i| {
                    let d = [flat[i][0] - start[0], flat[i][1] - start[1]];
                    (d[0] * along[0] + d[1] * along[1], i)
                })
                .collect();
            on.sort_by(|a, b| a.0.total_cmp(&b.0));
            let mut last = k;
            for (_, i) in on {
                join(&mut edges, last, i);
                last = i;
            }
            join(&mut edges, last, (k + 1) % 3);
        }
        for &(a, b) in segments {
            join(&mut edges, at(a)?, at(b)?);
        }
        bridge(&flat, &mut edges)?;

        // The faces of the plane graph, each to the left of its edges.
        let mut around: Vec<Vec<usize>> = vec![Vec::new(); flat.len()];
        for &(a, b) in &edges {
            around[a].push(b);
            around[b].push(a);
        }
        for (v, list) in around.iter_mut().enumerate() {
            list.sort_by(|&a, &b| angle_order(flat[v], flat[a], flat[b]));
        }
        let mut walked: HashSet<(usize, usize)> = HashSet::new();
        let mut triangles = Vec::new();
        for v in 0..flat.len() {
            for &w in &around[v] {
                if walked.contains(&(v, w)) {
                    continue;
                }
                let mut face = Vec::new();
                let (mut a, mut b) = (v, w);
                loop {
                    if !walked.insert((a, b)) || face.len() > 2 * edges.len() {
                        return None;
                    }
                    face.push(a);
                    let list = &around[b];
                    let i = list.iter().position(|&n| n == a)?;
                    let c = list[(i + list.len() - 1) % list.len()];
                    (a, b) = (b, c);
                    if (a, b) == (v, w) {
                        break;
                    }
                }
                if area(&flat, &face) > 0.0 {
                    let ears = ear_clip(&flat, &face);
                    triangles.extend(ears.into_iter().map(|e| e.map(|i| ids[i])));
                }
            }
        }
        Some(triangles)
    }
}

/// Joins every part of the plane graph `edges` over the points `flat`
/// that does not reach the corners of the triangle (points 0 to 2), a
/// closed curve inside it, to the rest by an edge crossing no other.
fn bridge(flat: &[[f64; 2]], edges: &mut Vec<(usize, usize)>) -> Option<()> {
    let mut root: Vec<usize> = (0..flat.len()).collect();
    fn find(root: &mut [usize], mut i: usize) -> usize {
        while root[i] != i {
            root[i] = root[root[i]];
            i = root[i];
        }
        i
    }
    for &(a, b) in edges.iter() {
        let (ra, rb) = (find(&mut root, a), find(&mut root, b));
        root[ra.max(rb)] = ra.min(rb);
    }
    for start in 3..flat.len() {
        if find(&mut root, start) != start {
            continue;
        }
        // The leftmost point of this part, joined to the nearest point
        // already reaching the corners that it sees.
        let part: Vec<usize> = (0..flat.len())
            .filter(|&i| find(&mut root, i) == start)
            .collect();
        let v = *part.iter().min_by(|&&i, &&j| {
            flat[i][0]
                .total_cmp(&flat[j][0])
                .then(flat[i][1].total_cmp(&flat[j][1]))
        })?;
        let mut reached: Vec<usize> = (0..flat.len())
            .filter(|&i| find(&mut root, i) == 0)
            .collect();
        let distance = |i: usize| {
            let d = [flat[i][0] - flat[v][0], flat[i][1] - flat[v][1]];
            d[0] * d[0] + d[1] * d[1]
        };
        reached.sort_by(|&i, &j| distance(i).total_cmp(&distance(j)));
        let w = reached.into_iter().find(|&w| {
            edges.iter().all(|&(a, b)| {
                [a, b].iter().any(|&e| e == v || e == w)
                    || !crosses(flat[v], flat[w], flat[a], flat[b])
            })
        })?;
        edges.push((v.min(w), v.max(w)));
        root[start] = 0;
    }
    Some(())
}

/// How far `c` lies to the left of the line from `a` to `b`.
fn turn(a: [f64; 2], b: [f64; 2], c: [f64; 2]) -> f64 {
    (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0])
}

/// Whether the segments `a`–`b` and `c`–`d` meet.
pub(crate) fn crosses(a: [f64; 2], b: [f64; 2], c: [f64; 2], d: [f64; 2]) -> bool {
    let (t1, t2) = (turn(a, b, c), turn(a, b, d));
    let (t3, t4) = (turn(c, d, a), turn(c, d, b));
    t1 * t2 <= 0.0 && t3 * t4 <= 0.0
}

/// Orders the directions from `centre` to `a` and to `b`
/// counter-clockwise, starting along the positive x axis.
fn angle_order(centre: [f64; 2], a: [f64; 2], b: [f64; 2]) -> std::cmp::Ordering {
    let d = |p: [f64; 2]| [p[0] - centre[0], p[1] - centre[1]];
    let half = |d: [f64; 2]| d[1] < 0.0 || (d[1] == 0.0 && d[0] < 0.0);
    let (da, db) = (d(a), d(b));
    half(da)
        .cmp(&half(db))
        .then_with(|| 0.0_f64.total_cmp(&(da[0] * db[1] - da[1] * db[0])))
}

/// Twice the signed area of the polygon `face` over `flat`.
fn area(flat: &[[f64; 2]], face: &[usize]) -> f64 {
    (0..face.len())
        .map(|i| {
            let (p, q) = (flat[face[i]], flat[face[(i + 1) % face.len()]]);
            p[0] * q[1] - p[1] * q[0]
        })
        .sum()
}

/// Triangulates the counter-clockwise polygon `face` over `flat` (a
/// point may come twice, where a bridge leads in and out) by ear
/// clipping. Where rounding has left the polygon slightly crossing itself
/// (a curve running nearly along a side) and no ear is free of other
/// points, the corner that turns left the most is cut off anyway: the
/// triangles still cover every side of the polygon once, so the surface
/// stays closed.
pub(crate) fn ear_clip(flat: &[[f64; 2]], face: &[usize]) -> Vec<[usize; 3]> {
    let mut ring: Vec<usize> = face.to_vec();
    let mut out = Vec::with_capacity(ring.len().saturating_sub(2));
    let corner = |ring: &[usize], i: usize| {
        let n = ring.len();
        (ring[(i + n - 1) % n], ring[i], ring[(i + 1) % n])
    };
    let is_ear = |ring: &[usize], i: usize| {
        let (a, b, c) = corner(ring, i);
        let (pa, pb, pc) = (flat[a], flat[b], flat[c]);
        turn(pa, pb, pc) > 0.0
            && ring.iter().all(|&p| {
                p == a
                    || p == b
                    || p == c
                    || turn(pa, pb, flat[p]) < 0.0
                    || turn(pb, pc, flat[p]) < 0.0
                    || turn(pc, pa, flat[p]) < 0.0
            })
    };
    let mut i = 0;
    let mut misses = 0;
    while ring.len() > 3 {
        let ear = if misses >= ring.len() {
            (0..ring.len()).max_by(|&x, &y| {
                let (a, b, c) = corner(&ring, x);
                let (d, e, f) = corner(&ring, y);
                turn(flat[a], flat[b], flat[c]).total_cmp(&turn(flat[d], flat[e], flat[f]))
            })
        } else {
            is_ear(&ring, i).then_some(i)
        };
        match ear {
            Some(e) => {
                let (a, b, c) = corner(&ring, e);
                out.push([a, b, c]);
                ring.remove(e);
                misses = 0;
                i = e % ring.len();
            }
            None => {
                misses += 1;
                i = (i + 1) % ring.len();
            }
        }
    }
    if let [a, b, c] = ring[..] {
        out.push([a, b, c]);
    }
    out
}

/// The generalized winding number of the surface `triangles` over
/// `vertices` around `x`: 1 inside a closed surface turned outward, 0
/// outside.
fn winding(vertices: &[[f64; 3]], triangles: &[[u32; 3]], x: [f64; 3]) -> f64 {
    let sum: f64 = (triangles.iter())
        .map(|t| {
            let [a, b, c] = t.map(|v| sub(vertices[v as usize], x));
            let length = |p: [f64; 3]| dot(p, p).sqrt();
            let (la, lb, lc) = (length(a), length(b), length(c));
            let above = dot(a, cross(b, c));
            let below = la * lb * lc + dot(a, b) * lc + dot(b, c) * la + dot(c, a) * lb;
            above.atan2(below)
        })
        .sum();
    sum / std::f64::consts::TAU
}

/// The triangles of a mesh sorted into the cells of a box around them.
struct Grid {
    low: [f64; 3],
    cell: [f64; 3],
    cells: usize,
    lists: Vec<Vec<usize>>,
    boxes: Vec<([f64; 3], [f64; 3])>,
}

impl Grid {
    fn new(vertices: &[[f64; 3]], triangles: &[[u32; 3]]) -> Self {
        let boxes: Vec<([f64; 3], [f64; 3])> = (triangles.iter())
            .map(|t| bounds(&t.map(|v| vertices[v as usize])))
            .collect();
        let low = [0, 1, 2].map(|i| boxes.iter().map(|b| b.0[i]).fold(f64::INFINITY, f64::min));
        let high = [0, 1, 2].map(|i| {
            boxes
                .iter()
                .map(|b| b.1[i])
                .fold(f64::NEG_INFINITY, f64::max)
        });
        let cells = ((triangles.len() as f64).cbrt().ceil() as usize).clamp(1, 64);
        let cell = [0, 1, 2].map(|i| ((high[i] - low[i]) / cells as f64).max(f64::MIN_POSITIVE));
        let mut grid = Grid {
            low,
            cell,
            cells,
            lists: vec![Vec::new(); cells * cells * cells],
            boxes,
        };
        for t in 0..triangles.len() {
            let (from, to) = grid.range(grid.boxes[t]);
            for i in from[0]..=to[0] {
                for j in from[1]..=to[1] {
                    for k in from[2]..=to[2] {
                        grid.lists[(i * cells + j) * cells + k].push(t);
                    }
                }
            }
        }
        grid
    }

    /// The cells a box reaches, first and last on each axis.
    fn range(&self, (low, high): ([f64; 3], [f64; 3])) -> ([usize; 3], [usize; 3]) {
        let at = |v: f64, i: usize| {
            let c = ((v - self.low[i]) / self.cell[i]).floor();
            c.clamp(0.0, (self.cells - 1) as f64) as usize
        };
        (
            [0, 1, 2].map(|i| at(low[i], i)),
            [0, 1, 2].map(|i| at(high[i], i)),
        )
    }

    /// The triangles whose boxes meet the box of `corners`, in order.
    fn near(&self, corners: &[[f64; 3]; 3]) -> Vec<usize> {
        let (low, high) = bounds(corners);
        let (from, to) = self.range((low, high));
        let mut found = Vec::new();
        for i in from[0]..=to[0] {
            for j in from[1]..=to[1] {
                for k in from[2]..=to[2] {
                    found.extend(&self.lists[(i * self.cells + j) * self.cells + k]);
                }
            }
        }
        found.sort_unstable();
        found.dedup();
        found.retain(|&t| {
            let (l, h): ([f64; 3], [f64; 3]) = self.boxes[t];
            (0..3).all(|i| l[i] <= high[i] && h[i] >= low[i])
        });
        found
    }
}

fn bounds(corners: &[[f64; 3]; 3]) -> ([f64; 3], [f64; 3]) {
    let [a, b, c] = *corners;
    (
        [0, 1, 2].map(|k| a[k].min(b[k]).min(c[k])),
        [0, 1, 2].map(|k| a[k].max(b[k]).max(c[k])),
    )
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use crate::primitives;

    fn closed(mesh: &Mesh) -> bool {
        mesh.edge_defects() == (0, 0)
    }

    fn cube_at(x: f64, y: f64, z: f64) -> Mesh {
        let mut cube = Mesh::cuboid(10.0, 10.0, 10.0);
        cube.translate([x, y, z]);
        cube
    }

    #[test]
    fn overlapping_cubes() {
        let (a, b) = (cube_at(0.0, 0.0, 0.0), cube_at(5.0, 5.0, 5.0));
        for (result, volume) in [
            (a.union(&b), 1875.0),
            (a.intersection(&b), 125.0),
            (a.difference(&b), 875.0),
            (b.difference(&a), 875.0),
        ] {
            let mesh = result.unwrap();
            assert!(closed(&mesh), "{volume}");
            assert!(
                (mesh.volume() - volume).abs() < 1e-3,
                "{} {volume}",
                mesh.volume()
            );
            assert_eq!(mesh.split_connected().len(), 1);
        }
    }

    #[test]
    fn touching_and_flush_faces() {
        // A cube on top of another joins it.
        let (a, top) = (cube_at(0.0, 0.0, 0.0), cube_at(0.0, 0.0, 10.0));
        let joined = a.union(&top).unwrap();
        assert!(closed(&joined));
        assert!((joined.volume() - 2000.0).abs() < 1e-3);
        assert_eq!(joined.split_connected().len(), 1);
        // So does one beside it, shifted half along and up.
        let side = a.union(&cube_at(10.0, 5.0, 3.0)).unwrap();
        assert!(closed(&side));
        assert!((side.volume() - 2000.0).abs() < 1e-3);
        assert_eq!(side.split_connected().len(), 1);
        // A cylinder through the cube, flush with top and bottom, makes a
        // hole through it.
        let mut rod = primitives::cylinder(2.0, 10.0, 48);
        rod.translate([5.0, 5.0, 0.0]);
        let holed = a.difference(&rod).unwrap();
        assert!(closed(&holed));
        let disc = 0.5 * 48.0 * 4.0 * (std::f64::consts::TAU / 48.0).sin();
        assert!(
            (holed.volume() - (1000.0 - 10.0 * disc)).abs() < 1e-3,
            "{}",
            holed.volume()
        );
        // The same cube twice: the union is the cube, the difference empty.
        let same = a.union(&a).unwrap();
        assert!(closed(&same) && (same.volume() - 1000.0).abs() < 1e-3);
        let none = a.difference(&a).unwrap();
        assert!(closed(&none) && none.volume().abs() < 1e-3);
    }

    #[test]
    fn paint_and_extruders_carry_over() {
        let mut a = cube_at(0.0, 0.0, 0.0);
        a.set_extruder(0, 1);
        a.set_seam(0, SeamPaint::Enforce);
        let mut b = cube_at(5.0, 5.0, 5.0);
        b.set_extruder(0, 2);
        b.set_support(4, SeamPaint::Block);
        let both = a.union(&b).unwrap();
        assert!(both.extruders.contains(&1) && both.extruders.contains(&2));
        assert!((0..both.triangles.len()).any(|t| both.seam(t) == SeamPaint::Enforce));
        let cut = a.difference(&b).unwrap();
        assert!(
            cut.extruders.contains(&2),
            "the faces of the cutter keep its extruder"
        );
        for part in both.split_connected() {
            assert_eq!(part.extruders.len(), part.triangles.len());
        }
    }

    #[test]
    fn spheres_and_errors() {
        let a = primitives::sphere(10.0, 32);
        let mut b = primitives::sphere(10.0, 32);
        b.translate([7.0, 3.0, 2.0]);
        let (va, vb) = (a.volume(), b.volume());
        let union = a.union(&b).unwrap();
        let common = a.intersection(&b).unwrap();
        let rest = a.difference(&b).unwrap();
        for mesh in [&union, &common, &rest] {
            assert!(closed(mesh));
        }
        assert!((union.volume() + common.volume() - va - vb).abs() < 1e-2);
        assert!((rest.volume() + common.volume() - va).abs() < 1e-2);
        // Deterministic.
        assert_eq!(a.union(&b).unwrap(), union);
        // An open mesh has no inside.
        let mut open = cube_at(0.0, 0.0, 0.0);
        open.triangles.pop();
        assert_eq!(a.union(&open).unwrap_err().code, "mesh.boolean_open");
    }

    #[test]
    fn turned_and_curved_shapes() {
        // A cube turned on the spot: top and bottom faces in the same
        // planes, the sides crossing.
        let a = cube_at(-5.0, -5.0, 0.0);
        let mut b = a.clone();
        b.rotate_z(0.3);
        let common = a.intersection(&b).unwrap();
        let union = a.union(&b).unwrap();
        assert!(closed(&common) && closed(&union));
        assert!((union.volume() + common.volume() - 2000.0).abs() < 1e-3);
        // A ring around a rod, and the rod taken out of a plate.
        let mut ring = primitives::torus(6.0, 2.0, 24, 12);
        ring.translate([0.0, 0.0, 5.0]);
        let mut rod = primitives::cylinder(6.5, 10.0, 30);
        rod.rotate_x(0.2);
        let (vr, vd) = (ring.volume(), rod.volume());
        let both = ring.union(&rod).unwrap();
        let common = ring.intersection(&rod).unwrap();
        assert!(closed(&both) && closed(&common));
        assert!((both.volume() + common.volume() - vr - vd).abs() < 1e-2);
        let mut plate = Mesh::cuboid(30.0, 30.0, 2.0);
        plate.translate([-15.0, -15.0, 4.0]);
        let holed = plate.difference(&rod).unwrap();
        assert!(closed(&holed));
        assert_eq!(holed.split_connected().len(), 1);
    }

    #[test]
    fn ear_clipping_finishes_a_polygon_crossing_itself_by_rounding() {
        // A long side whose middle point lies a hair outside, so that no
        // corner is a clean ear at the end.
        let flat = [
            [0.0, 0.0],
            [10.0, 0.0],
            [5.0, 1e-13],
            [5.0, -1e-13],
            [0.0, 1.0],
        ];
        let face = [0, 1, 2, 3, 4];
        let ears = ear_clip(&flat, &face);
        assert_eq!(ears.len(), face.len() - 2);
        // Every side of the polygon is a side of exactly one triangle.
        for k in 0..face.len() {
            let (a, b) = (face[k], face[(k + 1) % face.len()]);
            let uses = (ears.iter())
                .filter(|t| (0..3).any(|i| t[i] == a && t[(i + 1) % 3] == b))
                .count();
            assert_eq!(uses, 1, "{a} {b}");
        }
    }

    #[test]
    fn split_keeps_hollows_with_their_solid() {
        let mut two = cube_at(0.0, 0.0, 0.0);
        two.merge(&cube_at(20.0, 0.0, 0.0));
        let parts = two.split_connected();
        assert_eq!(parts.len(), 2);
        assert!(
            parts
                .iter()
                .all(|p| closed(p) && (p.volume() - 1000.0).abs() < 1e-9)
        );
        let mut hollow = cube_at(0.0, 0.0, 0.0);
        let mut inner = Mesh::cuboid(4.0, 4.0, 4.0);
        inner.translate([3.0, 3.0, 3.0]);
        inner.flip();
        hollow.merge(&inner);
        let parts = hollow.split_connected();
        assert_eq!(parts.len(), 1);
        assert!((parts[0].signed_volume() - 936.0).abs() < 1e-9);
    }
}
