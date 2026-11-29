//! Travel moves that go round holes and notches of a layer instead of
//! crossing them over open air (`Settings::avoid_crossing_walls`).
//!
//! Within one island the way is found by following the straight line and,
//! wherever it leaves the island, the edge of the island from where it
//! leaves to where it comes back in, whichever way round is shorter.
//!
//! Between two islands, such as a pin standing in the hole of a tube, a
//! straight line that crosses no edge but the one it leaves by and the one
//! it arrives by stays as it is. Otherwise the travel crosses open air
//! once, by a hop that touches no island, and goes round inside the
//! islands to and from it. A travel within one island that finds no way
//! round but would pass over another island in a hole hops round that
//! island the same way. A hop goes straight from a corner of one island
//! to the nearest point of the other one, or bends once round a corner of
//! an island in the way; of the hops tried, the shortest whole travel
//! wins.

use slicer_core::Point;
use slicer_core::polygon::{self, Contour, Shape, Shapes, distance};

/// A route longer than this many times the straight distance (plus
/// [`DETOUR_ALLOWANCE`]) is not worth it; the travel goes straight and
/// retracts.
const DETOUR_FACTOR: f64 = 3.0;

/// Millimetres a route may be longer than [`DETOUR_FACTOR`] allows, so
/// short travels round a corner are not dropped.
const DETOUR_ALLOWANCE: f64 = 10.0;

/// Millimetres the corners of an island's edge may move when they are
/// thinned out to the places a hop is tried from.
const HOP_TOLERANCE: f64 = 0.2;

/// Millimetres a hop starts and ends inside its islands, so that the ways
/// to and from it lie inside them and the hop itself lies in the open.
const HOP_INSET: f64 = 0.01;

/// At most this many hops are tried for one travel, the most promising
/// first.
const MAX_HOPS: usize = 64;

/// A travel from `from` to `to` that keeps inside `region` where it can
/// (see the module documentation): its corners, and whether it stays
/// inside all the way (`false`: it hops over open air once, and the nozzle
/// retracts for it). The corners are empty if the straight line stays
/// inside. `None` if there is no such travel, or it would be a long
/// detour; the travel then goes straight. A hop that bends round a corner
/// of an island keeps `clearance` from its edge there.
pub(crate) fn route(
    region: &Shapes,
    from: Point,
    to: Point,
    clearance: f64,
) -> Option<(Vec<Point>, bool)> {
    if polygon::segment_inside(region, from, to) {
        return Some((Vec::new(), true));
    }
    let a = region.iter().position(|shape| inside(shape, from))?;
    let b = region.iter().position(|shape| inside(shape, to))?;
    if a == b
        && let Some(corners) = within(&region[a], from, to)
    {
        return Some((corners, true));
    }
    hop(region, a, b, from, to, clearance).map(|corners| (corners, false))
}

/// The corners of a travel from `from` to `to`, both inside `shape`, that
/// stays inside it: empty if the straight line does, `None` if there is
/// no such travel or it would be a long detour.
// ponytail: a line that leaves through one edge and comes back through
// another one gets no route; such travels go straight.
fn within(shape: &Shape, from: Point, to: Point) -> Option<Vec<Point>> {
    if !(inside(shape, from) && inside(shape, to)) {
        return None;
    }
    if polygon::segment_inside(std::slice::from_ref(shape), from, to) {
        return Some(Vec::new());
    }
    // Where the line crosses the edges: along the line, which contour,
    // and where on it (edge index plus the fraction along that edge).
    let mut hits: Vec<(f64, usize, f64)> = Vec::new();
    for (c, contour) in shape.iter().enumerate() {
        let n = contour.len();
        for i in 0..n {
            if let Some((t, u)) = crossing(from, to, contour[i], contour[(i + 1) % n]) {
                hits.push((t, c, i as f64 + u));
            }
        }
    }
    hits.sort_by(|a, b| a.0.total_cmp(&b.0));
    if !hits.len().is_multiple_of(2) {
        return None;
    }
    let at = |t: f64| {
        [
            from[0] + (to[0] - from[0]) * t,
            from[1] + (to[1] - from[1]) * t,
        ]
    };
    let mut corners = Vec::new();
    for [(t0, c0, s0), (t1, c1, s1)] in hits.as_chunks::<2>().0.iter().copied() {
        if c0 != c1 {
            return None;
        }
        let (out, back) = (at(t0), at(t1));
        let contour = &shape[c0];
        let forward = walk(contour, s0, s1, true);
        let backward = walk(contour, s0, s1, false);
        let way = if length(out, &forward, back) <= length(out, &backward, back) {
            forward
        } else {
            backward
        };
        corners.push(out);
        corners.extend(way);
        corners.push(back);
    }
    short_enough(from, &corners, to).then_some(corners)
}

/// The corners of a travel from `from` in island `a` of `region` to `to`
/// in island `b` (`a` again for a travel inside `a` that found no way
/// round): `None` where the straight line crosses no edge but the one it
/// leaves `a` by and the one it enters `b` by, or where no hop is found.
/// Otherwise the way inside `a` to a hop, the hop over open air and the
/// way inside `b` from it, the shortest of those tried. Hops tried go
/// straight from a corner of one island to the nearest point of the other
/// one, or bend once, at a corner of another island that the straight
/// line crosses, `clearance` outside it, between the nearest points of `a`
/// and `b` to that corner or between the points where the straight line
/// leaves `a` and enters `b`.
// ponytail: a hop bends at most once; where that is not enough, the travel
// goes straight.
fn hop(
    region: &Shapes,
    a: usize,
    b: usize,
    from: Point,
    to: Point,
    clearance: f64,
) -> Option<Vec<Point>> {
    // Where the straight line crosses edges: along the line, the island
    // and its contour.
    let mut hits: Vec<(f64, usize, usize)> = Vec::new();
    for (s, shape) in region.iter().enumerate() {
        for (c, contour) in shape.iter().enumerate() {
            let n = contour.len();
            for i in 0..n {
                if let Some((t, _)) = crossing(from, to, contour[i], contour[(i + 1) % n]) {
                    hits.push((t, s, c));
                }
            }
        }
    }
    if hits.len() <= 2 {
        return None;
    }
    hits.sort_by(|p, q| p.0.total_cmp(&q.0));
    let at = |t: f64| {
        [
            from[0] + (to[0] - from[0]) * t,
            from[1] + (to[1] - from[1]) * t,
        ]
    };
    let (out, back) = (at(hits[0].0), at(hits[hits.len() - 1].0));
    // The corners of each hop, from the edge of `a` to the edge of `b`.
    let mut hops: Vec<Vec<Point>> = Vec::new();
    if a != b {
        for (start, end) in [(a, b), (b, a)] {
            for contour in &region[start] {
                for corner in polygon::simplify(contour, HOP_TOLERANCE) {
                    if let Some(near) = nearest(&region[end], corner) {
                        hops.push(if start == a {
                            vec![corner, near]
                        } else {
                            vec![near, corner]
                        });
                    }
                }
            }
        }
    }
    let mut blockers: Vec<(usize, usize)> = hits
        .iter()
        .filter(|hit| hit.1 != a && hit.1 != b)
        .map(|hit| (hit.1, hit.2))
        .collect();
    blockers.sort_unstable();
    blockers.dedup();
    for (s, c) in blockers {
        for corner in corners_out(&region[s][c], clearance) {
            hops.push(vec![out, corner, back]);
            if a != b
                && let (Some(x), Some(y)) =
                    (nearest(&region[a], corner), nearest(&region[b], corner))
            {
                hops.push(vec![x, corner, y]);
            }
        }
    }
    // The most promising first: by the length of the whole travel if it
    // went straight to and from the hop, which no travel over it beats.
    let mut hops: Vec<(f64, Vec<Point>)> = hops
        .into_iter()
        .map(|air| (length(from, &air, to), air))
        .collect();
    hops.sort_by(|p, q| p.0.total_cmp(&q.0));
    let mut best: Option<(f64, Vec<Point>)> = None;
    for (bound, air) in hops.into_iter().take(MAX_HOPS) {
        if best.as_ref().is_some_and(|best| bound >= best.0) {
            break;
        }
        let Some(corners) = over(region, a, b, from, &air, to) else {
            continue;
        };
        let total = length(from, &corners, to);
        if best.as_ref().is_none_or(|best| total < best.0) {
            best = Some((total, corners));
        }
    }
    let (_, corners) = best?;
    short_enough(from, &corners, to).then_some(corners)
}

/// The corners of a travel from `from` inside island `a` of `region` over
/// the hop `air` (its corners, from the edge of `a` to the edge of island
/// `b`) to `to` inside `b`: `None` unless the hop lies in the open between
/// its ends and there are ways inside the islands to and from it.
fn over(
    region: &Shapes,
    a: usize,
    b: usize,
    from: Point,
    air: &[Point],
    to: Point,
) -> Option<Vec<Point>> {
    // `p` moved by `by` towards `q`.
    let toward = |p: Point, q: Point, by: f64| {
        let d = distance(p, q);
        (d > 2.0 * HOP_INSET)
            .then(|| [p[0] + (q[0] - p[0]) / d * by, p[1] + (q[1] - p[1]) / d * by])
    };
    for leg in air.windows(2) {
        let start = toward(leg[0], leg[1], HOP_INSET)?;
        let end = toward(leg[1], leg[0], HOP_INSET)?;
        if !in_the_open(region, start, end) {
            return None;
        }
    }
    let (first, last) = (air[0], air[air.len() - 1]);
    let leave = toward(first, air[1], -HOP_INSET)?;
    let land = toward(last, air[air.len() - 2], -HOP_INSET)?;
    let mut corners = within(&region[a], from, leave)?;
    corners.push(leave);
    corners.extend_from_slice(&air[1..air.len() - 1]);
    corners.push(land);
    corners.extend(within(&region[b], land, to)?);
    Some(corners)
}

/// Whether the straight line from `p` to `q` lies outside every island of
/// `region`, crossing no edge.
fn in_the_open(region: &Shapes, p: Point, q: Point) -> bool {
    region
        .iter()
        .all(|shape| !inside(shape, p) && shape.iter().all(|contour| crossings(p, q, contour) == 0))
}

/// The corners of `contour`, thinned out, each moved by `by` away from the
/// island along the middle between its two edges.
fn corners_out(contour: &Contour, by: f64) -> Vec<Point> {
    let corners = polygon::simplify(contour, HOP_TOLERANCE);
    let n = corners.len();
    // Outer contours run counter-clockwise and holes clockwise, so the
    // island lies to the left of every edge.
    let outward = |p: Point, q: Point| {
        let d = distance(p, q);
        if d > 0.0 {
            [(q[1] - p[1]) / d, (p[0] - q[0]) / d]
        } else {
            [0.0, 0.0]
        }
    };
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        let (prev, here, next) = (corners[(i + n - 1) % n], corners[i], corners[(i + 1) % n]);
        let (u, v) = (outward(prev, here), outward(here, next));
        let middle = [u[0] + v[0], u[1] + v[1]];
        let d = (middle[0] * middle[0] + middle[1] * middle[1]).sqrt();
        if d > 1e-6 {
            out.push([here[0] + middle[0] / d * by, here[1] + middle[1] / d * by]);
        }
    }
    out
}

/// The point of the edges of `shape` nearest to `point`.
fn nearest(shape: &Shape, point: Point) -> Option<Point> {
    let mut best: Option<(f64, Point)> = None;
    for contour in shape {
        let n = contour.len();
        for i in 0..n {
            let (a, b) = (contour[i], contour[(i + 1) % n]);
            let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
            let length2 = dx * dx + dy * dy;
            let t = if length2 > 0.0 {
                (((point[0] - a[0]) * dx + (point[1] - a[1]) * dy) / length2).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let near = [a[0] + t * dx, a[1] + t * dy];
            let d = distance(point, near);
            if best.is_none_or(|best| d < best.0) {
                best = Some((d, near));
            }
        }
    }
    best.map(|best| best.1)
}

/// How often the segment from `p` to `q` crosses the edges of `contour`.
fn crossings(p: Point, q: Point, contour: &Contour) -> usize {
    let n = contour.len();
    (0..n)
        .filter(|&i| crossing(p, q, contour[i], contour[(i + 1) % n]).is_some())
        .count()
}

/// Length of the travel from `from` over `corners` to `to`.
fn length(from: Point, corners: &[Point], to: Point) -> f64 {
    let mut last = from;
    let mut sum = 0.0;
    for &p in corners.iter().chain(std::iter::once(&to)) {
        sum += distance(last, p);
        last = p;
    }
    sum
}

/// Whether the travel from `from` over `corners` to `to` is short enough
/// to be worth it, see [`DETOUR_FACTOR`].
fn short_enough(from: Point, corners: &[Point], to: Point) -> bool {
    length(from, corners, to) <= DETOUR_FACTOR * distance(from, to) + DETOUR_ALLOWANCE
}

/// The corners of `contour` passed going from position `start` to
/// position `end` (edge index plus fraction along the edge), forwards or
/// backwards.
fn walk(contour: &Contour, start: f64, end: f64, forwards: bool) -> Vec<Point> {
    let n = contour.len();
    let (first, last) = (start.floor() as usize % n, end.floor() as usize % n);
    let mut corners = Vec::new();
    let mut edge = first;
    for step in 0..=n {
        let arrived =
            edge == last && (step > 0 || if forwards { end >= start } else { end <= start });
        if arrived {
            break;
        }
        if forwards {
            edge = (edge + 1) % n;
            corners.push(contour[edge]);
        } else {
            corners.push(contour[edge]);
            edge = (edge + n - 1) % n;
        }
    }
    corners
}

/// Where the segments `p`–`q` and `a`–`b` cross: the fraction along each,
/// if they cross properly.
fn crossing(p: Point, q: Point, a: Point, b: Point) -> Option<(f64, f64)> {
    let cross = |u: Point, v: Point| u[0] * v[1] - u[1] * v[0];
    let (r, s) = ([q[0] - p[0], q[1] - p[1]], [b[0] - a[0], b[1] - a[1]]);
    let d = cross(r, s);
    if d.abs() < 1e-12 {
        return None;
    }
    let ap = [a[0] - p[0], a[1] - p[1]];
    let (t, u) = (cross(ap, s) / d, cross(ap, r) / d);
    (t > 0.0 && t < 1.0 && (0.0..1.0).contains(&u)).then_some((t, u))
}

/// Whether `point` lies inside the shape (even-odd over its contours).
fn inside(shape: &[Contour], point: Point) -> bool {
    let mut inside = false;
    for contour in shape {
        for (i, &p) in contour.iter().enumerate() {
            let q = contour[(i + 1) % contour.len()];
            if (p[1] > point[1]) != (q[1] > point[1])
                && point[0] < p[0] + (point[1] - p[1]) / (q[1] - p[1]) * (q[0] - p[0])
            {
                inside = !inside;
            }
        }
    }
    inside
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    fn square(x0: f64, y0: f64, x1: f64, y1: f64) -> Contour {
        vec![[x0, y0], [x1, y0], [x1, y1], [x0, y1]]
    }

    /// How often the travel from `from` over `corners` to `to` crosses an
    /// edge of `region`.
    fn edges_crossed(region: &Shapes, from: Point, corners: &[Point], to: Point) -> usize {
        let mut all = vec![from];
        all.extend_from_slice(corners);
        all.push(to);
        all.windows(2)
            .map(|w| {
                region
                    .iter()
                    .flatten()
                    .map(|contour| crossings(w[0], w[1], contour))
                    .sum::<usize>()
            })
            .sum()
    }

    #[test]
    fn travels_go_round_a_hole() {
        // A 30 mm square with a 10 mm hole in the middle.
        let mut hole = square(10.0, 10.0, 20.0, 20.0);
        hole.reverse();
        let region = vec![vec![square(0.0, 0.0, 30.0, 30.0), hole]];
        // Across the hole: round its nearer side, two corners.
        let (from, to) = ([5.0, 12.0], [25.0, 12.0]);
        let (corners, inside) = route(&region, from, to, 0.5).unwrap();
        assert!(inside);
        assert_eq!(
            corners,
            [[10.0, 12.0], [10.0, 10.0], [20.0, 10.0], [20.0, 12.0]]
        );
        assert!((length(from, &corners, to) - 24.0).abs() < 1e-9);
        // Beside the hole: straight.
        assert_eq!(
            route(&region, [5.0, 5.0], [25.0, 5.0], 0.5),
            Some((Vec::new(), true))
        );
        // Into the hole or outside: no route.
        assert_eq!(route(&region, [5.0, 5.0], [15.0, 15.0], 0.5), None);
        assert_eq!(route(&region, [5.0, 5.0], [35.0, 5.0], 0.5), None);
    }

    #[test]
    fn travels_go_round_a_notch_and_skip_long_detours() {
        // A U: two arms joined at the bottom.
        let u = vec![vec![vec![
            [0.0, 0.0],
            [30.0, 0.0],
            [30.0, 60.0],
            [20.0, 60.0],
            [20.0, 5.0],
            [10.0, 5.0],
            [10.0, 60.0],
            [0.0, 60.0],
        ]]];
        let (corners, inside) = route(&u, [5.0, 10.0], [25.0, 10.0], 0.5).unwrap();
        assert!(inside);
        assert_eq!(
            corners,
            [[10.0, 10.0], [10.0, 5.0], [20.0, 5.0], [20.0, 10.0]]
        );
        // From the tops of the arms the way round is too long.
        assert_eq!(route(&u, [5.0, 59.0], [25.0, 59.0], 0.5), None);
    }

    #[test]
    fn travels_hop_once_between_islands_in_a_hole() {
        // A 40 mm square tube with a 30 mm hole, and three pins in a row
        // in the hole: A on the left, C in the middle, B on the right.
        let mut hole = square(5.0, 5.0, 35.0, 35.0);
        hole.reverse();
        let region = vec![
            vec![square(0.0, 0.0, 40.0, 40.0), hole],
            vec![square(8.0, 18.0, 12.0, 22.0)],
            vec![square(18.0, 17.0, 22.0, 23.0)],
            vec![square(28.0, 18.0, 32.0, 22.0)],
        ];
        // From the tube straight across the gap to the pin next to it.
        assert_eq!(route(&region, [2.0, 20.0], [10.0, 20.0], 0.5), None);
        // From pin A to the right side of the tube the straight line
        // crosses pins C and B. The travel hops over open air once instead,
        // to the corner of the hole, and retracts.
        let (from, to) = ([10.0, 20.0], [37.0, 20.0]);
        assert_eq!(edges_crossed(&region, from, &[], to), 6);
        let (corners, inside) = route(&region, from, to, 0.5).unwrap();
        assert!(!inside);
        assert_eq!(edges_crossed(&region, from, &corners, to), 2);
        let travelled = length(from, &corners, to);
        assert!((travelled - 44.4).abs() < 0.1, "{travelled}");
        // And back the same way.
        let (back, _) = route(&region, to, from, 0.5).unwrap();
        assert_eq!(edges_crossed(&region, to, &back, from), 2);
        assert!((length(to, &back, from) - travelled).abs() < 1e-6);
        // Pin C, taller than A and B, blocks every hop between them that
        // bends once at most: straight.
        assert_eq!(route(&region, [10.0, 20.0], [30.0, 20.0], 0.5), None);
    }

    #[test]
    fn hops_bend_round_an_island_in_the_way() {
        // Two pins with a tall diamond between them, reaching higher above
        // the pins than below them.
        let region = vec![
            vec![square(0.0, 0.0, 4.0, 4.0)],
            vec![vec![[7.0, -3.0], [8.0, 2.0], [7.0, 6.0], [6.0, 2.0]]],
            vec![square(10.0, 0.0, 14.0, 4.0)],
        ];
        let (from, to) = ([2.0, 2.0], [12.0, 2.0]);
        let (corners, stays) = route(&region, from, to, 0.5).unwrap();
        assert!(!stays);
        // It never enters the diamond.
        let mut all = vec![from];
        all.extend_from_slice(&corners);
        all.push(to);
        for w in all.windows(2) {
            for k in 0..=100 {
                let t = f64::from(k) / 100.0;
                let p = [
                    w[0][0] + (w[1][0] - w[0][0]) * t,
                    w[0][1] + (w[1][1] - w[0][1]) * t,
                ];
                assert!(!inside(&region[1], p), "{p:?}");
            }
        }
        // Over the top of the diamond, half a millimetre above it, from the
        // corner of one pin to the corner of the other.
        assert_eq!(corners.len(), 3);
        assert!(distance(corners[0], [4.0, 4.0]) < 0.02, "{corners:?}");
        assert_eq!(corners[1], [7.0, 6.5]);
        assert!(distance(corners[2], [10.0, 4.0]) < 0.02, "{corners:?}");
    }
}
