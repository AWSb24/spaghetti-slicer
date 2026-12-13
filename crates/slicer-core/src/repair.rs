//! Repair of broken meshes before slicing, and the report of what was done
//! and what could not be fixed.
//!
//! [`Mesh::repair`] runs these steps in order:
//!
//! 1. Triangles that face the other way than their neighbours are turned
//!    ([`Mesh::orient`]).
//! 2. Triangles without area are removed ([`Mesh::remove_degenerate`]).
//! 3. Repeated triangles are removed ([`Mesh::remove_duplicates`]); a pair
//!    facing opposite ways goes completely, so two solids that touch along a
//!    face become one. Step 1 runs again if any went.
//! 4. Holes are closed ([`Mesh::close_holes`]).
//! 5. Closed shells that face inward are turned outward
//!    ([`Mesh::orient_outward`]); cavities stay cavities.
//!
//! Every step works on sorted lists or index arrays, never on the iteration
//! order of a hash map, so the result is the same on every platform. The
//! work is bounded: each step is O(n log n) in the number of triangles,
//! except where a budget caps it (filling long rims, finding nested shells).

use crate::diagnostics::{Diagnostic, Diagnostics};
use crate::mesh::{Mesh, cross, dot, sub};

/// Longest rim (in edges) of a hole that [`Mesh::repair`] closes.
pub const MAX_HOLE_EDGES: usize = 100_000;

/// Rims up to this many edges that can be filled neither by ear clipping
/// nor by a fan around their centre still get a fan from their first
/// corner, which may fold over but closes the surface. Longer ones stay
/// open.
const SMALL_HOLE_EDGES: usize = 64;

/// Point tests ear clipping and the check that a rim does not cross itself
/// may spend on one rim, and in one call of [`Mesh::close_holes`] in all.
const RIM_BUDGET: usize = 20_000_000;
const HOLES_BUDGET: usize = 100_000_000;

/// Triangle tests [`Mesh::orient_outward`] may spend on finding out which
/// closed shells lie inside which. Beyond it no shell is turned.
const NESTING_BUDGET: usize = 50_000_000;

/// Triangle pair tests (and grid cells visited) that checking patches
/// against the rest of the surface may spend in one call of
/// [`Mesh::close_holes`]. Beyond it patches are used unchecked, as before
/// the check existed.
const CROSSING_BUDGET: usize = 50_000_000;

/// How far (mm) both ends of an edge must lie off the plane of a triangle,
/// on opposite sides, and how far inside the triangle it must pass, for
/// the edge to count as passing through it. Far below a line width, and
/// far above the gaps between corners that a broken mesh failed to join,
/// so that patches that only touch their neighbours, or lie in their
/// plane, pass.
const CROSSING_TOLERANCE: f64 = 0.01;

/// A triangle spanning more grid cells than this is not put into cells but
/// checked against every patch triangle whose box it overlaps.
const MAX_CELLS_PER_TRIANGLE: usize = 512;

/// What [`Mesh::repair`] changed, and the defects that are left.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MeshRepair {
    /// Triangles turned to face the same way as their neighbours.
    pub turned: usize,
    /// Triangles without area removed.
    pub degenerate: usize,
    /// Repeated triangles removed.
    pub duplicates: usize,
    /// Holes closed.
    pub holes: usize,
    /// Closed shells that faced inward and were turned outward.
    pub shells: usize,
    /// Patches not used because they would have cut through other
    /// triangles of their piece of the mesh (the hole was then closed
    /// another way or left open).
    pub crossing_patches: usize,
    /// Holes left open because every patch tried for them would have cut
    /// through other triangles of their piece of the mesh.
    pub crossing_holes: usize,
    /// Edges left without a matching neighbour (open or inconsistently
    /// oriented).
    pub open_edges: usize,
    /// Edges left that more than two triangles share.
    pub non_manifold_edges: usize,
}

impl MeshRepair {
    /// Whether the repair changed the mesh.
    pub fn changed(&self) -> bool {
        self.turned + self.degenerate + self.duplicates + self.holes + self.shells > 0
    }

    /// Whether the mesh is closed and manifold after the repair.
    pub fn is_clean(&self) -> bool {
        self.open_edges == 0 && self.non_manifold_edges == 0
    }

    /// What was done, for people, such as "2 holes closed"; empty when
    /// nothing was.
    fn done(&self) -> Vec<String> {
        [
            (self.holes, "hole(s) closed"),
            (self.turned, "triangle(s) turned to match their neighbours"),
            (self.shells, "inside-out shell(s) turned outward"),
            (self.degenerate, "triangle(s) without area removed"),
            (self.duplicates, "repeated triangle(s) removed"),
        ]
        .iter()
        .filter(|(count, _)| *count > 0)
        .map(|(count, what)| format!("{count} {what}"))
        .collect()
    }

    /// Reports the repair: nothing for a mesh that needed none,
    /// `mesh.repaired` with the counts of what was done for one that is
    /// clean now, and `mesh.not_repairable` with the defects that are left
    /// and the counts of what was done for one that is not. When patches
    /// over holes were not used because they would have cut through the
    /// mesh, `mesh.patch_crosses_mesh` follows with how many, and how many
    /// holes stayed open for that reason.
    pub fn report(&self, diagnostics: &mut Diagnostics) {
        self.report_repair(diagnostics);
        if self.crossing_patches > 0 {
            diagnostics.push(
                Diagnostic::warning(
                    "mesh.patch_crosses_mesh",
                    format!(
                        "{} patch(es) over holes would have cut through other parts of the mesh and were not used; {} hole(s) stayed open for that reason, the others were closed another way",
                        self.crossing_patches, self.crossing_holes
                    ),
                )
                .with("patches", self.crossing_patches)
                .with("holes", self.crossing_holes),
            );
        }
    }

    fn report_repair(&self, diagnostics: &mut Diagnostics) {
        let with_counts = |diagnostic: Diagnostic| {
            diagnostic
                .with("holes", self.holes)
                .with("triangles", self.turned)
                .with("shells", self.shells)
                .with("degenerate", self.degenerate)
                .with("duplicates", self.duplicates)
        };
        let done = self.done().join(", ");
        if !self.is_clean() {
            let done = if done.is_empty() {
                String::new()
            } else {
                format!(" ({done})")
            };
            diagnostics.push(
                with_counts(Diagnostic::warning(
                    "mesh.not_repairable",
                    format!(
                        "the mesh could not be repaired{done}: {} open edge(s) and {} edge(s) shared by more than two triangles are left, so affected layers may be wrong or incomplete; close the remaining holes and separate touching or overlapping parts in a mesh editor",
                        self.open_edges, self.non_manifold_edges
                    ),
                ))
                .with("open_edges", self.open_edges)
                .with("non_manifold_edges", self.non_manifold_edges),
            );
        } else if self.changed() {
            diagnostics.push(with_counts(Diagnostic::warning(
                "mesh.repaired",
                format!("the mesh was repaired before slicing: {done}"),
            )));
        }
    }
}

impl Mesh {
    /// Repairs what can be repaired (see the [module](self) for the steps)
    /// and says what was done and what is left. `tolerance` (mm) is that of
    /// [`Mesh::remove_degenerate`].
    pub fn repair(&mut self, tolerance: f64) -> MeshRepair {
        let mut repair = MeshRepair {
            turned: self.orient(),
            degenerate: self.remove_degenerate(tolerance),
            duplicates: self.remove_duplicates(),
            ..MeshRepair::default()
        };
        if repair.duplicates > 0 {
            repair.turned += self.orient();
        }
        let holes = self.close_holes_counting(MAX_HOLE_EDGES);
        repair.holes = holes.closed;
        repair.crossing_patches = holes.crossing_patches;
        repair.crossing_holes = holes.crossing_holes;
        repair.shells = self.orient_outward();
        (repair.open_edges, repair.non_manifold_edges) = self.edge_defects();
        repair
    }

    /// Removes repeated triangles (the same three corners) and returns how
    /// many were removed. Of copies facing the same way one stays. Copies
    /// facing opposite ways cancel out: as many as face one way go with as
    /// many facing the other, and of the surplus one stays.
    pub fn remove_duplicates(&mut self) -> usize {
        // The corners in ascending order, and whether the triangle runs
        // through them in that order (up to rotation).
        let key = |t: [u32; 3]| {
            let r = if t[0] <= t[1] && t[0] <= t[2] {
                t
            } else if t[1] <= t[2] {
                [t[1], t[2], t[0]]
            } else {
                [t[2], t[0], t[1]]
            };
            if r[1] <= r[2] {
                (r, true)
            } else {
                ([r[0], r[2], r[1]], false)
            }
        };
        let keys: Vec<([u32; 3], bool)> = self.triangles.iter().map(|&t| key(t)).collect();
        let mut order: Vec<usize> = (0..keys.len()).collect();
        order.sort_unstable_by_key(|&i| (keys[i].0, i));
        let mut keep = vec![true; keys.len()];
        let mut removed = 0;
        for group in order.chunk_by(|&a, &b| keys[a].0 == keys[b].0) {
            if group.len() < 2 {
                continue;
            }
            let forward = group.iter().filter(|&&i| keys[i].1).count();
            let backward = group.len() - forward;
            let survivor = (forward != backward)
                .then(|| {
                    group
                        .iter()
                        .copied()
                        .find(|&i| keys[i].1 == (forward > backward))
                })
                .flatten();
            for &i in group {
                if Some(i) != survivor {
                    keep[i] = false;
                    removed += 1;
                }
            }
        }
        if removed > 0 {
            self.retain_triangles(&keep);
        }
        removed
    }

    /// Keeps the triangles whose entry in `keep` is true, with their
    /// extruders.
    fn retain_triangles(&mut self, keep: &[bool]) {
        self.retain_seams(|i| keep[i]);
        let mut index = 0;
        self.triangles.retain(|_| {
            index += 1;
            keep[index - 1]
        });
        if !self.extruders.is_empty() {
            self.extruders.resize(keep.len(), 0);
            let mut index = 0;
            self.extruders.retain(|_| {
                index += 1;
                keep[index - 1]
            });
        }
    }

    /// Turns closed shells that face inward so that they face outward, and
    /// returns how many were turned. Call it after [`Mesh::orient`].
    ///
    /// A shell is a piece of the surface whose triangles are joined by
    /// edges with exactly two triangles; it is closed when each of its
    /// edges is used once in each direction. A closed shell inside another
    /// one (all of three sample points, and its bounding box) is that
    /// shell's cavity or an embedded part: it keeps its way relative to the
    /// shell around it and is turned exactly when that one is. Any other
    /// closed shell is turned when its volume is negative. Open shells are
    /// left alone, as are all shells when finding out which lie inside
    /// which would take too long.
    pub fn orient_outward(&mut self) -> usize {
        let n = self.triangles.len();
        // Triangles joined by edges with exactly two users.
        let mut edges: Vec<(u32, u32, usize)> = Vec::with_capacity(3 * n);
        for (i, t) in self.triangles.iter().enumerate() {
            for k in 0..3 {
                let (a, b) = (t[k], t[(k + 1) % 3]);
                edges.push((a.min(b), a.max(b), i));
            }
        }
        edges.sort_unstable();
        let mut root: Vec<usize> = (0..n).collect();
        let find = |root: &mut Vec<usize>, mut i: usize| {
            while root[i] != i {
                root[i] = root[root[i]];
                i = root[i];
            }
            i
        };
        for pair in edges.chunk_by(|x, y| (x.0, x.1) == (y.0, y.1)) {
            if let [x, y] = pair {
                let (a, b) = (find(&mut root, x.2), find(&mut root, y.2));
                root[a.max(b)] = a.min(b);
            }
        }
        // Shells numbered in the order of their first triangle.
        let mut shell_of = vec![usize::MAX; n];
        let mut members: Vec<Vec<usize>> = Vec::new();
        for i in 0..n {
            let r = find(&mut root, i);
            if shell_of[r] == usize::MAX {
                shell_of[r] = members.len();
                members.push(Vec::new());
            }
            shell_of[i] = shell_of[r];
            members[shell_of[i]].push(i);
        }
        // A shell is closed when every edge of it is used as often in one
        // direction as in the other.
        let mut directed: Vec<(usize, u32, u32, i32)> = Vec::with_capacity(3 * n);
        for (i, t) in self.triangles.iter().enumerate() {
            for k in 0..3 {
                let (a, b) = (t[k], t[(k + 1) % 3]);
                directed.push((shell_of[i], a.min(b), a.max(b), if a < b { 1 } else { -1 }));
            }
        }
        directed.sort_unstable();
        let mut closed = vec![true; members.len()];
        for edge in directed.chunk_by(|x, y| (x.0, x.1, x.2) == (y.0, y.1, y.2)) {
            if edge.iter().map(|e| e.3).sum::<i32>() != 0 {
                closed[edge[0].0] = false;
            }
        }

        struct Shell {
            index: usize,
            volume: f64,
            lo: [f64; 3],
            hi: [f64; 3],
        }
        let mut shells: Vec<Shell> = Vec::new();
        for (index, list) in members.iter().enumerate() {
            if !closed[index] {
                continue;
            }
            let origin = self.vertices[self.triangles[list[0]][0] as usize];
            let (mut lo, mut hi) = (origin, origin);
            let mut six_v = 0.0;
            for &i in list {
                let [a, b, c] = self.triangles[i].map(|v| self.vertices[v as usize]);
                for p in [a, b, c] {
                    for axis in 0..3 {
                        lo[axis] = lo[axis].min(p[axis]);
                        hi[axis] = hi[axis].max(p[axis]);
                    }
                }
                six_v += dot(sub(a, origin), cross(sub(b, origin), sub(c, origin)));
            }
            if six_v != 0.0 {
                shells.push(Shell {
                    index,
                    volume: six_v,
                    lo,
                    hi,
                });
            }
        }
        // Largest first, so that a shell's surroundings are decided before
        // the shell itself.
        shells.sort_by(|a, b| {
            b.volume
                .abs()
                .total_cmp(&a.volume.abs())
                .then(a.index.cmp(&b.index))
        });
        let mut budget = NESTING_BUDGET;
        let mut turn = vec![false; shells.len()];
        for s in 0..shells.len() {
            let shell = &shells[s];
            let list = &members[shell.index];
            let samples: Vec<[f64; 3]> = [list[0], list[list.len() / 2], list[list.len() - 1]]
                .iter()
                .map(|&i| {
                    let [a, b, c] = self.triangles[i].map(|v| self.vertices[v as usize]);
                    [0, 1, 2].map(|axis| (a[axis] + b[axis] + c[axis]) / 3.0)
                })
                .collect();
            // The smallest larger shell that holds it.
            let mut parent = None;
            for o in (0..s).rev() {
                let outer = &shells[o];
                let within = (0..3).all(|axis| {
                    outer.lo[axis] <= shell.lo[axis] && shell.hi[axis] <= outer.hi[axis]
                });
                if !within {
                    continue;
                }
                let around = &members[outer.index];
                let cost = around.len() * samples.len();
                if cost > budget {
                    return 0;
                }
                budget -= cost;
                if samples.iter().all(|&p| self.encloses(around, p)) {
                    parent = Some(o);
                    break;
                }
            }
            turn[s] = match parent {
                Some(o) => turn[o],
                None => shell.volume < 0.0,
            };
        }
        let mut turned = 0;
        for (shell, _) in shells.iter().zip(&turn).filter(|(_, turn)| **turn) {
            for &i in &members[shell.index] {
                self.triangles[i].swap(1, 2);
            }
            turned += 1;
        }
        turned
    }

    /// Whether the point `p` lies inside the closed surface made of
    /// `triangles`: whether a ray from it straight up crosses the surface an
    /// odd number of times. A ray through an edge or corner counts for
    /// exactly one of the triangles there (a fixed rule for which side an
    /// edge belongs to, as rasterizers use).
    fn encloses(&self, triangles: &[usize], p: [f64; 3]) -> bool {
        let mut inside = false;
        for &i in triangles {
            let [a, mut b, mut c] = self.triangles[i].map(|v| self.vertices[v as usize]);
            let edge = |u: [f64; 3], v: [f64; 3]| {
                (v[0] - u[0]) * (p[1] - u[1]) - (v[1] - u[1]) * (p[0] - u[0])
            };
            let area = (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0]);
            if area == 0.0 {
                continue;
            }
            if area < 0.0 {
                (b, c) = (c, b);
            }
            // Counter-clockwise now; a point on an edge belongs to it when
            // the edge runs up, or exactly left.
            let owns = |u: [f64; 3], v: [f64; 3], e: f64| {
                let (dx, dy) = (v[0] - u[0], v[1] - u[1]);
                e > 0.0 || (e == 0.0 && (dy > 0.0 || (dy == 0.0 && dx < 0.0)))
            };
            let (wa, wb, wc) = (edge(b, c), edge(c, a), edge(a, b));
            if !(owns(b, c, wa) && owns(c, a, wb) && owns(a, b, wc)) {
                continue;
            }
            let area = area.abs();
            let z = (wa * a[2] + wb * b[2] + wc * c[2]) / area;
            if z > p[2] {
                inside = !inside;
            }
        }
        inside
    }

    /// Closes holes in the surface whose rim has at most `max_edges` edges
    /// and returns how many were closed.
    ///
    /// A hole is a closed chain of edges that belong to one triangle only,
    /// running against the direction of those triangles. Where several
    /// holes meet in one corner, the chains are split there into simple
    /// loops. Each loop is projected onto the plane that fits it best
    /// (normal after Newell) and filled:
    ///
    /// 1. by ear clipping (Meisters' two-ears theorem) when the projected
    ///    loop does not cross itself, which covers concave and moderately
    ///    curved rims without folds;
    /// 2. otherwise by a fan around a new corner at the mean of the loop,
    ///    when every triangle of that fan faces the same way in the plane
    ///    and the loop goes around the mean once (a star-shaped rim);
    /// 3. otherwise, for loops of up to 64 edges, by a fan from the first
    ///    corner, which may fold over but closes the surface.
    ///
    /// Longer loops that fit none of these stay open. A patch that would
    /// cut through another triangle of the same piece of the mesh (the
    /// triangles joined to its rim through shared corners, including
    /// patches of holes closed before) is not used; the next way in the
    /// list is tried, and the hole stays open when none is left. Each patch
    /// takes the extruder of a triangle at its rim.
    // ponytail: rims are split at shared corners in the order of their
    // vertex indices, not by the angle between the edges there. A patch
    // that lies in the plane of a triangle it overlaps, or touches one only
    // at an edge or corner, does not count as cutting it, and a patch is
    // not checked against itself (only the last fan may fold over).
    pub fn close_holes(&mut self, max_edges: usize) -> usize {
        self.close_holes_counting(max_edges).closed
    }

    /// [`Mesh::close_holes`], also counting the patches not used because
    /// they would cut through the mesh.
    fn close_holes_counting(&mut self, max_edges: usize) -> Holes {
        let mut edges: Vec<(u32, u32, u32, u32, usize)> =
            Vec::with_capacity(3 * self.triangles.len());
        for (i, t) in self.triangles.iter().enumerate() {
            for k in 0..3 {
                let (a, b) = (t[k], t[(k + 1) % 3]);
                edges.push((a.min(b), a.max(b), a, b, i));
            }
        }
        edges.sort_unstable();
        // Edges of the rims, each from b to a of its triangle's a → b,
        // sorted by where they start.
        let mut rim_edges: Vec<(u32, u32, usize)> = edges
            .chunk_by(|x, y| (x.0, x.1) == (y.0, y.1))
            .filter_map(|users| match users {
                [(_, _, a, b, i)] => Some((*b, *a, *i)),
                _ => None,
            })
            .collect();
        drop(edges);
        let mut holes = Holes::default();
        if rim_edges.is_empty() {
            return holes;
        }
        rim_edges.sort_unstable();
        let vertices = self.vertices.len();
        let mut first = vec![0usize; vertices + 1];
        for &(from, ..) in &rim_edges {
            first[from as usize + 1] += 1;
        }
        for v in 0..vertices {
            first[v + 1] += first[v];
        }
        // The next edge out of each corner not yet walked.
        let mut cursor: Vec<usize> = first[..vertices].to_vec();
        let mut used = vec![false; rim_edges.len()];
        let mut next_edge = |v: u32, used: &mut Vec<bool>| {
            let v = v as usize;
            while cursor[v] < first[v + 1] && used[cursor[v]] {
                cursor[v] += 1;
            }
            (cursor[v] < first[v + 1]).then(|| {
                used[cursor[v]] = true;
                cursor[v]
            })
        };

        // Walk the rims; whenever the walk comes back to a corner it has
        // passed, the part since then is a loop.
        let mut loops: Vec<(Vec<u32>, usize)> = Vec::new();
        let mut slot = vec![u32::MAX; vertices];
        for start in 0..rim_edges.len() {
            if used[start] {
                continue;
            }
            used[start] = true;
            let (from, to, triangle) = rim_edges[start];
            let mut path = vec![from];
            let mut by = vec![triangle];
            slot[from as usize] = 0;
            let mut current = to;
            loop {
                let at = slot[current as usize];
                if at == u32::MAX {
                    slot[current as usize] = path.len() as u32;
                    path.push(current);
                } else {
                    let at = at as usize;
                    for &v in &path[at + 1..] {
                        slot[v as usize] = u32::MAX;
                    }
                    loops.push((path[at..].to_vec(), by[at]));
                    path.truncate(at + 1);
                    by.truncate(at);
                }
                let Some(e) = next_edge(current, &mut used) else {
                    for &v in &path {
                        slot[v as usize] = u32::MAX;
                    }
                    break;
                };
                by.push(rim_edges[e].2);
                current = rim_edges[e].1;
            }
        }

        let mut budget = HOLES_BUDGET;
        // Built when the first patch is checked, so that meshes without
        // holes to fill pay nothing.
        let mut grid: Option<Grid> = None;
        let mut crossing_budget = CROSSING_BUDGET;
        for (rim, neighbour) in loops {
            if rim.len() < 3 || rim.len() > max_edges {
                continue;
            }
            let first = self.triangles.len();
            let mut rejected = 0;
            let mut clear = |mesh: &Mesh, patch: &[[u32; 3]]| {
                let grid = grid.get_or_insert_with(|| Grid::new(mesh));
                let clear = !grid.crossed(mesh, patch, &mut crossing_budget);
                rejected += usize::from(!clear);
                clear
            };
            let fill = self.fill(&rim, &mut budget, &mut clear);
            holes.crossing_patches += rejected;
            let Some(fill) = fill else {
                holes.crossing_holes += usize::from(rejected > 0);
                continue;
            };
            self.triangles.extend(fill);
            if let Some(grid) = &mut grid {
                for i in first..self.triangles.len() {
                    grid.insert(self, i);
                }
            }
            let extruder = self.extruder(neighbour);
            self.set_extruder(first, extruder);
            holes.closed += 1;
        }
        holes
    }

    /// Triangles that fill the closed loop `rim` and keep its direction,
    /// or `None` if it cannot be filled well (see [`Mesh::close_holes`]).
    /// Each candidate patch is offered to `clear` in turn, which says
    /// whether it may be used; the first it accepts is returned. May add a
    /// corner at the mean of the loop.
    fn fill(
        &mut self,
        rim: &[u32],
        budget: &mut usize,
        clear: &mut dyn FnMut(&Mesh, &[[u32; 3]]) -> bool,
    ) -> Option<Vec<[u32; 3]>> {
        let n = rim.len();
        let fan =
            || -> Vec<[u32; 3]> { rim[1..].windows(2).map(|w| [rim[0], w[0], w[1]]).collect() };
        // The last resort, for short rims.
        let small = |mesh: &Mesh, clear: &mut dyn FnMut(&Mesh, &[[u32; 3]]) -> bool| {
            (n <= SMALL_HOLE_EDGES)
                .then(fan)
                .filter(|patch| clear(mesh, patch))
        };
        let origin = self.vertices[rim[0] as usize];
        let at: Vec<[f64; 3]> = rim
            .iter()
            .map(|&i| sub(self.vertices[i as usize], origin))
            .collect();
        let mut normal = [0.0; 3];
        for (k, a) in at.iter().enumerate() {
            let b = at[(k + 1) % n];
            normal[0] += (a[1] - b[1]) * (a[2] + b[2]);
            normal[1] += (a[2] - b[2]) * (a[0] + b[0]);
            normal[2] += (a[0] - b[0]) * (a[1] + b[1]);
        }
        if dot(normal, normal) == 0.0 {
            return small(self, clear);
        }
        // Two axes in the plane with u × v pointing along the normal, so a
        // rim that runs around the normal counter-clockwise does so in 2D.
        let mut axis = [0.0; 3];
        let smallest = (0..3).fold(0, |m, a| {
            if normal[a].abs() < normal[m].abs() {
                a
            } else {
                m
            }
        });
        axis[smallest] = 1.0;
        let u = cross(normal, axis);
        let v = cross(normal, u);
        let flat: Vec<[f64; 2]> = at.iter().map(|&p| [dot(p, u), dot(p, v)]).collect();

        let mut allowance = (*budget).min(RIM_BUDGET);
        let before = allowance;
        let ears = if simple(&flat, &mut allowance) {
            ear_clip(&flat, &mut allowance)
        } else {
            None
        };
        *budget -= before - allowance;
        if let Some(ears) = ears {
            let patch: Vec<[u32; 3]> = ears.iter().map(|t| t.map(|k| rim[k])).collect();
            if clear(self, &patch) {
                return Some(patch);
            }
        }

        // A fan around the mean of the rim.
        let mut sum = [0.0; 3];
        for p in &at {
            for axis in 0..3 {
                sum[axis] += p[axis];
            }
        }
        let centre = sum.map(|c| c / n as f64);
        let c = [dot(centre, u), dot(centre, v)];
        let turns = (0..n).all(|k| turn(c, flat[k], flat[(k + 1) % n]) > 0.0);
        // Going around the centre once: a ray from it to the right is
        // crossed exactly once (every step turns the same way, so every
        // crossing goes the same way).
        let crossings = (0..n)
            .filter(|&k| {
                let (a, b) = (flat[k], flat[(k + 1) % n]);
                (a[1] > c[1]) != (b[1] > c[1]) && {
                    let x = a[0] + (c[1] - a[1]) * (b[0] - a[0]) / (b[1] - a[1]);
                    x > c[0]
                }
            })
            .count();
        if turns && crossings == 1 {
            let middle = self.vertices.len() as u32;
            self.vertices.push([
                origin[0] + centre[0],
                origin[1] + centre[1],
                origin[2] + centre[2],
            ]);
            let patch: Vec<[u32; 3]> = (0..n).map(|k| [middle, rim[k], rim[(k + 1) % n]]).collect();
            if clear(self, &patch) {
                return Some(patch);
            }
            self.vertices.pop();
        }
        small(self, clear)
    }
}

/// What [`Mesh::close_holes`] did.
#[derive(Debug, Default)]
struct Holes {
    /// Holes closed.
    closed: usize,
    /// Patches not used because they would cut through the mesh.
    crossing_patches: usize,
    /// Holes left open because every patch tried would.
    crossing_holes: usize,
}

/// The triangles of a mesh sorted into the cubes of a grid by their
/// bounding boxes, to find those near a patch quickly (the broad phase of
/// [`Grid::crossed`]).
struct Grid {
    /// Edge length of a cell (mm).
    cell: f64,
    /// The lowest corner of the grid.
    origin: [f64; 3],
    /// For every cell a triangle's box touches, the cell's key (see
    /// [`Grid::key`]) and the triangle, sorted.
    entries: Vec<(u64, u32)>,
    /// Triangles too large to put into cells, and patches added after the
    /// grid was made; checked against every patch triangle.
    others: Vec<u32>,
    /// For each corner of the mesh, the smallest corner joined to it
    /// through triangles: the piece of the mesh it belongs to.
    piece: Vec<u32>,
}

/// Cells per axis of a [`Grid`] are numbered in this many bits.
const GRID_BITS: u32 = 21;

impl Grid {
    /// Sorts in every triangle of `mesh`. The cells are as large as the
    /// longest side of the average triangle's bounding box.
    fn new(mesh: &Mesh) -> Grid {
        let n = mesh.triangles.len().max(1);
        let (mut lo, mut hi) = ([f64::MAX; 3], [f64::MIN; 3]);
        let mut total = 0.0;
        for t in &mesh.triangles {
            let (a, b) = mesh.bounds_of(t);
            total += (0..3).fold(0.0, |m: f64, k| m.max(b[k] - a[k]));
            for k in 0..3 {
                lo[k] = lo[k].min(a[k]);
                hi[k] = hi[k].max(b[k]);
            }
        }
        let extent = (0..3).fold(0.0, |m: f64, k| m.max(hi[k] - lo[k]));
        let cell = (total / n as f64).max(extent / f64::from(1u32 << (GRID_BITS - 1)));
        let mut grid = Grid {
            cell: if cell > 0.0 && cell.is_finite() {
                cell
            } else {
                1.0
            },
            origin: lo.map(|c| if c.is_finite() { c } else { 0.0 }),
            entries: Vec::with_capacity(2 * mesh.triangles.len()),
            others: Vec::new(),
            piece: pieces(mesh),
        };
        for (i, t) in mesh.triangles.iter().enumerate() {
            let (lo, hi) = mesh.bounds_of(t);
            let (r, count) = grid.range(lo, hi);
            if count > MAX_CELLS_PER_TRIANGLE as u64 {
                grid.others.push(i as u32);
                continue;
            }
            for x in r[0].0..=r[0].1 {
                for y in r[1].0..=r[1].1 {
                    for z in r[2].0..=r[2].1 {
                        grid.entries.push((Grid::key(x, y, z), i as u32));
                    }
                }
            }
        }
        grid.entries.sort_unstable();
        grid
    }

    /// The key of a cell: its numbers along the axes, z last, so that the
    /// cells of a column follow each other.
    fn key(x: u64, y: u64, z: u64) -> u64 {
        (x << (2 * GRID_BITS)) | (y << GRID_BITS) | z
    }

    /// The range of cells the box from `lo` to `hi` touches, per axis, and
    /// how many cells that is. Boxes beyond the grid are clamped to it.
    fn range(&self, lo: [f64; 3], hi: [f64; 3]) -> ([(u64, u64); 3], u64) {
        let top = f64::from((1u32 << GRID_BITS) - 1);
        let at =
            |c: f64, k: usize| ((c - self.origin[k]) / self.cell).floor().clamp(0.0, top) as u64;
        let r = [0, 1, 2].map(|k| (at(lo[k], k), at(hi[k], k)));
        let count = r.iter().map(|(a, b)| b - a + 1).product();
        (r, count)
    }

    /// Adds triangle `i` of `mesh`, a patch triangle. A corner added since
    /// the grid was made (the middle of a fan) joins the piece of the
    /// triangle's second corner, which lies on the rim.
    fn insert(&mut self, mesh: &Mesh, i: usize) {
        if self.piece.len() < mesh.vertices.len() {
            let piece = self.piece[mesh.triangles[i][1] as usize];
            self.piece.resize(mesh.vertices.len(), piece);
        }
        self.others.push(i as u32);
    }

    /// Whether a triangle of `patch` cuts through a triangle of `mesh` in
    /// the grid (see [`Mesh::pierces`]) that belongs to the same piece of
    /// the mesh as the patch's rim. Other pieces are separate solids, which
    /// may overlap the patch as they overlap the rest of its piece; slicing
    /// unites them. `false` when the check would cost more than `budget`,
    /// so that the patch is used unchecked.
    fn crossed(&self, mesh: &Mesh, patch: &[[u32; 3]], budget: &mut usize) -> bool {
        // Every kind of patch has a rim corner second.
        let Some(piece) = patch.first().map(|t| self.piece[t[1] as usize]) else {
            return false;
        };
        let mut spend = |cost: usize| match budget.checked_sub(cost) {
            Some(left) => {
                *budget = left;
                true
            }
            None => false,
        };
        let mut near: Vec<u32> = Vec::new();
        for t in patch {
            let (lo, hi) = mesh.bounds_of(t);
            let lo = lo.map(|c| c - CROSSING_TOLERANCE);
            let hi = hi.map(|c| c + CROSSING_TOLERANCE);
            let (r, _) = self.range(lo, hi);
            let columns = ((r[0].1 - r[0].0 + 1) * (r[1].1 - r[1].0 + 1)) as usize;
            near.clear();
            if columns > self.entries.len() / 64 {
                // Large against the grid: look at every entry instead.
                if !spend(self.entries.len()) {
                    return false;
                }
                let mask = (1 << GRID_BITS) - 1;
                near.extend(self.entries.iter().filter_map(|&(key, i)| {
                    let at = [
                        key >> (2 * GRID_BITS),
                        (key >> GRID_BITS) & mask,
                        key & mask,
                    ];
                    (0..3)
                        .all(|k| r[k].0 <= at[k] && at[k] <= r[k].1)
                        .then_some(i)
                }));
            } else {
                if !spend(columns) {
                    return false;
                }
                for x in r[0].0..=r[0].1 {
                    for y in r[1].0..=r[1].1 {
                        let (from, to) = (Grid::key(x, y, r[2].0), Grid::key(x, y, r[2].1));
                        let start = self.entries.partition_point(|e| e.0 < from);
                        near.extend(
                            self.entries[start..]
                                .iter()
                                .take_while(|e| e.0 <= to)
                                .map(|e| e.1),
                        );
                    }
                }
            }
            near.extend(&self.others);
            near.sort_unstable();
            near.dedup();
            if !spend(near.len()) {
                return false;
            }
            for &other in &near {
                let other = mesh.triangles[other as usize];
                if self.piece[other[0] as usize] != piece {
                    continue;
                }
                let (a, b) = mesh.bounds_of(&other);
                let apart = (0..3).any(|k| b[k] < lo[k] || hi[k] < a[k]);
                if !apart && (mesh.pierces(*t, other) || mesh.pierces(other, *t)) {
                    return true;
                }
            }
        }
        false
    }
}

/// For each corner of `mesh`, the smallest corner joined to it through
/// triangles (shared corners, not only shared edges).
fn pieces(mesh: &Mesh) -> Vec<u32> {
    let mut root: Vec<u32> = (0..mesh.vertices.len() as u32).collect();
    let find = |root: &mut Vec<u32>, mut i: u32| {
        while root[i as usize] != i {
            root[i as usize] = root[root[i as usize] as usize];
            i = root[i as usize];
        }
        i
    };
    for t in &mesh.triangles {
        for k in 1..3 {
            let (a, b) = (find(&mut root, t[0]), find(&mut root, t[k]));
            root[a.max(b) as usize] = a.min(b);
        }
    }
    (0..root.len() as u32).map(|v| find(&mut root, v)).collect()
}

impl Mesh {
    /// For each triangle, a number shared by all triangles of its piece:
    /// the triangles joined to it through shared corners. The number is
    /// the smallest corner of the piece.
    pub fn triangle_pieces(&self) -> Vec<u32> {
        let corners = pieces(self);
        self.triangles
            .iter()
            .map(|t| corners[t[0] as usize])
            .collect()
    }

    /// The corners of the bounding box of triangle `t`.
    fn bounds_of(&self, t: &[u32; 3]) -> ([f64; 3], [f64; 3]) {
        let [a, b, c] = t.map(|v| self.vertices[v as usize]);
        (
            [0, 1, 2].map(|k| a[k].min(b[k]).min(c[k])),
            [0, 1, 2].map(|k| a[k].max(b[k]).max(c[k])),
        )
    }

    /// Whether an edge of triangle `a` passes through the inside of
    /// triangle `b`: its ends lie more than [`CROSSING_TOLERANCE`] off the
    /// plane of `b`, on opposite sides, and it meets that plane more than
    /// that inside `b`. Corners the two share count as lying in the plane, so
    /// neighbours never cut each other. Two triangles that cut through each
    /// other deeper than the tolerance have such an edge, except where an
    /// edge passes close to an edge or corner of the other. Uses
    /// only `+ - * /`, so it gives the same answer on every platform.
    fn pierces(&self, a: [u32; 3], b: [u32; 3]) -> bool {
        let at = |v: u32| self.vertices[v as usize];
        let [p, q, r] = b.map(at);
        let normal = cross(sub(q, p), sub(r, p));
        let length2 = dot(normal, normal);
        if length2 == 0.0 {
            return false;
        }
        // The distance off the plane times the length of the normal; off
        // it when the distance exceeds the tolerance.
        let least = CROSSING_TOLERANCE * CROSSING_TOLERANCE * length2;
        let side = |v: u32| {
            if b.contains(&v) {
                0.0
            } else {
                dot(normal, sub(at(v), p))
            }
        };
        (0..3).any(|k| {
            let (u, w) = (a[k], a[(k + 1) % 3]);
            let (du, dw) = (side(u), side(w));
            if du * dw >= 0.0 || du * du <= least || dw * dw <= least {
                return false;
            }
            let t = du / (du - dw);
            let (pu, pw) = (at(u), at(w));
            let x = [0, 1, 2].map(|i| pu[i] + t * (pw[i] - pu[i]));
            // Inside each edge: the distance from it times the length of
            // the normal and of the edge.
            [(p, q), (q, r), (r, p)].iter().all(|&(s, e)| {
                let along = sub(e, s);
                let inside = dot(normal, cross(along, sub(x, s)));
                inside > 0.0 && inside * inside > least * dot(along, along)
            })
        })
    }
}

/// How far `c` lies to the left of the line from `a` to `b` (twice the
/// signed area of the triangle).
fn turn(a: [f64; 2], b: [f64; 2], c: [f64; 2]) -> f64 {
    (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0])
}

/// Whether the closed polygon `flat` has no two edges that touch, other
/// than neighbours at their shared corner. `false` also when the check
/// would cost more than `budget` pair tests.
fn simple(flat: &[[f64; 2]], budget: &mut usize) -> bool {
    let n = flat.len();
    let segment = |k: usize| (flat[k], flat[(k + 1) % n]);
    let mut order: Vec<usize> = (0..n).collect();
    let left = |k: usize| flat[k][0].min(flat[(k + 1) % n][0]);
    order.sort_by(|&a, &b| left(a).total_cmp(&left(b)).then(a.cmp(&b)));
    for (index, &i) in order.iter().enumerate() {
        let (p, q) = segment(i);
        let right = p[0].max(q[0]);
        for &j in &order[index + 1..] {
            if left(j) > right {
                break;
            }
            if *budget == 0 {
                return false;
            }
            *budget -= 1;
            if j == (i + 1) % n || i == (j + 1) % n {
                continue;
            }
            let (r, s) = segment(j);
            if touches(p, q, r, s) {
                return false;
            }
        }
    }
    true
}

/// Whether the segments from `p` to `q` and from `r` to `s` share a point.
fn touches(p: [f64; 2], q: [f64; 2], r: [f64; 2], s: [f64; 2]) -> bool {
    let (d1, d2) = (turn(r, s, p), turn(r, s, q));
    let (d3, d4) = (turn(p, q, r), turn(p, q, s));
    let apart = |x: f64, y: f64| (x > 0.0 && y > 0.0) || (x < 0.0 && y < 0.0);
    if apart(d1, d2) || apart(d3, d4) {
        return false;
    }
    if d1 != 0.0 || d2 != 0.0 || d3 != 0.0 || d4 != 0.0 {
        return true;
    }
    // All four on one line: they touch when their extents overlap.
    let overlap = |axis: usize| {
        p[axis].min(q[axis]) <= r[axis].max(s[axis]) && r[axis].min(s[axis]) <= p[axis].max(q[axis])
    };
    overlap(0) && overlap(1)
}

/// Triangulates the counter-clockwise polygon `flat` by ear clipping and
/// returns the corners of the triangles as indices into it, or `None` if it
/// gets stuck without an ear (a polygon that is not simple or has corners
/// on one line) or would cost more than `budget` point tests.
fn ear_clip(flat: &[[f64; 2]], budget: &mut usize) -> Option<Vec<[usize; 3]>> {
    let n = flat.len();
    let t = |a: usize, b: usize, c: usize| turn(flat[a], flat[b], flat[c]);
    let mut prev: Vec<usize> = (0..n).map(|i| (i + n - 1) % n).collect();
    let mut next: Vec<usize> = (0..n).map(|i| (i + 1) % n).collect();
    let mut triangles = Vec::with_capacity(n - 2);
    let (mut left, mut i, mut misses) = (n, 0, 0);
    while left > 3 {
        let (a, c) = (prev[i], next[i]);
        // Convex, and no other corner inside or on the triangle.
        let mut ear = t(a, i, c) > 0.0;
        let mut p = next[c];
        while ear && p != a {
            *budget = budget.checked_sub(1)?;
            ear = t(a, i, p) < 0.0 || t(i, c, p) < 0.0 || t(c, a, p) < 0.0;
            p = next[p];
        }
        if ear {
            triangles.push([a, i, c]);
            next[a] = c;
            prev[c] = a;
            left -= 1;
            misses = 0;
            i = a;
        } else {
            *budget = budget.checked_sub(1)?;
            i = next[i];
            misses += 1;
            if misses > left {
                return None;
            }
        }
    }
    let (a, c) = (prev[i], next[i]);
    (t(a, i, c) > 0.0).then(|| {
        triangles.push([a, i, c]);
        triangles
    })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn duplicates_are_removed_and_opposite_twins_cancel() {
        let cube = Mesh::cuboid(2.0, 3.0, 4.0);
        assert_eq!(cube.clone().remove_duplicates(), 0);

        // Two copies of a triangle facing the same way, one rotated.
        let mut doubled = cube.clone();
        doubled.triangles.push([2, 1, 0]);
        doubled.triangles.push([1, 0, 2]);
        doubled.set_extruder(12, 1);
        assert_eq!(doubled.remove_duplicates(), 2);
        assert_eq!(doubled.triangles, cube.triangles);
        assert_eq!(doubled.extruders, vec![0; 12]);

        // Two boxes touching along a face, written as one surface with the
        // shared face twice, once each way: the face goes and the boxes
        // become one.
        let mut a = Mesh::cuboid(1.0, 1.0, 1.0);
        let mut b = Mesh::cuboid(1.0, 1.0, 1.0);
        b.translate([0.0, 0.0, 1.0]);
        a.merge(&b);
        let mut joined = Mesh::from_triangle_soup(&a.to_triangle_soup());
        assert_eq!(joined.remove_duplicates(), 4);
        assert_eq!(joined.edge_defects(), (0, 0));
        assert!((joined.signed_volume() - 2.0).abs() < 1e-12);
    }

    /// A cube whose top is a grid of `n` × `n` squares, with the top
    /// missing: a hole with a rim of 4 `n` edges.
    fn cube_with_open_top(n: usize) -> Mesh {
        let size = 10.0;
        let step = size / n as f64;
        let mut mesh = Mesh::default();
        let mut ring = Vec::new();
        // The rim of the top, counter-clockwise from above, at z = size,
        // and the same at z = 0.
        for side in 0..4 {
            for k in 0..n {
                let s = k as f64 * step;
                ring.push(match side {
                    0 => [s, 0.0],
                    1 => [size, s],
                    2 => [size - s, size],
                    _ => [0.0, size - s],
                });
            }
        }
        let m = ring.len() as u32;
        for p in &ring {
            mesh.vertices.push([p[0], p[1], 0.0]);
        }
        for p in &ring {
            mesh.vertices.push([p[0], p[1], size]);
        }
        for k in 0..m {
            let j = (k + 1) % m;
            mesh.triangles.push([k, j, m + j]);
            mesh.triangles.push([k, m + j, m + k]);
        }
        // The bottom, as a fan around its middle.
        mesh.vertices.push([size / 2.0, size / 2.0, 0.0]);
        let middle = 2 * m;
        for k in 0..m {
            mesh.triangles.push([middle, (k + 1) % m, k]);
        }
        mesh
    }

    #[test]
    fn a_hole_with_a_hundred_edges_is_closed() {
        let mut mesh = cube_with_open_top(25);
        assert_eq!(mesh.open_edge_count(), 100);
        let repair = mesh.repair(1e-6);
        assert_eq!(repair.holes, 1);
        assert!(repair.is_clean());
        assert_eq!(mesh.edge_defects(), (0, 0));
        assert!((mesh.signed_volume() - 1000.0).abs() < 1e-9);
        let mut diagnostics = Diagnostics::new();
        repair.report(&mut diagnostics);
        assert_eq!(diagnostics.codes(), ["mesh.repaired"]);
        assert_eq!(diagnostics.as_slice()[0].context["holes"], "1");
    }

    #[test]
    fn a_repeated_triangle_at_the_rim_of_a_hole_goes_alone() {
        // The second triangle has an edge on the rim of the open top; its
        // copy shares that edge with nothing else and must not be taken for
        // a neighbour, turned and then cancelled with the original.
        let mut mesh = cube_with_open_top(4);
        let rim = mesh.triangles[1];
        mesh.triangles.push(rim);
        let repair = mesh.repair(1e-6);
        assert_eq!(repair.turned, 0);
        assert_eq!(repair.duplicates, 1);
        assert_eq!(repair.holes, 1);
        assert!(repair.is_clean());
        assert!(mesh.triangles.contains(&rim));
        assert!((mesh.signed_volume() - 1000.0).abs() < 1e-9);
    }

    #[test]
    fn a_curved_rim_is_filled_without_folds() {
        // A sphere with a cap cut off at a slant along its triangles: a
        // zig-zag rim of more than 64 edges that is not flat.
        let mut mesh = crate::primitives::sphere(10.0, 96);
        let vertices = mesh.vertices.clone();
        let below = |i: u32| {
            let v = vertices[i as usize];
            v[2] + 0.5 * v[0] < 15.0
        };
        mesh.triangles.retain(|t| t.iter().all(|&i| below(i)));
        let kept = mesh.triangles.len();
        assert!(mesh.open_edge_count() > 64, "{}", mesh.open_edge_count());
        assert_eq!(mesh.repair(1e-6).holes, 1);
        assert_eq!(mesh.edge_defects(), (0, 0));
        assert!(mesh.signed_volume() > 0.0);
        // Every triangle of the patch faces away from the sphere.
        for t in &mesh.triangles[kept..] {
            let [a, b, c] = t.map(|i| mesh.vertices[i as usize]);
            assert!(
                dot(cross(sub(b, a), sub(c, a)), [0.5, 0.0, 1.0]) > 0.0,
                "{t:?}"
            );
        }
    }

    #[test]
    fn long_rims_that_cross_themselves_stay_open() {
        // A tube without ends and with a strip of its side missing: the
        // one rim runs round both ends and folds over itself in every
        // plane.
        let mut mesh = crate::primitives::cylinder(10.0, 5.0, 100);
        let vertices = mesh.vertices.clone();
        mesh.triangles.retain(|t| {
            let corners = t.map(|i| vertices[i as usize]);
            let flat = corners.iter().all(|c| c[2] == corners[0][2]);
            let strip = corners.iter().all(|c| c[0] > 9.97);
            !flat && !strip
        });
        let open = mesh.open_edge_count();
        let repair = mesh.repair(1e-6);
        assert_eq!(repair.holes, 0);
        assert_eq!(repair.open_edges, open);
        let mut diagnostics = Diagnostics::new();
        repair.report(&mut diagnostics);
        assert_eq!(diagnostics.codes(), ["mesh.not_repairable"]);
    }

    #[test]
    fn rims_meeting_in_a_corner_are_split() {
        // Two triangles of a cube's top and side missing that share only
        // corner 6: two holes meeting there.
        let cube = Mesh::cuboid(2.0, 3.0, 4.0);
        let mut mesh = cube.clone();
        mesh.triangles
            .retain(|t| *t != [4, 6, 7] && *t != [1, 2, 6]);
        assert_eq!(mesh.close_holes(64), 2);
        assert_eq!(mesh.edge_defects(), (0, 0));
        assert!((mesh.signed_volume() - 24.0).abs() < 1e-9);
    }

    #[test]
    fn a_rim_too_long_for_ear_clipping_gets_a_fan_around_its_middle() {
        let n = 200;
        let mut mesh = Mesh {
            vertices: (0..n)
                .map(|k| {
                    let a = 2.0 * std::f64::consts::PI * k as f64 / n as f64;
                    [10.0 * a.cos(), 10.0 * a.sin(), 0.0]
                })
                .collect(),
            ..Mesh::default()
        };
        let rim: Vec<u32> = (0..n as u32).collect();
        // Plenty of budget: ear clipping.
        let fill = mesh
            .fill(
                &rim,
                &mut HOLES_BUDGET.clone(),
                &mut |_: &Mesh, _: &[[u32; 3]]| true,
            )
            .unwrap();
        assert_eq!((fill.len(), mesh.vertices.len()), (n - 2, n));
        // Almost none: a fan around a new corner in the middle.
        let fill = mesh
            .fill(&rim, &mut 10, &mut |_: &Mesh, _: &[[u32; 3]]| true)
            .unwrap();
        assert_eq!((fill.len(), mesh.vertices.len()), (n, n + 1));
        assert!(mesh.vertices[n].iter().all(|c| c.abs() < 1e-9));
        for t in &fill {
            let [a, b, c] = t.map(|i| mesh.vertices[i as usize]);
            assert!(cross(sub(b, a), sub(c, a))[2] > 0.0);
        }
    }

    /// A 10 mm box with its top open and a hollow post standing on its
    /// floor, `post` mm tall: a square tunnel that comes in through the
    /// floor and is closed at the top. One piece; the only hole is the
    /// open top, with a rim of four edges at z = 10.
    fn box_with_post(post: f64) -> Mesh {
        let outer = [[0.0, 0.0], [10.0, 0.0], [10.0, 10.0], [0.0, 10.0]];
        let inner = [[3.0, 4.0], [5.0, 4.0], [5.0, 7.0], [3.0, 7.0]];
        let mut vertices = Vec::new();
        for (ring, z) in [(&outer, 0.0), (&outer, 10.0), (&inner, 0.0), (&inner, post)] {
            vertices.extend(ring.iter().map(|p| [p[0], p[1], z]));
        }
        // Outer bottom, outer top, post bottom, post top.
        let (o, u, p, q) = (0, 4, 8, 12);
        let mut triangles = Vec::new();
        for k in 0..4 {
            let j = (k + 1) % 4;
            // Outer walls, facing out.
            triangles.push([o + k, o + j, u + j]);
            triangles.push([o + k, u + j, u + k]);
            // The floor around the post, facing down.
            triangles.push([o + j, o + k, p + k]);
            triangles.push([o + j, p + k, p + j]);
            // The walls of the post, facing into the tunnel.
            triangles.push([p + k, q + j, p + j]);
            triangles.push([p + k, q + k, q + j]);
        }
        // Its top, facing down into the tunnel.
        triangles.push([q, q + 2, q + 1]);
        triangles.push([q, q + 3, q + 2]);
        Mesh {
            vertices,
            triangles,
            extruders: Vec::new(),
            seams: Vec::new(),
            supports: Vec::new(),
        }
    }

    #[test]
    fn a_patch_that_would_cut_through_the_mesh_is_not_used() {
        // The post rises 2 mm above the opening: every patch over it lies
        // in the plane of the rim and would cut through the post.
        let mut mesh = box_with_post(12.0);
        assert_eq!(mesh.edge_defects(), (4, 0));
        let triangles = mesh.triangles.len();
        let repair = mesh.repair(1e-6);
        assert_eq!(repair.holes, 0);
        assert_eq!(repair.crossing_holes, 1);
        assert!(repair.crossing_patches >= 2, "{repair:?}");
        assert_eq!(repair.open_edges, 4);
        assert_eq!(mesh.triangles.len(), triangles);
        let mut diagnostics = Diagnostics::new();
        repair.report(&mut diagnostics);
        assert_eq!(
            diagnostics.codes(),
            ["mesh.not_repairable", "mesh.patch_crosses_mesh"]
        );
        assert_eq!(diagnostics.as_slice()[1].context["holes"], "1");

        // A post lower than the opening stays clear of the patch.
        let mut mesh = box_with_post(8.0);
        let repair = mesh.repair(1e-6);
        assert_eq!((repair.holes, repair.crossing_patches), (1, 0));
        assert!(repair.is_clean());
        assert!((mesh.signed_volume() - (1000.0 - 6.0 * 8.0)).abs() < 1e-9);
        let mut diagnostics = Diagnostics::new();
        repair.report(&mut diagnostics);
        assert_eq!(diagnostics.codes(), ["mesh.repaired"]);

        // A separate solid in the way is not part of the hole's piece: the
        // patch may overlap it as the rest of the box may, and is used.
        let mut mesh = box_with_post(8.0);
        let mut bar = Mesh::cuboid(6.0, 2.0, 2.0);
        bar.translate([2.0, 1.0, 9.0]);
        mesh.merge(&bar);
        let repair = mesh.repair(1e-6);
        assert_eq!((repair.holes, repair.crossing_patches), (1, 0));
    }

    #[test]
    fn a_rejected_patch_falls_back_to_the_next_way() {
        let n = 200;
        let mut mesh = Mesh {
            vertices: (0..n)
                .map(|k| {
                    let a = 2.0 * std::f64::consts::PI * k as f64 / n as f64;
                    [10.0 * a.cos(), 10.0 * a.sin(), 0.0]
                })
                .collect(),
            ..Mesh::default()
        };
        let rim: Vec<u32> = (0..n as u32).collect();
        // Ear clipping is refused: a fan around a new corner in the middle.
        let mut offered = Vec::new();
        let mut refuse_first = |_: &Mesh, patch: &[[u32; 3]]| {
            offered.push(patch.len());
            offered.len() > 1
        };
        let fill = mesh
            .fill(&rim, &mut HOLES_BUDGET.clone(), &mut refuse_first)
            .unwrap();
        assert_eq!(offered, [n - 2, n]);
        assert_eq!((fill.len(), mesh.vertices.len()), (n, n + 1));
        // Everything refused: the rim is too long for the last fan, so it
        // stays open, and the corner in the middle is taken back.
        let mut mesh = Mesh {
            vertices: mesh.vertices[..n].to_vec(),
            ..Mesh::default()
        };
        let fill = mesh.fill(
            &rim,
            &mut HOLES_BUDGET.clone(),
            &mut |_: &Mesh, _: &[[u32; 3]]| false,
        );
        assert!(fill.is_none());
        assert_eq!(mesh.vertices.len(), n);
    }

    #[test]
    fn triangles_cut_through_each_other_only_when_they_cross() {
        let mesh = Mesh {
            vertices: vec![
                [0.0, 0.0, 0.0],
                [4.0, 0.0, 0.0],
                [0.0, 4.0, 0.0],
                // Standing upright through the first one.
                [1.0, 1.0, -1.0],
                [1.0, 1.0, 1.0],
                [3.0, -1.0, 0.5],
                // Above it, touching nothing.
                [0.0, 0.0, 2.0],
                // In its plane.
                [4.0, 4.0, 0.0],
            ],
            ..Mesh::default()
        };
        let cut = |a: [u32; 3], b: [u32; 3]| mesh.pierces(a, b) || mesh.pierces(b, a);
        assert!(cut([0, 1, 2], [3, 4, 5]));
        // Sharing an edge, sharing a corner, lying in one plane, apart.
        assert!(!cut([0, 1, 2], [0, 1, 6]));
        assert!(!cut([0, 1, 2], [0, 6, 4]));
        assert!(!cut([0, 1, 2], [1, 7, 2]));
        assert!(!cut([0, 1, 2], [0, 7, 1]));
        assert!(!cut([0, 1, 6], [6, 4, 2]));
    }

    #[test]
    fn pieces_number_the_triangles_of_each_body() {
        let mut mesh = Mesh::cuboid(1.0, 1.0, 1.0);
        let mut other = Mesh::cuboid(1.0, 1.0, 1.0);
        other.translate([5.0, 0.0, 0.0]);
        mesh.merge(&other);
        let pieces = mesh.triangle_pieces();
        assert_eq!(pieces.len(), 24);
        assert!(pieces[..12].iter().all(|&p| p == pieces[0]));
        assert!(pieces[12..].iter().all(|&p| p == pieces[12]));
        assert_ne!(pieces[0], pieces[12]);
    }

    #[test]
    fn flipped_triangles_of_a_cube_are_turned_back() {
        let cube = Mesh::cuboid(2.0, 3.0, 4.0);
        let mut mesh = cube.clone();
        for i in [0, 5, 6, 11] {
            mesh.triangles[i].swap(1, 2);
        }
        let repair = mesh.repair(1e-6);
        assert_eq!(repair.turned, 4);
        assert!(repair.is_clean());
        assert_eq!(mesh, cube);

        // Turned around as a whole, it is turned back as a shell.
        let mut inside_out = cube.clone();
        inside_out.flip();
        let repair = inside_out.repair(1e-6);
        assert_eq!((repair.turned, repair.shells), (0, 1));
        assert_eq!(inside_out, cube);
        let mut diagnostics = Diagnostics::new();
        repair.report(&mut diagnostics);
        assert_eq!(diagnostics.codes(), ["mesh.repaired"]);
        assert_eq!(diagnostics.as_slice()[0].context["shells"], "1");
    }

    #[test]
    fn cavities_keep_their_way_and_follow_their_shell() {
        // A hollow box: the cavity faces inward and stays so.
        let mut outer = Mesh::cuboid(10.0, 10.0, 10.0);
        let mut cavity = Mesh::cuboid(4.0, 4.0, 4.0);
        cavity.translate([3.0, 3.0, 3.0]);
        cavity.flip();
        outer.merge(&cavity);
        let hollow = outer;
        assert!((hollow.signed_volume() - 936.0).abs() < 1e-9);
        assert_eq!(hollow.clone().orient_outward(), 0);

        // All of it inside out: both are turned.
        let mut inverted = hollow.clone();
        inverted.flip();
        assert_eq!(inverted.orient_outward(), 2);
        assert_eq!(inverted, hollow);

        // A separate inside-out box next to it is turned on its own, and
        // so is one overlapping it, which is not inside.
        let mut beside = Mesh::cuboid(2.0, 2.0, 2.0);
        beside.translate([20.0, 0.0, 0.0]);
        beside.flip();
        let mut overlapping = Mesh::cuboid(4.0, 4.0, 4.0);
        overlapping.translate([8.0, 8.0, 8.0]);
        overlapping.flip();
        let mut mesh = hollow.clone();
        mesh.merge(&beside);
        mesh.merge(&overlapping);
        assert_eq!(mesh.orient_outward(), 2);
        assert!((mesh.signed_volume() - (936.0 + 8.0 + 64.0)).abs() < 1e-9);
    }

    #[test]
    fn touching_cubes_are_not_repairable() {
        // Two cubes sharing an edge: closed, but four triangles meet there.
        let cube = Mesh::cuboid(1.0, 2.0, 3.0);
        let mut touching = cube.clone();
        let mut second = cube.clone();
        second.translate([1.0, 2.0, 0.0]);
        touching.merge(&second);
        let mut touching = Mesh::from_triangle_soup(&touching.to_triangle_soup());
        let repair = touching.repair(1e-6);
        assert!(!repair.changed());
        assert_eq!((repair.open_edges, repair.non_manifold_edges), (0, 1));
        let mut diagnostics = Diagnostics::new();
        repair.report(&mut diagnostics);
        assert_eq!(diagnostics.codes(), ["mesh.not_repairable"]);
        let warning = &diagnostics.as_slice()[0];
        assert_eq!(warning.context["non_manifold_edges"], "1");
        assert_eq!(warning.context["open_edges"], "0");
        assert!(warning.message.contains("mesh editor"));

        // A fan of triangles around one corner that goes round twice,
        // lying over itself: its rim of 70 edges crosses itself in every
        // plane, so no patch closes it.
        let n = 70;
        let mut vertices = vec![[0.0, 0.0, 0.0]];
        for k in 0..n {
            let a = 4.0 * std::f64::consts::PI * k as f64 / n as f64;
            let r = 10.0 + k as f64 / 10.0;
            vertices.push([r * a.cos(), r * a.sin(), 0.0]);
        }
        let mut fan = Mesh {
            vertices,
            triangles: (0..n).map(|k| [0, k + 1, (k + 1) % n + 1]).collect(),
            extruders: Vec::new(),
            seams: Vec::new(),
            supports: Vec::new(),
        };
        let repair = fan.repair(1e-6);
        assert_eq!((repair.holes, repair.open_edges), (0, 70));
        let mut diagnostics = Diagnostics::new();
        repair.report(&mut diagnostics);
        assert_eq!(diagnostics.codes(), ["mesh.not_repairable"]);
        assert_eq!(diagnostics.as_slice()[0].context["open_edges"], "70");

        // A clean mesh reports nothing.
        let mut diagnostics = Diagnostics::new();
        cube.clone().repair(1e-6).report(&mut diagnostics);
        assert!(diagnostics.is_empty());
    }

    #[test]
    fn repair_is_fast_on_large_meshes() {
        // A sphere of 200 000 triangles with a band of holes: well under a
        // second even unoptimised.
        let mut mesh = crate::primitives::sphere(50.0, 320);
        let count = mesh.triangles.len();
        mesh.triangles = mesh
            .triangles
            .iter()
            .enumerate()
            .filter(|(i, _)| i % 997 != 0)
            .map(|(_, t)| *t)
            .collect();
        let started = std::time::Instant::now();
        let repair = mesh.repair(1e-6);
        assert!(count > 100_000, "{count}");
        assert!(repair.holes > 100);
        assert!(repair.is_clean());
        assert!(started.elapsed().as_secs_f64() < 10.0);
    }
}
