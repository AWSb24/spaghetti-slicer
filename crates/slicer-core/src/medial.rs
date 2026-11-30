//! Medial axis of thin regions: the lines along their middle, branched
//! where the region branches.
//!
//! The outline is sampled densely and the samples are triangulated
//! (Delaunay, Bowyer–Watson insertion with exact integer predicates on the
//! polygon grid). The centres of the circles round the triangles inside the
//! shape are the vertices of the Voronoi diagram of the samples; joined
//! where their triangles share an edge, they form the Voronoi diagram of
//! the samples inside the shape, a discrete medial axis (Brandt and Algazi
//! 1992). It has a short spur into every corner and every bump of the
//! outline; spurs that reach out little more than the circle at their root
//! are pruned. Where several branches meet within the largest circle there,
//! they meet in one point.
//!
//! Only additions, subtractions, multiplications, divisions and square
//! roots decide the result, so it is the same on every platform.

use std::collections::{BTreeMap, HashMap};

use crate::polygon::{self, GRID, Point, Shape};

/// A line along the medial axis of a shape.
#[derive(Clone, Debug, PartialEq)]
pub struct AxisLine {
    /// Points along the middle of the shape.
    pub points: Vec<Point>,
    /// Distance from each point to the outline: half the local width.
    pub radii: Vec<f64>,
    /// Whether the line returns to its first point.
    pub closed: bool,
}

/// No triangle: the outside of the super triangle.
const NONE: usize = usize::MAX;

/// Largest extent of a shape, in grid units, whose triangulation the
/// integer predicates handle without overflow (600 mm).
const MAX_EXTENT: i64 = 60_000_000;

/// The medial axis of `shape` (an outer contour and its holes), from
/// samples of its outline at most `spacing` apart. Parts nearer than
/// `min_radius` to the outline are left out. Spurs that reach less than
/// `min_length` beyond the circle at their root are pruned, and lines
/// shorter than `min_length` with no branch at either end are dropped.
///
/// Lines end where branches meet, all at exactly the same point; a branch
/// without others at its end runs on by its radius less `min_radius`,
/// towards the end of the region. A ring gives a closed line.
// ponytail: a discrete medial axis. Points of the axis lie within about
// spacing² / (8 · radius) of the true one, a corner only as sharp as the
// samples resolve it; shapes larger than 600 mm give no axis.
pub fn medial_axis(shape: &Shape, spacing: f64, min_radius: f64, min_length: f64) -> Vec<AxisLine> {
    let Some(samples) = Samples::new(shape, spacing) else {
        return Vec::new();
    };
    let Some(triangulation) = Triangulation::new(&samples.at) else {
        return Vec::new();
    };
    let mut graph = Graph::new(shape, &samples, &triangulation, spacing);
    graph.prune(min_length);
    let rep = graph.contract();
    graph.lines(&rep, shape, min_radius, min_length)
}

/// The outline sampled on the grid: every point once, with its neighbours
/// along the outline.
struct Samples {
    at: Vec<[i64; 2]>,
    prev: Vec<usize>,
    next: Vec<usize>,
}

impl Samples {
    fn new(shape: &Shape, spacing: f64) -> Option<Self> {
        let grid = |p: Point| [(p[0] / GRID).round() as i64, (p[1] / GRID).round() as i64];
        let mut samples = Self {
            at: Vec::new(),
            prev: Vec::new(),
            next: Vec::new(),
        };
        let mut index: HashMap<[i64; 2], usize> = HashMap::new();
        for contour in shape {
            let n = contour.len();
            let mut ring: Vec<[i64; 2]> = Vec::new();
            for i in 0..n {
                let (p, q) = (contour[i], contour[(i + 1) % n]);
                let steps = (polygon::distance(p, q) / spacing).ceil().max(1.0) as usize;
                for k in 0..steps {
                    let t = k as f64 / steps as f64;
                    let point = grid([p[0] + t * (q[0] - p[0]), p[1] + t * (q[1] - p[1])]);
                    if ring.last() != Some(&point) {
                        ring.push(point);
                    }
                }
            }
            while ring.len() > 1 && ring.first() == ring.last() {
                ring.pop();
            }
            if ring.len() < 3 {
                continue;
            }
            let ids: Vec<usize> = ring
                .iter()
                .map(|&point| {
                    *index.entry(point).or_insert_with(|| {
                        samples.at.push(point);
                        samples.prev.push(NONE);
                        samples.next.push(NONE);
                        samples.at.len() - 1
                    })
                })
                .collect();
            for (k, &id) in ids.iter().enumerate() {
                // A point where the outline touches itself keeps the
                // neighbours it got first.
                if samples.next[id] == NONE {
                    samples.prev[id] = ids[(k + ids.len() - 1) % ids.len()];
                    samples.next[id] = ids[(k + 1) % ids.len()];
                }
            }
        }
        let (min, max) = samples
            .at
            .iter()
            .fold(([i64::MAX; 2], [i64::MIN; 2]), |(min, max), p| {
                (
                    [min[0].min(p[0]), min[1].min(p[1])],
                    [max[0].max(p[0]), max[1].max(p[1])],
                )
            });
        let fits = max[0] - min[0] <= MAX_EXTENT && max[1] - min[1] <= MAX_EXTENT;
        (samples.at.len() >= 3 && fits).then_some(samples)
    }
}

/// Twice the signed area of the triangle `a`, `b`, `c`: positive when it
/// runs counter-clockwise. Exact.
/// Exact for coordinates less than 2³⁰ apart, whose products fit in 64 bits.
fn orient(a: [i64; 2], b: [i64; 2], c: [i64; 2]) -> i64 {
    (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0])
}

/// Positive when `d` lies inside the circle through the counter-clockwise
/// triangle `a`, `b`, `c`, zero on it, negative outside. The sign is exact
/// for coordinates less than 2³⁰ apart.
fn incircle(a: [i64; 2], b: [i64; 2], c: [i64; 2], d: [i64; 2]) -> i128 {
    // In floating point first; only when the result lies within its
    // rounding error of zero (Shewchuk's bound, with room to spare) exactly.
    let float = |p: [i64; 2]| {
        let (x, y) = ((p[0] - d[0]) as f64, (p[1] - d[1]) as f64);
        (x, y, x * x + y * y)
    };
    let ((ax, ay, al), (bx, by, bl), (cx, cy, cl)) = (float(a), float(b), float(c));
    let (bc, ca, ab) = (bx * cy - cx * by, cx * ay - ax * cy, ax * by - bx * ay);
    let det = al * bc + bl * ca + cl * ab;
    let permanent = ((bx * cy).abs() + (cx * by).abs()) * al
        + ((cx * ay).abs() + (ax * cy).abs()) * bl
        + ((ax * by).abs() + (bx * ay).abs()) * cl;
    if det.abs() > 2e-15 * permanent {
        return if det > 0.0 { 1 } else { -1 };
    }
    let lift = |p: [i64; 2]| {
        let (x, y) = (i128::from(p[0] - d[0]), i128::from(p[1] - d[1]));
        (x, y, x * x + y * y)
    };
    let ((ax, ay, al), (bx, by, bl), (cx, cy, cl)) = (lift(a), lift(b), lift(c));
    al * (bx * cy - cx * by) + bl * (cx * ay - ax * cy) + cl * (ax * by - bx * ay)
}

/// A triangle of the triangulation: its corners counter-clockwise, and the
/// triangle across the edge opposite each corner.
#[derive(Clone, Copy)]
struct Triangle {
    corner: [usize; 3],
    across: [usize; 3],
}

/// Delaunay triangulation of the samples and the three corners of a super
/// triangle round them, which come last.
struct Triangulation {
    at: Vec<[i64; 2]>,
    triangles: Vec<Triangle>,
    /// The cavity of the point being inserted, kept between insertions.
    cavity: Vec<usize>,
    /// The edges of the cavity: corners in counter-clockwise order, the
    /// triangle outside and the cavity triangle inside.
    edges: Vec<(usize, usize, usize, usize)>,
}

impl Triangulation {
    fn new(samples: &[[i64; 2]]) -> Option<Self> {
        let (min, max) = samples
            .iter()
            .fold(([i64::MAX; 2], [i64::MIN; 2]), |(min, max), p| {
                (
                    [min[0].min(p[0]), min[1].min(p[1])],
                    [max[0].max(p[0]), max[1].max(p[1])],
                )
            });
        let size = (max[0] - min[0]).max(max[1] - min[1]).max(1000);
        let (cx, cy) = ((min[0] + max[0]) / 2, (min[1] + max[1]) / 2);
        let mut at = samples.to_vec();
        let n = at.len();
        at.extend([
            [cx - 8 * size, cy - 4 * size],
            [cx + 8 * size, cy - 4 * size],
            [cx, cy + 8 * size],
        ]);
        let mut triangulation = Self {
            at,
            triangles: vec![Triangle {
                corner: [n, n + 1, n + 2],
                across: [NONE; 3],
            }],
            cavity: Vec::new(),
            edges: Vec::new(),
        };
        // Along a Hilbert curve: in the order of the outline, every point
        // would lie outside the ones before, in the circles of many long
        // triangles to the super triangle.
        let span = (max[0] - min[0]).max(max[1] - min[1]).max(1);
        let mut order: Vec<usize> = (0..n).collect();
        order.sort_by_cached_key(|&i| {
            let p = samples[i];
            let cell = |v: i64, low: i64| ((v - low) * 0xFFFF / span) as u32;
            hilbert(cell(p[0], min[0]), cell(p[1], min[1]))
        });
        let mut mark: Vec<usize> = vec![NONE];
        let mut last = 0;
        for point in order {
            last = triangulation.insert(point, last, &mut mark)?;
        }
        Some(triangulation)
    }

    /// The triangle that contains `p` or has it on an edge, by walking
    /// from `start` towards it.
    fn locate(&self, p: [i64; 2], start: usize) -> usize {
        let mut t = start;
        // A walk in a Delaunay triangulation never runs in circles; the
        // limit only guards against a broken one.
        for _ in 0..=self.triangles.len() {
            let triangle = self.triangles[t];
            let step = (0..3).find_map(|j| {
                let (a, b) = (triangle.corner[(j + 1) % 3], triangle.corner[(j + 2) % 3]);
                let next = triangle.across[j];
                (next != NONE && orient(self.at[a], self.at[b], p) < 0).then_some(next)
            });
            match step {
                Some(next) => t = next,
                None => return t,
            }
        }
        t
    }

    /// Adds point `point` (Bowyer–Watson): the triangles whose circles hold
    /// it are replaced by a fan round it. Returns one of the new triangles.
    fn insert(&mut self, point: usize, start: usize, mark: &mut Vec<usize>) -> Option<usize> {
        let p = self.at[point];
        let first = self.locate(p, start);
        let corners = self.triangles[first].corner;
        if corners.iter().any(|&c| self.at[c] == p) || orient_all(self, first, p).is_none() {
            return None;
        }
        let mut cavity = std::mem::take(&mut self.cavity);
        let mut edges = std::mem::take(&mut self.edges);
        cavity.clear();
        edges.clear();
        cavity.push(first);
        mark[first] = point;
        let mut i = 0;
        while i < cavity.len() {
            let inner = cavity[i];
            i += 1;
            let triangle = self.triangles[inner];
            for j in 0..3 {
                let outer = triangle.across[j];
                if outer != NONE && mark[outer] == point {
                    continue;
                }
                let holds = outer != NONE && {
                    let [a, b, c] = self.triangles[outer].corner;
                    incircle(self.at[a], self.at[b], self.at[c], p) > 0
                };
                if holds {
                    mark[outer] = point;
                    cavity.push(outer);
                } else {
                    let (a, b) = (triangle.corner[(j + 1) % 3], triangle.corner[(j + 2) % 3]);
                    edges.push((a, b, outer, inner));
                }
            }
        }
        // A star-shaped cavity of k triangles has k + 2 edges: its slots
        // and two new ones take the fan.
        let mut slots = cavity;
        while slots.len() < edges.len() {
            slots.push(self.triangles.len());
            self.triangles.push(Triangle {
                corner: [NONE; 3],
                across: [NONE; 3],
            });
            mark.push(NONE);
        }
        for (k, &(a, b, outer, _)) in edges.iter().enumerate() {
            let slot = slots[k];
            self.triangles[slot] = Triangle {
                corner: [a, b, point],
                across: [NONE, NONE, outer],
            };
            if outer != NONE {
                let other = &mut self.triangles[outer];
                let j = (0..3)
                    .find(|&j| other.corner[(j + 1) % 3] == b && other.corner[(j + 2) % 3] == a)?;
                other.across[j] = slot;
            }
        }
        for (k, &(a, b, _, _)) in edges.iter().enumerate() {
            // Across from `a` is the fan triangle that starts at `b`,
            // across from `b` the one that ends at `a`.
            let after = edges.iter().position(|e| e.0 == b)?;
            let before = edges.iter().position(|e| e.1 == a)?;
            let slot = slots[k];
            self.triangles[slot].across[0] = slots[after];
            self.triangles[slot].across[1] = slots[before];
        }
        let fan = slots[0];
        self.cavity = slots;
        self.edges = edges;
        Some(fan)
    }
}

/// Position of the cell `x`, `y` (each below 2¹⁶) along a Hilbert curve
/// through the 2¹⁶ by 2¹⁶ cells.
fn hilbert(mut x: u32, mut y: u32) -> u64 {
    let mut d = 0u64;
    let mut s = 1u32 << 15;
    while s > 0 {
        let rx = u32::from(x & s > 0);
        let ry = u32::from(y & s > 0);
        d += u64::from(s) * u64::from(s) * u64::from((3 * rx) ^ ry);
        // Rotate the quadrant so that the curve continues in it.
        if ry == 0 {
            if rx == 1 {
                x = 0xFFFF - x;
                y = 0xFFFF - y;
            }
            std::mem::swap(&mut x, &mut y);
        }
        s >>= 1;
    }
    d
}

/// Checks that `p` is not on the far side of any edge of triangle `t`.
fn orient_all(triangulation: &Triangulation, t: usize, p: [i64; 2]) -> Option<()> {
    let [a, b, c] = triangulation.triangles[t]
        .corner
        .map(|i| triangulation.at[i]);
    (orient(a, b, p) >= 0 && orient(b, c, p) >= 0 && orient(c, a, p) >= 0).then_some(())
}

/// Whether `a` lies inside the shape (even-odd rule).
fn point_inside(shape: &Shape, a: Point) -> bool {
    let mut inside = false;
    for contour in shape {
        for (i, &p) in contour.iter().enumerate() {
            let q = contour[(i + 1) % contour.len()];
            if (p[1] > a[1]) != (q[1] > a[1])
                && a[0] < p[0] + (a[1] - p[1]) / (q[1] - p[1]) * (q[0] - p[0])
            {
                inside = !inside;
            }
        }
    }
    inside
}

/// Which triangles lie inside the shape. A triangle with an edge on the
/// outline lies on the side of it that the material is on: to the left,
/// as outer contours run counter-clockwise and holes clockwise. The others
/// take the side of their neighbours across edges off the outline, inside
/// only if their centre lies inside the shape.
fn inside_triangles(shape: &Shape, samples: &Samples, triangulation: &Triangulation) -> Vec<bool> {
    const INSIDE: u8 = 1;
    const OUTSIDE: u8 = 2;
    let real = samples.at.len();
    let triangles = &triangulation.triangles;
    // Whether the edge from `a` to `b` runs along the outline (1), against
    // it (2), or neither (0).
    let along = |a: usize, b: usize| -> u8 {
        if a >= real || b >= real {
            0
        } else if samples.next[a] == b {
            INSIDE
        } else if samples.next[b] == a {
            OUTSIDE
        } else {
            0
        }
    };
    let edge = |t: &Triangle, j: usize| (t.corner[(j + 1) % 3], t.corner[(j + 2) % 3]);
    // The side of triangle `t` by where its own centre lies.
    let checked = |t: usize| {
        let [a, b, c] = triangles[t].corner.map(|i| triangulation.at[i]);
        let centroid = [
            (a[0] + b[0] + c[0]) as f64 / 3.0 * GRID,
            (a[1] + b[1] + c[1]) as f64 / 3.0 * GRID,
        ];
        if point_inside(shape, centroid) {
            INSIDE
        } else {
            OUTSIDE
        }
    };
    let mut side = vec![0u8; triangles.len()];
    let mut queue = Vec::new();
    for (t, triangle) in triangles.iter().enumerate() {
        side[t] = if triangle.corner.iter().any(|&c| c >= real) {
            OUTSIDE
        } else {
            let votes = (0..3).fold(0u8, |votes, j| {
                let (a, b) = edge(triangle, j);
                votes | along(a, b)
            });
            match votes {
                0 => continue,
                INSIDE | OUTSIDE => votes,
                // Edges along and against the outline: only where the
                // samples are too sparse for the outline to be edges of
                // the triangulation.
                _ => checked(t),
            }
        };
        queue.push(t);
    }
    let mut i = 0;
    while i < queue.len() {
        let t = queue[i];
        i += 1;
        for j in 0..3 {
            let other = triangles[t].across[j];
            let (a, b) = edge(&triangles[t], j);
            if other != NONE && side[other] == 0 && along(a, b) == 0 {
                // Inside spreads only where checked: where the outline is
                // not all edges of the triangulation, it would leak out.
                side[other] = if side[t] == INSIDE {
                    checked(other)
                } else {
                    OUTSIDE
                };
                queue.push(other);
            }
        }
    }
    side.into_iter().map(|s| s == INSIDE).collect()
}

/// Edges of a shape in horizontal bands, for testing whether points lie
/// inside it.
struct Bands {
    edges: Vec<(Point, Point)>,
    bands: Vec<Vec<usize>>,
    low: f64,
    height: f64,
}

impl Bands {
    fn new(shape: &Shape) -> Self {
        let edges: Vec<(Point, Point)> = shape
            .iter()
            .flat_map(|c| (0..c.len()).map(move |i| (c[i], c[(i + 1) % c.len()])))
            .collect();
        let (low, high) = edges
            .iter()
            .fold((f64::INFINITY, f64::NEG_INFINITY), |r, e| {
                (r.0.min(e.0[1]), r.1.max(e.0[1]))
            });
        let count = (edges.len() / 4).clamp(1, 4096);
        let height = ((high - low) / count as f64).max(GRID);
        let mut bands = vec![Vec::new(); count];
        for (i, (p, q)) in edges.iter().enumerate() {
            let from = ((p[1].min(q[1]) - low) / height) as usize;
            let to = ((p[1].max(q[1]) - low) / height) as usize;
            for band in bands
                .iter_mut()
                .take(to.min(count - 1) + 1)
                .skip(from.min(count - 1))
            {
                band.push(i);
            }
        }
        Self {
            edges,
            bands,
            low,
            height,
        }
    }

    /// Whether `a` lies inside the shape (even-odd rule).
    fn inside(&self, a: Point) -> bool {
        if a[1] < self.low {
            return false;
        }
        let band = ((a[1] - self.low) / self.height) as usize;
        let Some(band) = self.bands.get(band) else {
            return false;
        };
        let mut inside = false;
        for &i in band {
            let (p, q) = self.edges[i];
            if (p[1] > a[1]) != (q[1] > a[1])
                && a[0] < p[0] + (a[1] - p[1]) / (q[1] - p[1]) * (q[0] - p[0])
            {
                inside = !inside;
            }
        }
        inside
    }
}

/// Distance from `p` to the segment from `a` to `b`.
fn segment_distance(p: Point, a: Point, b: Point) -> f64 {
    let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
    let length2 = dx * dx + dy * dy;
    if length2 == 0.0 {
        return polygon::distance(p, a);
    }
    let t = (((p[0] - a[0]) * dx + (p[1] - a[1]) * dy) / length2).clamp(0.0, 1.0);
    polygon::distance(p, [a[0] + t * dx, a[1] + t * dy])
}

/// The axis as a graph: a node per triangle inside the shape, at the
/// centre of its circle, with its distance to the outline, joined to the
/// nodes of the triangles beside it.
struct Graph {
    at: Vec<Point>,
    radius: Vec<f64>,
    next: Vec<Vec<usize>>,
}

impl Graph {
    fn new(shape: &Shape, samples: &Samples, triangulation: &Triangulation, spacing: f64) -> Self {
        let mm = |p: [i64; 2]| [p[0] as f64 * GRID, p[1] as f64 * GRID];
        let inside = inside_triangles(shape, samples, triangulation);
        let bands = Bands::new(shape);
        let mut node = vec![NONE; triangulation.triangles.len()];
        let mut graph = Self {
            at: Vec::new(),
            radius: Vec::new(),
            next: Vec::new(),
        };
        for (t, triangle) in triangulation.triangles.iter().enumerate() {
            if !inside[t] {
                continue;
            }
            let [a, b, c] = triangle.corner.map(|i| triangulation.at[i]);
            // Centre of the circle, relative to `a` in grid units.
            let (bx, by) = (i128::from(b[0] - a[0]), i128::from(b[1] - a[1]));
            let (cx, cy) = (i128::from(c[0] - a[0]), i128::from(c[1] - a[1]));
            let d = (2 * (bx * cy - by * cx)) as f64;
            let (bl, cl) = (bx * bx + by * by, cx * cx + cy * cy);
            let ux = (cy * bl - by * cl) as f64 / d;
            let uy = (bx * cl - cx * bl) as f64 / d;
            let centre = [(a[0] as f64 + ux) * GRID, (a[1] as f64 + uy) * GRID];
            // Where the corner across an edge on the outline is not acute,
            // the centre lies on or beyond that edge; where the triangle is
            // nearly flat (in a sliver narrower than the samples are
            // apart), far away. There the triangle's own centre takes its
            // place.
            let blunt = (0..3).any(|j| {
                let (p, q, r) = (
                    triangle.corner[j],
                    triangle.corner[(j + 1) % 3],
                    triangle.corner[(j + 2) % 3],
                );
                let [p, q2, r2] = [p, q, r].map(|i| triangulation.at[i]);
                samples.next[q] == r
                    && (q2[0] - p[0]) * (r2[0] - p[0]) + (q2[1] - p[1]) * (r2[1] - p[1]) <= 0
            });
            let corners = [a, b, c].map(|p| [p[0] as f64 * GRID, p[1] as f64 * GRID]);
            let centroid = [
                (a[0] + b[0] + c[0]) as f64 / 3.0 * GRID,
                (a[1] + b[1] + c[1]) as f64 / 3.0 * GRID,
            ];
            let longest = (0..3)
                .map(|j| polygon::distance(corners[j], corners[(j + 1) % 3]))
                .fold(0.0, f64::max);
            let centre = if blunt || polygon::distance(centre, centroid) > longest {
                centroid
            } else {
                centre
            };
            // Where the outline doubles back on itself or the samples miss
            // a sliver, the centre may still lie outside.
            if !bands.inside(centre) {
                continue;
            }
            // The circle holds no sample, so the outline comes nearest on
            // an edge at one of the corners.
            let radius = triangle
                .corner
                .iter()
                .flat_map(|&v| {
                    let p = mm(samples.at[v]);
                    [
                        segment_distance(centre, mm(samples.at[samples.prev[v]]), p),
                        segment_distance(centre, p, mm(samples.at[samples.next[v]])),
                    ]
                })
                .fold(f64::INFINITY, f64::min);
            node[t] = graph.at.len();
            graph.at.push(centre);
            graph.radius.push(radius);
            graph.next.push(Vec::new());
        }
        for (t, triangle) in triangulation.triangles.iter().enumerate() {
            if node[t] == NONE {
                continue;
            }
            for j in 0..3 {
                let other = triangle.across[j];
                let (a, b) = (triangle.corner[(j + 1) % 3], triangle.corner[(j + 2) % 3]);
                // Never across the outline.
                let outline = samples.next[a] == b || samples.next[b] == a;
                if other != NONE && other > t && node[other] != NONE && !outline {
                    let (i, k) = (node[t], node[other]);
                    // The circles of neighbouring triangles meet at their
                    // shared edge; centres farther apart are not neighbours
                    // on the axis.
                    let reach = graph.radius[i] + graph.radius[k] + spacing;
                    if polygon::distance(graph.at[i], graph.at[k]) > reach {
                        continue;
                    }
                    graph.next[i].push(k);
                    graph.next[k].push(i);
                }
            }
        }
        graph
    }

    /// Takes node `i` out of the graph.
    fn remove(&mut self, i: usize) {
        for k in std::mem::take(&mut self.next[i]) {
            self.next[k].retain(|&j| j != i);
        }
    }

    /// Walks from `from` over `first` and on through nodes with two
    /// neighbours that `stop` lets pass: the nodes passed (`from` first),
    /// the node where it stops and the length of the way.
    fn branch(
        &self,
        from: usize,
        first: usize,
        stop: impl Fn(usize) -> bool,
    ) -> (Vec<usize>, usize, f64) {
        let mut path = vec![from];
        let (mut prev, mut here) = (from, first);
        let mut length = polygon::distance(self.at[from], self.at[first]);
        while self.next[here].len() == 2 && here != from && !stop(here) {
            let step = if self.next[here][0] == prev {
                self.next[here][1]
            } else {
                self.next[here][0]
            };
            path.push(here);
            length += polygon::distance(self.at[here], self.at[step]);
            (prev, here) = (here, step);
        }
        (path, here, length)
    }

    /// Prunes spurs: branches from a free end to a fork that reach less
    /// than `min_length` beyond the circle at the fork, all of a round at
    /// once and round after round. A fork keeps at least one branch. A
    /// fork left with two branches still ends the branches of the next
    /// round, so that a spur that branched itself goes as well; it loses
    /// one of them only if the other is no spur.
    fn prune(&mut self, min_length: f64) {
        let fork: Vec<bool> = self.next.iter().map(|n| n.len() >= 3).collect();
        loop {
            let mut spurs: BTreeMap<usize, Vec<(f64, Vec<usize>)>> = BTreeMap::new();
            for leaf in 0..self.at.len() {
                if self.next[leaf].len() != 1 {
                    continue;
                }
                let (path, end, length) = self.branch(leaf, self.next[leaf][0], |i| fork[i]);
                if self.next[end].len() < 2 {
                    // A single line from end to end.
                    continue;
                }
                let reach = length - (self.radius[end] - self.radius[leaf]);
                if reach < min_length {
                    spurs.entry(end).or_default().push((reach, path));
                }
            }
            let mut pruned = false;
            for (end, mut doomed) in spurs {
                let degree = self.next[end].len();
                if doomed.len() == degree {
                    if degree == 2 {
                        // A short line through a former fork.
                        continue;
                    }
                    let longest = (0..doomed.len())
                        .reduce(|best, k| {
                            if doomed[k].0 > doomed[best].0 {
                                k
                            } else {
                                best
                            }
                        })
                        .unwrap_or(0);
                    doomed.remove(longest);
                }
                for (_, path) in doomed {
                    for i in path {
                        self.remove(i);
                        pruned = true;
                    }
                }
            }
            if !pruned {
                return;
            }
        }
    }

    /// Joins forks less than the larger of their radii apart into one,
    /// at the fork with the largest circle. Returns the node that stands
    /// for each node.
    fn contract(&self) -> Vec<usize> {
        let n = self.at.len();
        let mut parent: Vec<usize> = (0..n).collect();
        fn root(parent: &mut [usize], mut i: usize) -> usize {
            while parent[i] != i {
                parent[i] = parent[parent[i]];
                i = parent[i];
            }
            i
        }
        for fork in (0..n).filter(|&i| self.next[i].len() >= 3) {
            for &first in &self.next[fork] {
                let (path, end, length) = self.branch(fork, first, |_| false);
                if self.next[end].len() >= 3 && length <= self.radius[fork].max(self.radius[end]) {
                    for i in path.into_iter().chain([end]) {
                        let (a, b) = (root(&mut parent, i), root(&mut parent, fork));
                        parent[a.max(b)] = a.min(b);
                    }
                }
            }
        }
        // The fork with the largest circle stands for its cluster.
        let mut best: Vec<usize> = vec![NONE; n];
        for i in 0..n {
            let r = root(&mut parent, i);
            let better = best[r] == NONE
                || (self.next[i].len() >= 3
                    && (self.next[best[r]].len() < 3 || self.radius[i] > self.radius[best[r]]));
            if better {
                best[r] = i;
            }
        }
        (0..n).map(|i| best[root(&mut parent, i)]).collect()
    }

    /// The lines of the axis, between forks and free ends, and the closed
    /// loops; see [`medial_axis`].
    fn lines(
        &self,
        rep: &[usize],
        shape: &Shape,
        min_radius: f64,
        min_length: f64,
    ) -> Vec<AxisLine> {
        let n = self.at.len();
        let mut edges: Vec<(usize, usize)> = Vec::new();
        let mut incident: Vec<Vec<usize>> = vec![Vec::new(); n];
        for i in 0..n {
            for &k in &self.next[i] {
                let (a, b) = (rep[i], rep[k]);
                if i < k && a != b {
                    incident[a].push(edges.len());
                    incident[b].push(edges.len());
                    edges.push((a, b));
                }
            }
        }
        let other = |e: usize, from: usize| {
            if edges[e].0 == from {
                edges[e].1
            } else {
                edges[e].0
            }
        };
        let mut used = vec![false; edges.len()];
        let mut chains: Vec<(Vec<usize>, bool)> = Vec::new();
        for start in (0..n).filter(|&i| !incident[i].is_empty() && incident[i].len() != 2) {
            for &first in &incident[start] {
                if used[first] {
                    continue;
                }
                let (mut nodes, mut here, mut edge) = (vec![start], start, first);
                loop {
                    used[edge] = true;
                    here = other(edge, here);
                    nodes.push(here);
                    if incident[here].len() != 2 {
                        break;
                    }
                    edge = if incident[here][0] == edge {
                        incident[here][1]
                    } else {
                        incident[here][0]
                    };
                }
                chains.push((nodes, false));
            }
        }
        for first in 0..edges.len() {
            if used[first] {
                continue;
            }
            let start = edges[first].0;
            let (mut nodes, mut here, mut edge) = (vec![start], start, first);
            loop {
                used[edge] = true;
                here = other(edge, here);
                if here == start {
                    break;
                }
                nodes.push(here);
                edge = if incident[here][0] == edge {
                    incident[here][1]
                } else {
                    incident[here][0]
                };
            }
            chains.push((nodes, true));
        }

        let shapes = std::slice::from_ref(shape);
        let mut lines = Vec::new();
        for (nodes, closed) in chains {
            let mut points: Vec<Point> = Vec::new();
            let mut radii = Vec::new();
            for &i in &nodes {
                if points.last() != Some(&self.at[i]) {
                    points.push(self.at[i]);
                    radii.push(self.radius[i]);
                }
            }
            let (first, last) = (nodes[0], nodes[nodes.len() - 1]);
            if closed {
                if points.len() > 1 && points[0] == points[points.len() - 1] {
                    points.pop();
                    radii.pop();
                }
                if points.len() < 3 {
                    continue;
                }
                cut(
                    points, radii, true, [false; 2], min_radius, min_length, &mut lines,
                );
                continue;
            }
            if points.len() < 2 {
                continue;
            }
            // Free ends run on towards the end of the region.
            for end in [true, false] {
                if incident[if end { last } else { first }].len() != 1 {
                    continue;
                }
                if !end {
                    points.reverse();
                    radii.reverse();
                }
                extend(&mut points, &mut radii, shapes, min_radius);
                if !end {
                    points.reverse();
                    radii.reverse();
                }
            }
            let forks = [incident[first].len() >= 3, incident[last].len() >= 3];
            if first == last && line_length(&points) < min_length {
                // A little loop at a fork.
                continue;
            }
            cut(
                points, radii, false, forks, min_radius, min_length, &mut lines,
            );
        }
        lines
    }
}

/// Length of an open line.
fn line_length(points: &[Point]) -> f64 {
    points
        .windows(2)
        .map(|w| polygon::distance(w[0], w[1]))
        .sum()
}

/// Runs the free end of a line (its last point) on by its radius less
/// `min_radius`, in the direction of the last stretch of about that
/// radius, as long as it stays inside the shapes.
fn extend(points: &mut Vec<Point>, radii: &mut Vec<f64>, shapes: &[Shape], min_radius: f64) {
    let (end, radius) = (points[points.len() - 1], radii[radii.len() - 1]);
    let reach = radius - min_radius;
    if reach <= 0.0 {
        return;
    }
    let mut from = points[0];
    let mut length = 0.0;
    for pair in points.windows(2).rev() {
        length += polygon::distance(pair[0], pair[1]);
        from = pair[0];
        if length >= radius {
            break;
        }
    }
    let d = polygon::distance(from, end);
    if d <= 0.0 {
        return;
    }
    let to = [
        end[0] + (end[0] - from[0]) / d * reach,
        end[1] + (end[1] - from[1]) / d * reach,
    ];
    if polygon::segment_inside(shapes, end, to) {
        points.push(to);
        radii.push(radius);
    }
}

/// Splits a line where it comes nearer than `min_radius` to the outline
/// and adds the parts to `lines`, leaving out parts shorter than
/// `min_length` that end at no fork (`forks` says whether the first and
/// the last point of an open line are forks).
fn cut(
    mut points: Vec<Point>,
    mut radii: Vec<f64>,
    closed: bool,
    forks: [bool; 2],
    min_radius: f64,
    min_length: f64,
    lines: &mut Vec<AxisLine>,
) {
    let mut forks = forks;
    if closed {
        let Some(low) = radii.iter().position(|&r| r < min_radius) else {
            lines.push(AxisLine {
                points,
                radii,
                closed: true,
            });
            return;
        };
        // Open the loop where it is too narrow.
        points.rotate_left(low);
        radii.rotate_left(low);
        points.push(points[0]);
        radii.push(radii[0]);
        forks = [false; 2];
    }
    let n = points.len();
    let mut part: (Vec<Point>, Vec<f64>, bool) = (Vec::new(), Vec::new(), forks[0]);
    let mut finish = |part: &mut (Vec<Point>, Vec<f64>, bool), fork_end: bool| {
        let (points, radii, fork_start) = std::mem::take(part);
        let free = !fork_start && !fork_end;
        if points.len() >= 2 && !(free && line_length(&points) < min_length) {
            lines.push(AxisLine {
                points,
                radii,
                closed: false,
            });
        }
    };
    for i in 0..n {
        let (p, r) = (points[i], radii[i]);
        if i > 0 {
            let (q, s) = (points[i - 1], radii[i - 1]);
            // Where the line crosses `min_radius` between two points.
            if (s >= min_radius) != (r >= min_radius) {
                let t = (s - min_radius) / (s - r);
                let x = [q[0] + t * (p[0] - q[0]), q[1] + t * (p[1] - q[1])];
                part.0.push(x);
                part.1.push(min_radius);
                if r < min_radius {
                    finish(&mut part, false);
                }
            }
        }
        if r >= min_radius {
            part.0.push(p);
            part.1.push(r);
        }
    }
    finish(&mut part, forks[1]);
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    const WIDTH: f64 = 0.45;

    /// A rectangle `width` wide round the segment from `a` to `b`.
    fn strip(a: Point, b: Point, width: f64) -> Vec<Point> {
        let d = polygon::distance(a, b);
        let (ux, uy) = ((b[0] - a[0]) / d, (b[1] - a[1]) / d);
        let (nx, ny) = (-uy * width / 2.0, ux * width / 2.0);
        vec![
            [a[0] - nx, a[1] - ny],
            [b[0] - nx, b[1] - ny],
            [b[0] + nx, b[1] + ny],
            [a[0] + nx, a[1] + ny],
        ]
    }

    fn shape(strips: &[Vec<Point>]) -> Shape {
        let mut shapes = Vec::new();
        for strip in strips {
            shapes = polygon::union(&shapes, &polygon::from_loops(std::slice::from_ref(strip)));
        }
        assert_eq!(shapes.len(), 1);
        shapes.remove(0)
    }

    fn axis(shape: &Shape) -> Vec<AxisLine> {
        medial_axis(shape, 0.25 * WIDTH, 0.25 * WIDTH, WIDTH)
    }

    /// The points where three or more lines end.
    fn forks(lines: &[AxisLine]) -> Vec<Point> {
        let ends: Vec<Point> = lines
            .iter()
            .flat_map(|l| [l.points[0], l.points[l.points.len() - 1]])
            .collect();
        let mut forks: Vec<Point> = ends
            .iter()
            .filter(|p| ends.iter().filter(|q| q == p).count() >= 3)
            .copied()
            .collect();
        forks.dedup();
        forks
    }

    /// Area the lines cover at twice their radius, against the shape's.
    fn material(lines: &[AxisLine], shape: &Shape) -> f64 {
        let deposit: f64 = lines
            .iter()
            .map(|l| {
                let mut sum = 0.0;
                let n = l.points.len();
                let segments = if l.closed { n } else { n - 1 };
                for i in 0..segments {
                    let j = (i + 1) % n;
                    sum += polygon::distance(l.points[i], l.points[j]) * (l.radii[i] + l.radii[j]);
                }
                sum
            })
            .sum();
        deposit / polygon::area(std::slice::from_ref(shape))
    }

    /// Checks that `shape` gives `arms` lines that all start or end at one
    /// fork near `centre`.
    fn branched(shape: &Shape, arms: usize, centre: Point) -> Vec<AxisLine> {
        let lines = axis(shape);
        assert_eq!(lines.len(), arms, "{lines:?}");
        let forks = forks(&lines);
        let [fork] = forks.as_slice() else {
            panic!("forks {forks:?}");
        };
        assert!(polygon::distance(*fork, centre) < 0.2 * WIDTH, "{fork:?}");
        for line in &lines {
            assert!(!line.closed);
            assert!(line.points[0] == *fork || line.points[line.points.len() - 1] == *fork);
        }
        lines
    }

    #[test]
    fn strip_gives_one_line_along_its_middle() {
        let shape = shape(&[strip([0.0, 0.0], [20.0, 0.0], 0.3)]);
        let lines = axis(&shape);
        let [line] = lines.as_slice() else {
            panic!("{lines:?}");
        };
        assert!(!line.closed);
        assert!(line.points.iter().all(|p| p[1].abs() < 1e-3), "{line:?}");
        assert!(line.radii.iter().all(|r| (r - 0.15).abs() < 0.01));
        assert!(line_length(&line.points) > 19.7);
        let ratio = material(&lines, &shape);
        assert!((ratio - 1.0).abs() < 0.02, "{ratio}");
    }

    #[test]
    fn y_t_and_x_branch_once() {
        let w = 0.6;
        let s = std::f64::consts::FRAC_1_SQRT_2 * 8.0;
        let y = shape(&[
            strip([0.0, 0.0], [0.0, -8.0], w),
            strip([0.0, 0.0], [s, s], w),
            strip([0.0, 0.0], [-s, s], w),
        ]);
        let t = shape(&[
            strip([-8.0, 0.0], [8.0, 0.0], w),
            strip([0.0, 0.0], [0.0, -8.0], w),
        ]);
        let x = shape(&[
            strip([-8.0, 0.0], [8.0, 0.0], w),
            strip([0.0, -8.0], [0.0, 8.0], w),
        ]);
        for (shape, arms) in [(y, 3), (t, 3), (x, 4)] {
            let lines = branched(&shape, arms, [0.0, 0.0]);
            for line in &lines {
                assert!(line_length(&line.points) > 7.0, "{line:?}");
            }
            let ratio = material(&lines, &shape);
            assert!((ratio - 1.0).abs() < 0.03, "{ratio}");
        }
    }

    #[test]
    fn arms_keep_their_own_width() {
        // A T whose stem is wider than its bar.
        let t = shape(&[
            strip([-8.0, 0.0], [8.0, 0.0], 0.4),
            strip([0.0, 0.0], [0.0, -8.0], 0.8),
        ]);
        let lines = branched(&t, 3, [0.0, -0.2]);
        for line in &lines {
            let middle = line.points.len() / 2;
            let (p, r) = (line.points[middle], line.radii[middle]);
            let expected = if p[0].abs() < 0.01 { 0.4 } else { 0.2 };
            assert!((r - expected).abs() < 0.01, "{p:?} {r}");
        }
    }

    #[test]
    fn ring_gives_a_closed_line() {
        let outer = polygon::from_loops(&[crate::primitives::regular_polygon(10.0, 96)]);
        let inner = polygon::from_loops(&[crate::primitives::regular_polygon(9.6, 96)]);
        let ring = polygon::difference(&outer, &inner).remove(0);
        let lines = axis(&ring);
        let [line] = lines.as_slice() else {
            panic!("{} lines", lines.len());
        };
        assert!(line.closed);
        let ratio = material(&lines, &ring);
        assert!((ratio - 1.0).abs() < 0.02, "{ratio}");
    }

    #[test]
    fn same_axis_anywhere_on_the_bed() {
        let t = |dx: f64| {
            shape(&[
                strip([dx - 8.0, 0.0], [dx + 8.0, 0.0], 0.6),
                strip([dx, 0.0], [dx, -8.0], 0.6),
            ])
        };
        let (a, b) = (axis(&t(0.0)), axis(&t(100.0)));
        assert_eq!(a.len(), b.len());
        for (a, b) in a.iter().zip(&b) {
            assert_eq!(a.points.len(), b.points.len());
            for (p, q) in a.points.iter().zip(&b.points) {
                assert!((q[0] - p[0] - 100.0).abs() < 1e-9 && (q[1] - p[1]).abs() < 1e-9);
            }
        }
    }
}
