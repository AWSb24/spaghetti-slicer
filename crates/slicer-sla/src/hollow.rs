//! Hollowing: the model keeps a wall of `hollow_wall` millimetres all round,
//! sides, top and bottom; everything further inside becomes a cavity. Drain
//! holes are drilled straight down from the lowest points of every cavity,
//! or vertically through points the user chose.
//!
//! A point of a layer belongs to the cavity when a ball of radius `wall`
//! around it lies inside the model (erosion by a ball, textbook
//! morphology). Layer `i ± k` lies `k · layer_height` away, where the ball
//! is a disc of radius `sqrt(wall² − (k · layer_height)²)`; so the cavity is
//! the layer shrunk by `wall`, intersected with the layers above and below
//! shrunk by those radii.

use slicer_core::polygon::{difference, intersection, offset};
use slicer_core::{Diagnostic, Diagnostics, Point, Shape, Shapes, parallel_map};

use crate::{SlaSettings, disc, unit_circle};

/// Most layers above (and as many below) a layer that are compared with it.
// ponytail: with a wall thicker than this many layers only that many
// evenly spaced layers are compared, so the inner surface of a slope may
// come out up to a fraction of a layer thinner between them. Comparing
// every layer is exact and slower.
const SAMPLED_LAYERS: usize = 8;

/// Hollows `slices` (the model's layers, from the build plate up) in place
/// and drills the drain holes: first those the user chose (`holes`, points
/// on their axes in the coordinates of the layers, with their radii), then
/// automatic ones in every cavity that none of those reaches. Returns the
/// centres and radii of the drain holes.
pub(crate) fn hollow(
    slices: &mut [Shapes],
    settings: &SlaSettings,
    holes: &[([f64; 3], f64)],
    diagnostics: &mut Diagnostics,
) -> Vec<(Point, f64)> {
    let wall = settings.hollow_wall;
    let height = settings.layer_height;
    // At least one layer, so a wall thinner than a layer still closes the
    // cavity at top and bottom.
    let reach = ((wall / height + 1e-9).floor() as usize).max(1);
    let distances: Vec<usize> = if reach <= SAMPLED_LAYERS {
        (1..=reach).collect()
    } else {
        (1..=SAMPLED_LAYERS)
            .map(|m| (m * reach + SAMPLED_LAYERS / 2) / SAMPLED_LAYERS)
            .collect()
    };
    let radii: Vec<f64> = std::iter::once(wall)
        .chain(distances.iter().map(|&k| {
            let dz = k as f64 * height;
            (wall * wall - dz * dz).max(0.0).sqrt()
        }))
        .collect();
    let count = slices.len();
    let solid = slices.to_vec();
    let shrunk: Vec<Vec<Shapes>> = parallel_map(count, |j| {
        radii.iter().map(|&r| offset(&solid[j], -r)).collect()
    });
    let cavities: Vec<Shapes> = parallel_map(count, |i| {
        let mut cavity = shrunk[i][0].clone();
        for (m, &k) in distances.iter().enumerate() {
            if cavity.is_empty() {
                break;
            }
            if i < k || i + k >= count {
                return Vec::new();
            }
            cavity = intersection(&cavity, &shrunk[i - k][m + 1]);
            cavity = intersection(&cavity, &shrunk[i + k][m + 1]);
        }
        cavity
    });
    let hollowed = parallel_map(count, |i| difference(&solid[i], &cavities[i]));
    for (slice, hollowed) in slices.iter_mut().zip(hollowed) {
        *slice = hollowed;
    }

    let mut drains = Vec::new();
    let missed = |diagnostics: &mut Diagnostics, number: usize| {
        diagnostics.push(
            Diagnostic::warning(
                "sla.drain_hole_missed",
                format!(
                    "drain hole {number} of `drain_holes` meets no cavity straight above or below it, nor beside it within its radius of the model"
                ),
            )
            .with("hole", number),
        );
    };
    if cavities.iter().all(Vec::is_empty) {
        for number in 1..=holes.len() {
            missed(diagnostics, number);
        }
        return drains;
    }
    let unit = unit_circle(32);
    let first_layer = solid.iter().position(|s| !s.is_empty()).unwrap_or(0);
    let mut on_plate = false;
    // Which cavity every region of a layer belongs to; only needed to tell
    // the cavities the user's holes reach.
    let mut cavity_of = (!holes.is_empty()).then(|| Cavities::new(&cavities));
    for (number, &(at, radius)) in (1..).zip(holes) {
        let hole = vec![vec![disc(&unit, [at[0], at[1]], radius)]];
        let hits = |m: usize| -> Vec<usize> {
            (0..cavities[m].len())
                .filter(|&a| !intersection(&vec![cavities[m][a].clone()], &hole).is_empty())
                .collect()
        };
        // The nearest layer whose cavity the hole meets, looking up first.
        let k = ((at[2] / height).floor().max(0.0) as usize).min(count - 1);
        // A point on the side of the model (the hole reaches out of it on
        // its own layer) gets a hole sideways.
        let on_side = !difference(&hole, &solid[k]).is_empty();
        if on_side
            && side_hole(
                slices,
                (&solid, &cavities),
                (at, radius),
                height,
                &mut cavity_of,
            )
        {
            drains.push(([at[0], at[1]], radius));
            continue;
        }
        let found = (0..count).find_map(|d| {
            [Some(k + d).filter(|&m| m < count), k.checked_sub(d)]
                .into_iter()
                .flatten()
                .find_map(|m| Some((m, hits(m))).filter(|(_, hit)| !hit.is_empty()))
        });
        let Some((m, hit)) = found else {
            missed(diagnostics, number);
            continue;
        };
        if let Some(cavity_of) = &mut cavity_of {
            for a in hit {
                cavity_of.drain(m, a);
            }
        }
        // From the cavity through the wall until the hole leaves the model:
        // down when the point lies below the cavity, else up.
        let mut j = m;
        if m >= k {
            while j > 0 && !intersection(&solid[j - 1], &hole).is_empty() {
                j -= 1;
                slices[j] = difference(&slices[j], &hole);
            }
            on_plate |= j == first_layer && settings.elevation == 0.0;
        } else {
            while j + 1 < count && !intersection(&solid[j + 1], &hole).is_empty() {
                j += 1;
                slices[j] = difference(&slices[j], &hole);
            }
        }
        drains.push(([at[0], at[1]], radius));
    }
    if settings.drain_hole_diameter == 0.0 {
        if cavity_of.is_none_or(|c| !c.all_drained()) {
            diagnostics.push(Diagnostic::warning(
                "sla.sealed_cavity",
                "the hollowed model has no drain holes; uncured resin stays trapped inside"
                    .to_owned(),
            ));
        }
    } else {
        for i in 0..count {
            for (a, shape) in cavities[i].iter().enumerate() {
                // A cavity region that overlaps the layer below continues a
                // cavity that already has its hole.
                if i > 0 && !intersection(&vec![shape.clone()], &cavities[i - 1]).is_empty() {
                    continue;
                }
                if cavity_of.as_ref().is_some_and(|c| c.drained(i, a)) {
                    continue;
                }
                let at = inside_point(shape);
                let radius = settings.drain_hole_diameter / 2.0;
                let hole = vec![vec![disc(&unit, at, radius)]];
                let mut j = i;
                while j > 0 && !intersection(&solid[j - 1], &hole).is_empty() {
                    j -= 1;
                    slices[j] = difference(&slices[j], &hole);
                }
                on_plate |= j == first_layer && settings.elevation == 0.0;
                drains.push((at, radius));
            }
        }
    }
    if on_plate {
        diagnostics.push(Diagnostic::warning(
            "sla.drain_on_plate",
            "a drain hole opens at the bottom of the model, where the build plate or raft closes it; raise the model with `elevation`".to_owned(),
        ));
    }
    drains
}

/// The connected cavities: every region of every layer, joined with the
/// regions of the layer below that it overlaps (union-find).
struct Cavities {
    /// Number of the first region of every layer.
    first: Vec<usize>,
    parent: Vec<usize>,
    drained: Vec<bool>,
}

impl Cavities {
    fn new(cavities: &[Shapes]) -> Self {
        let first: Vec<usize> = cavities
            .iter()
            .scan(0, |next, layer| {
                let at = *next;
                *next += layer.len();
                Some(at)
            })
            .collect();
        let total = cavities.iter().map(Vec::len).sum();
        let mut joined = Cavities {
            first,
            parent: (0..total).collect(),
            drained: vec![false; total],
        };
        for i in 1..cavities.len() {
            for (a, shape) in cavities[i].iter().enumerate() {
                let shape = vec![shape.clone()];
                for (b, below) in cavities[i - 1].iter().enumerate() {
                    if !intersection(&shape, &vec![below.clone()]).is_empty() {
                        let (x, y) = (joined.root(i, a), joined.root(i - 1, b));
                        joined.parent[x.max(y)] = x.min(y);
                    }
                }
            }
        }
        joined
    }

    fn root(&self, layer: usize, region: usize) -> usize {
        let mut n = self.first[layer] + region;
        while self.parent[n] != n {
            n = self.parent[n];
        }
        n
    }

    fn drain(&mut self, layer: usize, region: usize) {
        let root = self.root(layer, region);
        self.drained[root] = true;
    }

    fn drained(&self, layer: usize, region: usize) -> bool {
        self.drained[self.root(layer, region)]
    }

    fn all_drained(&self) -> bool {
        (0..self.parent.len()).all(|n| self.parent[n] != n || self.drained[n])
    }
}

/// Drills a drain hole of `radius` sideways at `at`, a point on the side
/// of the model (at most `radius` from it): straight towards the nearest
/// point of a cavity on the layer of `at` (layers of `height`), a round
/// hole across the layers it spans (`solid` and `cavities` per layer).
/// Takes the cavity it reaches as drained and returns true; false, drilling
/// nothing, if `at` lies farther from the model or the layer has no cavity.
fn side_hole(
    slices: &mut [Shapes],
    (solid, cavities): (&[Shapes], &[Shapes]),
    (at, radius): ([f64; 3], f64),
    height: f64,
    cavity_of: &mut Option<Cavities>,
) -> bool {
    let count = slices.len();
    let k = ((at[2] / height).floor().max(0.0) as usize).min(count - 1);
    let point = [at[0], at[1]];
    let near = vec![vec![disc(&unit_circle(32), point, radius)]];
    if intersection(&solid[k], &near).is_empty() {
        return false;
    }
    // The nearest point of a cavity on the layer.
    let mut nearest: Option<(f64, Point)> = None;
    for contour in cavities[k].iter().flatten() {
        for (i, &a) in contour.iter().enumerate() {
            let b = contour[(i + 1) % contour.len()];
            let d = [b[0] - a[0], b[1] - a[1]];
            let length = d[0] * d[0] + d[1] * d[1];
            let t = match length > 0.0 {
                true => {
                    (((point[0] - a[0]) * d[0] + (point[1] - a[1]) * d[1]) / length).clamp(0.0, 1.0)
                }
                false => 0.0,
            };
            let q = [a[0] + d[0] * t, a[1] + d[1] * t];
            let distance = ((q[0] - point[0]).powi(2) + (q[1] - point[1]).powi(2)).sqrt();
            if nearest.is_none_or(|(best, _)| distance < best) {
                nearest = Some((distance, q));
            }
        }
    }
    let Some((distance, target)) = nearest.filter(|(d, _)| *d > 1e-9) else {
        return false;
    };
    let direction = [
        (target[0] - point[0]) / distance,
        (target[1] - point[1]) / distance,
    ];
    let across = [-direction[1], direction[0]];
    // From a radius outside the surface to half a radius into the cavity.
    let from = [
        point[0] - direction[0] * radius,
        point[1] - direction[1] * radius,
    ];
    let to = [
        target[0] + direction[0] * radius / 2.0,
        target[1] + direction[1] * radius / 2.0,
    ];
    for m in 0..count {
        let dz = (m as f64 + 0.5) * height - at[2];
        if dz.abs() >= radius {
            continue;
        }
        let half = (radius * radius - dz * dz).sqrt();
        let slot = vec![vec![vec![
            [from[0] - across[0] * half, from[1] - across[1] * half],
            [to[0] - across[0] * half, to[1] - across[1] * half],
            [to[0] + across[0] * half, to[1] + across[1] * half],
            [from[0] + across[0] * half, from[1] + across[1] * half],
        ]]];
        slices[m] = difference(&slices[m], &slot);
        if let Some(cavity_of) = cavity_of.as_mut() {
            for (a, region) in cavities[m].iter().enumerate() {
                if !intersection(&vec![region.clone()], &slot).is_empty() {
                    cavity_of.drain(m, a);
                }
            }
        }
    }
    true
}

/// A point inside a shape: the middle of the widest stretch of the
/// horizontal line half way up the outer contour that lies inside.
fn inside_point(shape: &Shape) -> Point {
    let outer = &shape[0];
    let (low, high) = outer
        .iter()
        .fold((f64::INFINITY, f64::NEG_INFINITY), |(low, high), p| {
            (low.min(p[1]), high.max(p[1]))
        });
    let y = (low + high) / 2.0;
    let mut crossings: Vec<f64> = Vec::new();
    for contour in shape {
        for (k, &p) in contour.iter().enumerate() {
            let q = contour[(k + 1) % contour.len()];
            if (p[1] > y) != (q[1] > y) {
                crossings.push(p[0] + (y - p[1]) / (q[1] - p[1]) * (q[0] - p[0]));
            }
        }
    }
    crossings.sort_by(f64::total_cmp);
    crossings
        .as_chunks::<2>()
        .0
        .iter()
        .max_by(|a, b| (a[1] - a[0]).total_cmp(&(b[1] - b[0])))
        .map_or(outer[0], |[left, right]| [(left + right) / 2.0, y])
}
