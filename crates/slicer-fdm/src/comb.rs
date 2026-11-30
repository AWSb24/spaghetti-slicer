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
//! wins. Where every such hop is blocked, the hop bends as often as needed
//! round the corners of the islands in the way: the shortest path through
//! the corners that see each other (a visibility graph), with a fixed
//! number of corners tried. A hop keeps half its clearance from every
//! island it passes, so it does not run along or graze their edges.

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

/// At most this many corners of islands in the way are tried for a hop
/// that bends more than once, those nearest to the straight way first.
// ponytail: a hop that needs a corner farther out than these goes straight.
const MAX_BENDS: usize = 48;

/// At most this many corners of the island a hop leaves, and of the one it
/// lands on, are tried for a hop that bends more than once.
const MAX_ENDS: usize = 16;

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
/// leaves `a` and enters `b`. Where all of these are blocked, a hop that
/// bends more often ([`bends`]).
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
        let Some(corners) = over(region, (a, b), from, &air, to, clearance / 2.0) else {
            continue;
        };
        let total = length(from, &corners, to);
        if best.as_ref().is_none_or(|best| total < best.0) {
            best = Some((total, corners));
        }
    }
    let corners = match best {
        Some((_, corners)) => corners,
        // Every hop that bends once at most is blocked: one with more bends.
        None => bends(region, (a, b), from, to, clearance)?,
    };
    short_enough(from, &corners, to).then_some(corners)
}

/// The corners of the shortest travel from `from` in island `a` of
/// `region` to `to` in island `b` that hops over open air once, bending
/// round the corners of the islands in the way (`clearance` outside them)
/// as often as needed: a shortest path (A*) through the graph of those
/// corners that see each other, starting inside `a` at `from` or a corner
/// of `a` (reached round inside `a`), ending inside `b` likewise. Only the
/// [`MAX_BENDS`] corners and the [`MAX_ENDS`] corners of `a` and `b`
/// nearest to the way are tried, and only those within the detour limit
/// ([`short_enough`]). Each leg keeps half the `clearance` from the
/// islands it passes. `None` if there is no such travel.
fn bends(
    region: &Shapes,
    (a, b): (usize, usize),
    from: Point,
    to: Point,
    clearance: f64,
) -> Option<Vec<Point>> {
    let keep = clearance / 2.0;
    let limit = DETOUR_FACTOR * distance(from, to) + DETOUR_ALLOWANCE;
    // Every corner of a travel within the limit lies in this ellipse; the
    // nearest to the straight way are the most promising.
    let detour = |p: Point| distance(from, p) + distance(p, to);
    let nearest_first = |points: &mut Vec<Point>, most: usize| {
        points.retain(|&p| detour(p) <= limit);
        points.sort_by(|p, q| detour(*p).total_cmp(&detour(*q)));
        points.truncate(most);
    };
    // Corners just inside island `s`, where a hop leaves or lands.
    let ends_of = |s: usize| {
        let mut points: Vec<Point> = region[s]
            .iter()
            .flat_map(|contour| corners_out(contour, -HOP_INSET))
            .filter(|&p| inside(&region[s], p))
            .collect();
        nearest_first(&mut points, MAX_ENDS);
        points
    };
    // Where a hop leaves, with the way inside `a` to it, and where it lands,
    // with the way inside `b` from it.
    let mut starts = vec![(from, Vec::new())];
    starts.extend(
        ends_of(a)
            .into_iter()
            .filter_map(|p| Some((p, within(&region[a], from, p)?))),
    );
    let mut lands = vec![(to, Vec::new())];
    lands.extend(
        ends_of(b)
            .into_iter()
            .filter_map(|p| Some((p, within(&region[b], p, to)?))),
    );
    // Corners of the other islands, pushed out into the open.
    let mut corners: Vec<Point> = Vec::new();
    for (s, shape) in region.iter().enumerate() {
        if s == a || s == b {
            continue;
        }
        for contour in shape {
            corners.extend(corners_out(contour, clearance));
        }
    }
    nearest_first(&mut corners, 4 * MAX_BENDS);
    corners.retain(|&p| {
        region.iter().enumerate().all(|(s, shape)| {
            !inside(shape, p) && (s == a || s == b || clear_of(shape, p, p, keep))
        })
    });
    corners.truncate(MAX_BENDS);
    // The graph: starts, then corners, then landings.
    let (ns, nc) = (starts.len(), corners.len());
    let points: Vec<Point> = starts
        .iter()
        .map(|s| s.0)
        .chain(corners.iter().copied())
        .chain(lands.iter().map(|l| l.0))
        .collect();
    let n = points.len();
    let start_cost = |i: usize| length(from, &starts[i].1, starts[i].0);
    let land_cost = |j: usize| length(lands[j].0, &lands[j].1, to);
    // What is left from a node to `to`: exact from a landing, a lower
    // bound from any other node.
    let rest = |i: usize| {
        if i >= ns + nc {
            land_cost(i - ns - nc)
        } else {
            distance(points[i], to)
        }
    };
    // Whether the leg from node `i` to node `j` hops as it should: out of
    // `a` once if it starts there, into `b` once if it lands there, no other
    // edge of theirs, and `keep` away from every other island.
    let leg = |i: usize, j: usize| {
        let (p, q) = (points[i], points[j]);
        let (leaves, lands_in) = (i < ns, j >= ns + nc);
        let count = |s: usize| -> usize { region[s].iter().map(|c| crossings(p, q, c)).sum() };
        let fine = if a == b {
            count(a) == usize::from(leaves) + usize::from(lands_in)
        } else {
            count(a) == usize::from(leaves) && count(b) == usize::from(lands_in)
        };
        fine && region
            .iter()
            .enumerate()
            .all(|(s, shape)| s == a || s == b || clear_of(shape, p, q, keep))
    };
    // A*: the travel so far, and the node it came from.
    let mut cost = vec![f64::INFINITY; n];
    let mut came: Vec<Option<usize>> = vec![None; n];
    let mut done = vec![false; n];
    for (i, c) in cost.iter_mut().enumerate().take(ns) {
        *c = start_cost(i);
    }
    let end = loop {
        let next = (0..n)
            .filter(|&i| !done[i] && cost[i].is_finite())
            .min_by(|&i, &j| (cost[i] + rest(i)).total_cmp(&(cost[j] + rest(j))))?;
        if cost[next] + rest(next) > limit {
            return None;
        }
        if next >= ns + nc {
            break next;
        }
        done[next] = true;
        for j in ns..n {
            let through = cost[next] + distance(points[next], points[j]);
            if !done[j] && through < cost[j] && through + rest(j) <= limit && leg(next, j) {
                cost[j] = through;
                came[j] = Some(next);
            }
        }
    };
    // Back from the landing to the start.
    let mut nodes = vec![end];
    while let Some(i) = came[nodes[nodes.len() - 1]] {
        nodes.push(i);
    }
    nodes.reverse();
    let (first, last) = (nodes[0], end - ns - nc);
    let mut way = starts[first].1.clone();
    for &i in &nodes {
        let p = points[i];
        if p != from && p != to {
            way.push(p);
        }
    }
    way.extend_from_slice(&lands[last].1);
    Some(way)
}

/// The corners of a travel from `from` inside island `a` of `region` over
/// the hop `air` (its corners, from the edge of `a` to the edge of island
/// `b`) to `to` inside `b`: `None` unless the hop lies in the open between
/// its ends, `keep` away from every other island, and there are ways
/// inside the islands to and from it.
fn over(
    region: &Shapes,
    (a, b): (usize, usize),
    from: Point,
    air: &[Point],
    to: Point,
    keep: f64,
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
        if !in_the_open(region, [a, b], start, end, keep) {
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
/// `region`: it touches no edge of the islands `ends` (those the hop
/// leaves and lands on) and keeps `keep` from the edges of all others.
fn in_the_open(region: &Shapes, ends: [usize; 2], p: Point, q: Point, keep: f64) -> bool {
    region.iter().enumerate().all(|(s, shape)| {
        if ends.contains(&s) {
            !inside(shape, p)
                && shape
                    .iter()
                    .flat_map(edges)
                    .all(|(a, b)| segment_distance(p, q, a, b) > 0.0)
        } else {
            clear_of(shape, p, q, keep)
        }
    })
}

/// Whether the straight line from `p` to `q` lies outside `shape` and
/// keeps at least `keep` from its edges.
fn clear_of(shape: &Shape, p: Point, q: Point, keep: f64) -> bool {
    let low = [p[0].min(q[0]) - keep, p[1].min(q[1]) - keep];
    let high = [p[0].max(q[0]) + keep, p[1].max(q[1]) + keep];
    !inside(shape, p)
        && shape.iter().flat_map(edges).all(|(a, b)| {
            // Edges whose box lies away from that of the line are far.
            a[0].max(b[0]) < low[0]
                || a[0].min(b[0]) > high[0]
                || a[1].max(b[1]) < low[1]
                || a[1].min(b[1]) > high[1]
                || segment_distance(p, q, a, b) >= keep
        })
}

/// The edges of `contour`, each from one corner to the next.
fn edges(contour: &Contour) -> impl Iterator<Item = (Point, Point)> + '_ {
    let n = contour.len();
    (0..n).map(move |i| (contour[i], contour[(i + 1) % n]))
}

/// The distance between the segments `p`–`q` and `a`–`b`: 0 where they
/// cross or touch.
fn segment_distance(p: Point, q: Point, a: Point, b: Point) -> f64 {
    let side = |o: Point, u: Point, v: Point| {
        (u[0] - o[0]) * (v[1] - o[1]) - (u[1] - o[1]) * (v[0] - o[0])
    };
    let (d1, d2) = (side(p, q, a), side(p, q, b));
    let (d3, d4) = (side(a, b, p), side(a, b, q));
    if ((d1 > 0.0 && d2 < 0.0) || (d1 < 0.0 && d2 > 0.0))
        && ((d3 > 0.0 && d4 < 0.0) || (d3 < 0.0 && d4 > 0.0))
    {
        return 0.0;
    }
    point_to_segment(a, p, q)
        .min(point_to_segment(b, p, q))
        .min(point_to_segment(p, a, b))
        .min(point_to_segment(q, a, b))
}

/// The distance of `point` from the segment `a`–`b`.
fn point_to_segment(point: Point, a: Point, b: Point) -> f64 {
    let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
    let length2 = dx * dx + dy * dy;
    let t = if length2 > 0.0 {
        (((point[0] - a[0]) * dx + (point[1] - a[1]) * dy) / length2).clamp(0.0, 1.0)
    } else {
        0.0
    };
    distance(point, [a[0] + t * dx, a[1] + t * dy])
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
        // bends once at most. The hop bends twice, round the two lower
        // corners of C, half a millimetre out.
        let (from, to) = ([10.0, 20.0], [30.0, 20.0]);
        let (corners, inside) = route(&region, from, to, 0.5).unwrap();
        assert!(!inside);
        assert_eq!(edges_crossed(&region, from, &corners, to), 2);
        let out = 0.5 / 2.0_f64.sqrt();
        assert_eq!(corners.len(), 2, "{corners:?}");
        assert!(distance(corners[0], [18.0 - out, 17.0 - out]) < 1e-9);
        assert!(distance(corners[1], [22.0 + out, 17.0 - out]) < 1e-9);
    }

    /// The least distance between the travel from `from` over `corners` to
    /// `to` and the edges of `shape`.
    fn closest(shape: &Shape, from: Point, corners: &[Point], to: Point) -> f64 {
        let mut all = vec![from];
        all.extend_from_slice(corners);
        all.push(to);
        let mut least = f64::INFINITY;
        for w in all.windows(2) {
            for contour in shape {
                for (a, b) in edges(contour) {
                    least = least.min(segment_distance(w[0], w[1], a, b));
                }
            }
        }
        least
    }

    #[test]
    fn hops_keep_clear_of_islands_they_pass() {
        // Two pins with a wall between them whose top lies a hundredth of
        // a millimetre below the line between the pins' top corners.
        let region = vec![
            vec![square(0.0, 0.0, 4.0, 4.0)],
            vec![square(6.0, -3.0, 8.0, 3.99)],
            vec![square(10.0, 0.0, 14.0, 4.0)],
        ];
        let (from, to) = ([2.0, 2.0], [12.0, 2.0]);
        let (corners, inside) = route(&region, from, to, 0.5).unwrap();
        assert!(!inside);
        // Not straight from corner to corner, grazing the wall, but over it
        // with half the clearance at least.
        let least = closest(&region[1], from, &corners, to);
        assert!(least >= 0.25 - 1e-9, "{least} {corners:?}");
        assert_eq!(edges_crossed(&region, from, &corners, to), 2);
    }

    #[test]
    fn hops_between_round_pins_in_tight_gaps_stay_clear() {
        // A square tube with nine round pins in its hole, 1.6 mm apart.
        let circle = |x: f64, y: f64| -> Contour {
            (0..24)
                .map(|k| {
                    let angle = f64::from(k) * std::f64::consts::PI / 12.0;
                    [x + 3.2 * angle.cos(), y + 3.2 * angle.sin()]
                })
                .collect()
        };
        let mut hole = square(4.0, 4.0, 36.0, 36.0);
        hole.reverse();
        let mut region = vec![vec![square(0.0, 0.0, 40.0, 40.0), hole]];
        let mut centres = Vec::new();
        for y in [12.0, 20.0, 28.0] {
            for x in [12.0, 20.0, 28.0] {
                region.push(vec![circle(x, y)]);
                centres.push([x, y]);
            }
        }
        // Every pin to every other one, and the tube to every pin.
        let mut travels = Vec::new();
        for (i, &p) in centres.iter().enumerate() {
            travels.push(([2.0, 2.0 + 4.0 * i as f64], p, 0));
            for (j, &q) in centres.iter().enumerate() {
                if i != j {
                    travels.push((p, q, i + 1));
                }
            }
        }
        let clearance = 0.45;
        for (from, to, start) in travels {
            let land = region.iter().position(|s| inside(s, to)).unwrap();
            let corners = match route(&region, from, to, clearance) {
                Some((corners, _)) => corners,
                None => Vec::new(),
            };
            // No pin the travel does not start or end on comes nearer than
            // half the clearance, so it stays off its outline.
            for (s, shape) in region.iter().enumerate() {
                if s != start && s != land {
                    let least = closest(shape, from, &corners, to);
                    assert!(
                        least >= clearance / 2.0 - 1e-9,
                        "{from:?} {to:?} {corners:?} passes {s} at {least}"
                    );
                }
            }
        }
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
