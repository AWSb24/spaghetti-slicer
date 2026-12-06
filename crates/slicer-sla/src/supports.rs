//! Raft and supports, built directly as polygons in every layer instead of
//! as a mesh.
//!
//! Support points lie on a square grid of `support_spacing` under every
//! triangle that faces down more steeply than `support_overhang_angle`
//! allows, plus every vertex that is a local minimum of the mesh (no
//! neighbour lower). Each point gets a support straight down to the raft: a
//! cone from `support_tip_diameter` at the model to `support_pillar_diameter`
//! over `support_tip_length`, then a cylinder. Where the model lies below a
//! point and `support_on_build_plate_only` is off, the support stands on the
//! model instead, on a foot that is the same cone upside down. Neighbouring
//! pillars that are tall enough are tied together by crossed diagonal braces
//! at 45 degrees. Inside a hollowed model, whose cavities are cut from the
//! layers and not from the mesh, the ceilings of the cavities are found
//! from the layers (see [`Structures::cavity_pillars`]) and get supports
//! standing on the cavity's floor. Own design along the lines of the usual
//! resin supports.

// ponytail: with `support_on_build_plate_only` (the default) a support whose
// way down is blocked by the model is dropped, so overhangs above other
// parts of the model stay unsupported. Small
// overhang islands between grid points are only caught when they contain a
// local minimum. Pillars are not checked against walls next to them except
// at four points around their edge.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use slicer_core::polygon::{
    convex_hull, difference, distance, from_oriented_loops, intersection, offset, sin_cos_degrees,
    union,
};
use slicer_core::{Contour, Mesh, Point, Shapes};

use crate::{SlaSettings, disc, unit_circle};

/// Corners of the polygon standing in for the round cross-section of a
/// support.
const SEGMENTS: usize = 16;

/// A support from the raft (or from `foot` on the model) up to `top`, where
/// it touches the model.
struct Pillar {
    at: Point,
    top: f64,
    /// Height of the model surface the support stands on; `None` when it
    /// stands on the raft or the build plate.
    foot: Option<f64>,
}

/// A diagonal strut from `from` at height `bottom` to `to` at `top`.
struct Brace {
    from: Point,
    to: Point,
    bottom: f64,
    top: f64,
}

/// Raft, pillars and braces of a print.
pub(crate) struct Structures {
    raft: Shapes,
    pillars: Vec<Pillar>,
    braces: Vec<Brace>,
    unit: Vec<Point>,
    layer_height: f64,
    raft_top: f64,
    tip_radius: f64,
    tip_length: f64,
    pillar_radius: f64,
}

impl Structures {
    /// Finds the support points of `mesh` (already placed on the screen and
    /// raised) and lays out raft, pillars and braces. `slices` are the
    /// model's layers; `drains` the centres and radii of the drain holes,
    /// which supports keep clear of.
    pub(crate) fn build(
        mesh: &Mesh,
        (slices, solid): (&[Shapes], Option<&[Shapes]>),
        settings: &SlaSettings,
        drains: &[(Point, f64)],
    ) -> Self {
        let mut structures = Structures {
            raft: Vec::new(),
            pillars: Vec::new(),
            braces: Vec::new(),
            unit: unit_circle(SEGMENTS),
            layer_height: settings.layer_height,
            raft_top: settings.raft_thickness,
            tip_radius: settings.support_tip_diameter / 2.0,
            tip_length: settings.support_tip_length,
            pillar_radius: settings.support_pillar_diameter / 2.0,
        };
        if settings.supports {
            let surface = Surface::new(mesh, settings.support_spacing);
            structures.pillars = structures.pillars(&surface, settings, drains);
            structures.braces = structures.braces(&surface, settings);
            if let Some(solid) = solid {
                let inside = structures.cavity_pillars(slices, solid, settings, drains);
                structures.pillars.extend(inside);
            }
        }
        if settings.raft_thickness > 0.0 {
            // Under every pillar and under the model's lowest layer.
            let r = structures.pillar_radius;
            let mut points: Vec<Point> = structures
                .pillars
                .iter()
                .filter(|p| p.foot.is_none())
                .flat_map(|p| disc(&structures.unit, p.at, r))
                .collect();
            if let Some(lowest) = slices.iter().find(|s| !s.is_empty()) {
                points.extend(lowest.iter().flat_map(|shape| shape[0].iter().copied()));
            }
            let hull = convex_hull(&points);
            if hull.len() >= 3 {
                structures.raft = offset(&vec![vec![hull]], r);
            }
        }
        structures
    }

    /// Points that need support and have a free way down to the raft, or to
    /// the model below them when supports may stand on it.
    fn pillars(
        &self,
        surface: &Surface,
        settings: &SlaSettings,
        drains: &[(Point, f64)],
    ) -> Vec<Pillar> {
        let mesh = surface.mesh;
        let spacing = settings.support_spacing;
        let (steep, _) = sin_cos_degrees(settings.support_overhang_angle);
        // Keyed by grid cell: one point per cell and surface, the lowest of
        // those less than a layer apart. Points above the lowest one can
        // only stand on the model, since that one's surface lies below.
        let layer = self.layer_height;
        let mut points: BTreeMap<(i64, i64), Vec<[f64; 3]>> = BTreeMap::new();
        let mut lowest_neighbour = vec![f64::INFINITY; mesh.vertices.len()];
        for (t, tri) in mesh.triangles.iter().enumerate() {
            for k in 0..3 {
                let others =
                    [tri[(k + 1) % 3], tri[(k + 2) % 3]].map(|i| mesh.vertices[i as usize][2]);
                let slot = &mut lowest_neighbour[tri[k] as usize];
                *slot = slot.min(others[0]).min(others[1]);
            }
            let [a, b, c] = tri.map(|i| mesh.vertices[i as usize]);
            let (u, v) = (sub(b, a), sub(c, a));
            let normal = [
                u[1] * v[2] - u[2] * v[1],
                u[2] * v[0] - u[0] * v[2],
                u[0] * v[1] - u[1] * v[0],
            ];
            let length =
                (normal[0] * normal[0] + normal[1] * normal[1] + normal[2] * normal[2]).sqrt();
            // Facing down at more than the angle from the vertical.
            if -normal[2] <= steep * length {
                continue;
            }
            let (low, high) = bounds(&[a, b, c]);
            let cells =
                |lo: f64, hi: f64| (lo / spacing).ceil() as i64..=(hi / spacing).floor() as i64;
            for i in cells(low[0], high[0]) {
                for j in cells(low[1], high[1]) {
                    let (x, y) = (i as f64 * spacing, j as f64 * spacing);
                    if let Some(z) = surface.z_at(t, x, y) {
                        let cell = points.entry((i, j)).or_default();
                        match cell.iter_mut().find(|p| (p[2] - z).abs() < layer) {
                            Some(point) if z < point[2] => *point = [x, y, z],
                            Some(_) => {}
                            None => cell.push([x, y, z]),
                        }
                    }
                }
            }
        }
        for (vertex, &lowest) in mesh.vertices.iter().zip(&lowest_neighbour) {
            if lowest.is_finite() && lowest >= vertex[2] {
                let key = (
                    (vertex[0] / spacing).round() as i64,
                    (vertex[1] / spacing).round() as i64,
                );
                let cell = points.entry(key).or_default();
                let free = if settings.support_on_build_plate_only {
                    cell.is_empty()
                } else {
                    cell.iter().all(|p| (p[2] - vertex[2]).abs() >= layer)
                };
                if free {
                    cell.push(*vertex);
                }
            }
        }

        let r = self.pillar_radius;
        let edges = [[r, 0.0], [-r, 0.0], [0.0, r], [0.0, -r]];
        points
            .into_values()
            .flatten()
            .filter_map(|[x, y, z]| {
                if z - self.raft_top < self.layer_height
                    || drains
                        .iter()
                        .any(|&(d, drain_radius)| distance(d, [x, y]) < drain_radius + r)
                {
                    return None;
                }
                if !surface.below(x, y, z - self.layer_height)
                    && edges
                        .iter()
                        .all(|d| !surface.below(x + d[0], y + d[1], z - self.tip_length))
                {
                    return Some(Pillar {
                        at: [x, y],
                        top: z,
                        foot: None,
                    });
                }
                if settings.support_on_build_plate_only {
                    return None;
                }
                // Stand on the highest surface below, which must face up
                // (else the point lies inside the model). The model must
                // leave room for at least two layers of support, and around
                // the pillar's edge nothing may stick up higher than the
                // foot's cone.
                let foot = surface.floor_below(x, y, z - self.layer_height)?;
                let clear = z - foot >= 2.0 * self.layer_height
                    && edges.iter().all(|d| {
                        surface
                            .highest_below(x + d[0], y + d[1], z - self.tip_length)
                            .is_none_or(|h| h <= foot + self.tip_length)
                    });
                clear.then_some(Pillar {
                    at: [x, y],
                    top: z,
                    foot: Some(foot),
                })
            })
            .collect()
    }

    /// Height where the straight part of a pillar begins.
    fn base(&self, pillar: &Pillar) -> f64 {
        pillar
            .foot
            .map_or(self.raft_top, |foot| foot + self.tip_length)
    }

    /// Crossed braces between every pillar and its nearest neighbour when
    /// both are tall enough and nothing of the model is in between.
    fn braces(&self, surface: &Surface, settings: &SlaSettings) -> Vec<Brace> {
        let mut braces = Vec::new();
        if settings.support_brace_height <= 0.0 {
            return braces;
        }
        let mut pairs = BTreeSet::new();
        for (i, a) in self.pillars.iter().enumerate() {
            let nearest = self
                .pillars
                .iter()
                .enumerate()
                .filter(|&(j, _)| j != i)
                .map(|(j, b)| (distance(a.at, b.at), j))
                .min_by(|x, y| x.0.total_cmp(&y.0).then(x.1.cmp(&y.1)));
            if let Some((d, j)) = nearest
                && d > 0.0
                && d <= 2.0 * settings.support_spacing
            {
                pairs.insert((i.min(j), i.max(j)));
            }
        }
        for (i, j) in pairs {
            let (a, b) = (&self.pillars[i], &self.pillars[j]);
            let top = a.top.min(b.top) - self.tip_length;
            let base = self.base(a).max(self.base(b));
            // Between two pillars on the raft nothing of the model may lie
            // below the braces; next to a pillar standing on the model, the
            // model may lie below the lowest brace.
            let floor = if a.foot.is_none() && b.foot.is_none() {
                f64::NEG_INFINITY
            } else {
                base
            };
            let rise = distance(a.at, b.at);
            let lerp = |t: f64| {
                [
                    a.at[0] + t * (b.at[0] - a.at[0]),
                    a.at[1] + t * (b.at[1] - a.at[1]),
                ]
            };
            if top - base < settings.support_brace_height
                || [0.25, 0.5, 0.75].iter().any(|&t| {
                    let p = lerp(t);
                    surface
                        .highest_below(p[0], p[1], top)
                        .is_some_and(|h| h > floor)
                })
            {
                continue;
            }
            let mut z = base;
            while z + rise <= top {
                for (from, to) in [(a.at, b.at), (b.at, a.at)] {
                    braces.push(Brace {
                        from,
                        to,
                        bottom: z,
                        top: z + rise,
                    });
                }
                z += rise;
            }
        }
        braces
    }

    /// Supports under the ceilings of the cavities of a hollowed model:
    /// `slices` are its hollowed layers, `solid` the layers before
    /// hollowing. Where a layer covers more of a cavity than the one below
    /// reaches out at `support_overhang_angle` (a layer height times its
    /// cotangent), a pillar stands at every point of a `support_spacing`
    /// grid in that part, from the cavity's floor up to the ceiling, with a
    /// foot on the floor. Points closer than a pillar radius to a drain
    /// hole and ceilings less than two layers above the floor get none.
    fn cavity_pillars(
        &self,
        slices: &[Shapes],
        solid: &[Shapes],
        settings: &SlaSettings,
        drains: &[(Point, f64)],
    ) -> Vec<Pillar> {
        let layer = self.layer_height;
        let spacing = settings.support_spacing;
        let (sin, cos) = sin_cos_degrees(settings.support_overhang_angle);
        let reach = if sin > 0.0 { layer * cos / sin } else { 0.0 };
        let mut pillars = Vec::new();
        for i in 0..slices.len().saturating_sub(1) {
            let cavity = difference(&solid[i], &slices[i]);
            if cavity.is_empty() {
                continue;
            }
            let hanging = intersection(
                &difference(&slices[i + 1], &offset(&slices[i], reach)),
                &cavity,
            );
            let Some((low, high)) = extent(&hanging) else {
                continue;
            };
            let first = [
                (low[0] / spacing).floor() as i64,
                (low[1] / spacing).floor() as i64,
            ];
            let last = [
                (high[0] / spacing).ceil() as i64,
                (high[1] / spacing).ceil() as i64,
            ];
            for cx in first[0]..=last[0] {
                for cy in first[1]..=last[1] {
                    let at = [(cx as f64 + 0.5) * spacing, (cy as f64 + 0.5) * spacing];
                    if !inside(&hanging, at)
                        || drains
                            .iter()
                            .any(|&(c, r)| distance(c, at) < r + self.pillar_radius)
                    {
                        continue;
                    }
                    // Down through the cavity to the first layer that holds
                    // the point.
                    let Some(floor) = (0..i).rev().find(|&j| inside(&slices[j], at)) else {
                        continue;
                    };
                    let (top, foot) = ((i + 1) as f64 * layer, (floor + 1) as f64 * layer);
                    if top - foot >= 2.0 * layer {
                        pillars.push(Pillar {
                            at,
                            top,
                            foot: Some(foot),
                        });
                    }
                }
            }
        }
        pillars
    }

    /// The model's layer `index` with raft, supports and braces added.
    pub(crate) fn add_to(&self, slice: &Shapes, index: usize) -> Shapes {
        let z = (index as f64 + 0.5) * self.layer_height;
        if z < self.raft_top {
            return union(slice, &self.raft);
        }
        let mut discs: Vec<Contour> = Vec::new();
        for pillar in &self.pillars {
            let Some(mut radius) = self.cone_radius(pillar.top - z) else {
                continue;
            };
            if let Some(foot) = pillar.foot {
                // The foot is the same cone upside down.
                let Some(foot_radius) = self.cone_radius(z - foot) else {
                    continue;
                };
                radius = radius.min(foot_radius);
            }
            discs.push(disc(&self.unit, pillar.at, radius));
        }
        for brace in &self.braces {
            if (brace.bottom..=brace.top).contains(&z) {
                let t = (z - brace.bottom) / (brace.top - brace.bottom);
                let at = [
                    brace.from[0] + t * (brace.to[0] - brace.from[0]),
                    brace.from[1] + t * (brace.to[1] - brace.from[1]),
                ];
                discs.push(disc(&self.unit, at, self.pillar_radius / 2.0));
            }
        }
        if discs.is_empty() {
            return slice.clone();
        }
        union(slice, &from_oriented_loops(&discs))
    }

    /// Radius of a support `distance` mm from the end of its cone (the tip
    /// at the model): the tip radius up to one tip radius inside the model,
    /// widening to the pillar radius over the cone. `None` beyond that.
    fn cone_radius(&self, distance: f64) -> Option<f64> {
        if distance < -self.tip_radius {
            None
        } else if distance <= 0.0 {
            // Reaches a little into the model so the tip holds.
            Some(self.tip_radius)
        } else if distance < self.tip_length {
            Some(
                self.tip_radius
                    + (self.pillar_radius - self.tip_radius) * distance / self.tip_length,
            )
        } else {
            Some(self.pillar_radius)
        }
    }
}

/// The smallest and largest X and Y of `shapes`; `None` when empty.
fn extent(shapes: &Shapes) -> Option<(Point, Point)> {
    let mut points = shapes.iter().flatten().flatten().peekable();
    points.peek()?;
    let (mut low, mut high) = ([f64::INFINITY; 2], [f64::NEG_INFINITY; 2]);
    for p in points {
        for a in 0..2 {
            low[a] = low[a].min(p[a]);
            high[a] = high[a].max(p[a]);
        }
    }
    Some((low, high))
}

/// Whether `point` lies inside `shapes` (even-odd over all contours).
fn inside(shapes: &Shapes, point: Point) -> bool {
    let mut odd = false;
    for contour in shapes.iter().flatten() {
        for (k, &a) in contour.iter().enumerate() {
            let b = contour[(k + 1) % contour.len()];
            if (a[1] > point[1]) != (b[1] > point[1])
                && point[0] < a[0] + (point[1] - a[1]) / (b[1] - a[1]) * (b[0] - a[0])
            {
                odd = !odd;
            }
        }
    }
    odd
}

/// The mesh's triangles sorted into square cells by their extent in XY, to
/// find the surfaces above or below a point quickly.
struct Surface<'a> {
    mesh: &'a Mesh,
    cell: f64,
    cells: HashMap<(i64, i64), Vec<usize>>,
}

impl<'a> Surface<'a> {
    fn new(mesh: &'a Mesh, cell: f64) -> Self {
        let mut cells: HashMap<(i64, i64), Vec<usize>> = HashMap::new();
        for (t, tri) in mesh.triangles.iter().enumerate() {
            let (low, high) = bounds(&tri.map(|i| mesh.vertices[i as usize]));
            for i in (low[0] / cell).floor() as i64..=(high[0] / cell).floor() as i64 {
                for j in (low[1] / cell).floor() as i64..=(high[1] / cell).floor() as i64 {
                    cells.entry((i, j)).or_default().push(t);
                }
            }
        }
        Surface { mesh, cell, cells }
    }

    /// Height of triangle `t` above (x, y), if (x, y) lies in its shadow.
    fn z_at(&self, t: usize, x: f64, y: f64) -> Option<f64> {
        let [a, b, c] = self.mesh.triangles[t].map(|i| self.mesh.vertices[i as usize]);
        let (u, v) = (sub(b, a), sub(c, a));
        let d = u[0] * v[1] - u[1] * v[0];
        if d == 0.0 {
            return None;
        }
        let (px, py) = (x - a[0], y - a[1]);
        let s = (px * v[1] - py * v[0]) / d;
        let r = (u[0] * py - u[1] * px) / d;
        (s >= 0.0 && r >= 0.0 && s + r <= 1.0).then(|| a[2] + s * u[2] + r * v[2])
    }

    /// Height of the highest surface of the model under (x, y) lower than
    /// `z`, if any.
    fn highest_below(&self, x: f64, y: f64, z: f64) -> Option<f64> {
        let key = (
            (x / self.cell).floor() as i64,
            (y / self.cell).floor() as i64,
        );
        self.cells
            .get(&key)?
            .iter()
            .filter_map(|&t| self.z_at(t, x, y))
            .filter(|&height| height < z)
            .max_by(f64::total_cmp)
    }

    /// Height of the highest surface of the model under (x, y) lower than
    /// `z` when it faces up, so that something can stand on it.
    fn floor_below(&self, x: f64, y: f64, z: f64) -> Option<f64> {
        let key = (
            (x / self.cell).floor() as i64,
            (y / self.cell).floor() as i64,
        );
        let mut highest: Option<(f64, bool)> = None;
        for &t in self.cells.get(&key)? {
            let Some(height) = self.z_at(t, x, y).filter(|&h| h < z) else {
                continue;
            };
            let up = self.faces_up(t);
            highest = match highest {
                Some((h, u)) if h > height => Some((h, u)),
                // Of touching surfaces, one facing up is enough.
                Some((h, u)) if h == height => Some((h, u || up)),
                _ => Some((height, up)),
            };
        }
        highest.filter(|&(_, up)| up).map(|(height, _)| height)
    }

    /// Whether triangle `t` faces up (counter-clockwise seen from above).
    fn faces_up(&self, t: usize) -> bool {
        let [a, b, c] = self.mesh.triangles[t].map(|i| self.mesh.vertices[i as usize]);
        let (u, v) = (sub(b, a), sub(c, a));
        u[0] * v[1] - u[1] * v[0] > 0.0
    }

    /// Whether some surface of the model lies under (x, y) lower than `z`.
    fn below(&self, x: f64, y: f64, z: f64) -> bool {
        let key = (
            (x / self.cell).floor() as i64,
            (y / self.cell).floor() as i64,
        );
        self.cells.get(&key).is_some_and(|triangles| {
            triangles
                .iter()
                .any(|&t| self.z_at(t, x, y).is_some_and(|height| height < z))
        })
    }
}

fn sub(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

/// Smallest and largest corner of the box around some points.
fn bounds(points: &[[f64; 3]]) -> ([f64; 3], [f64; 3]) {
    points.iter().fold(
        ([f64::INFINITY; 3], [f64::NEG_INFINITY; 3]),
        |(mut low, mut high), p| {
            for a in 0..3 {
                low[a] = low[a].min(p[a]);
                high[a] = high[a].max(p[a]);
            }
            (low, high)
        },
    )
}
