//! Seams set by hand: triangles of the model painted to take the seam or
//! to keep it away (`Mesh::seams`), and points given in the settings
//! (`seam_points`).
//!
//! Every layer cuts the painted triangles that reach into it (from half a
//! layer below its cutting height to half a layer above) with its plane,
//! at the cutting height or, for a triangle that ends within the layer, at
//! its nearest end. That gives short lines along the outline of the layer.
//! A wall loop follows the lines it passes within `reach`: its points
//! nearest to the lines of `enforce`, and those up to a line width farther
//! away, may take the seam; those as near to the lines of `block` may not.
//! The seam rule (`seam_position`) then picks among the points left. Where
//! a painted line meets a long straight piece of wall, the point of the
//! wall nearest to the middle of the line is added to the loop, so that the
//! seam can go there.
//!
//! Without painting the seam goes to the point of each wall loop nearest
//! to the nearest of the `seam_points`, a point added to the loop where
//! needed. Painting to enforce wins over the points; painting to block
//! keeps the seam away from both.
// ponytail: the reach is the same for every object (the wall count of the
// plate's settings plus one, in line widths), and the middle of a painted
// line stands for all of it when points are added to the loop.

use slicer_core::polygon::distance;
use slicer_core::{Mesh, Point, SeamPaint};

/// Points of a loop closer than this (mm) to a point that should be added
/// take its place instead.
const SAME_POINT: f64 = 1e-6;

/// Where the seams of the wall loops of one layer go.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct SeamMarks {
    /// Lines where triangles painted to take the seam meet the layer.
    pub(crate) enforce: Vec<[Point; 2]>,
    /// Lines where triangles painted to keep the seam away meet the layer.
    pub(crate) block: Vec<[Point; 2]>,
    /// The points of `seam_points`.
    pub(crate) points: Vec<Point>,
    /// How far from a painted line a wall loop may pass and still follow
    /// it, in mm.
    pub(crate) reach: f64,
    /// Where the wall loops of the layer below started, for
    /// `seam_position = aligned`.
    pub(crate) below: Vec<Point>,
    /// What of the layer hangs over nothing; seams keep off it where the
    /// loop leaves room.
    pub(crate) hanging: Vec<slicer_core::polygon::Shape>,
}

/// No marks: every loop starts where `seam_position` says.
pub(crate) static NO_MARKS: SeamMarks = SeamMarks {
    enforce: Vec::new(),
    block: Vec::new(),
    points: Vec::new(),
    reach: 0.0,
    below: Vec::new(),
    hanging: Vec::new(),
};

/// The marks of every layer, cut at `cut_heights` with the `heights` of
/// the layers; empty if no triangle of `mesh` is painted and there are no
/// `points`.
pub(crate) fn layer_marks(
    mesh: &Mesh,
    cut_heights: &[f64],
    heights: &[f64],
    points: &[Point],
    reach: f64,
) -> Vec<SeamMarks> {
    if !mesh.has_seam_paint() && points.is_empty() {
        return Vec::new();
    }
    let mut marks: Vec<SeamMarks> = (0..cut_heights.len())
        .map(|_| SeamMarks {
            points: points.to_vec(),
            reach,
            ..SeamMarks::default()
        })
        .collect();
    let half = heights.iter().copied().fold(0.0, f64::max) / 2.0;
    for (index, triangle) in mesh.triangles.iter().enumerate() {
        let paint = mesh.seam(index);
        if paint == SeamPaint::None {
            continue;
        }
        let corners = triangle.map(|i| mesh.vertices[i as usize]);
        let low = corners.iter().map(|c| c[2]).fold(f64::INFINITY, f64::min);
        let high = corners
            .iter()
            .map(|c| c[2])
            .fold(f64::NEG_INFINITY, f64::max);
        let first = cut_heights.partition_point(|&z| z < low - half);
        for layer in first..cut_heights.len() {
            let (z, h) = (cut_heights[layer], heights[layer] / 2.0);
            if z - h > high {
                break;
            }
            if z + h < low {
                continue;
            }
            let lines = plane_lines(corners, z.clamp(low, high));
            let into = match paint {
                SeamPaint::Enforce => &mut marks[layer].enforce,
                _ => &mut marks[layer].block,
            };
            into.extend(lines);
        }
    }
    marks
}

/// Where the triangle `corners` meets the plane at height `z`: nothing, a
/// point (as a line of no length), a line, or its three edges if it lies
/// in the plane.
fn plane_lines(corners: [[f64; 3]; 3], z: f64) -> Vec<[Point; 2]> {
    let mut on: Vec<Point> = Vec::new();
    for k in 0..3 {
        let (a, b) = (corners[k], corners[(k + 1) % 3]);
        if a[2] == z {
            on.push([a[0], a[1]]);
        }
        if (a[2] - z) * (b[2] - z) < 0.0 {
            let t = (z - a[2]) / (b[2] - a[2]);
            on.push([a[0] + t * (b[0] - a[0]), a[1] + t * (b[1] - a[1])]);
        }
    }
    match on[..] {
        [] => Vec::new(),
        [p] => vec![[p, p]],
        [p, q] => vec![[p, q]],
        _ => (0..on.len())
            .map(|k| [on[k], on[(k + 1) % on.len()]])
            .collect(),
    }
}

/// Distance from `p` to the line from `a` to `b`, and the nearest point
/// of the line.
fn nearest_on(p: Point, [a, b]: [Point; 2]) -> (f64, Point) {
    let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
    let length2 = dx * dx + dy * dy;
    let t = if length2 == 0.0 {
        0.0
    } else {
        (((p[0] - a[0]) * dx + (p[1] - a[1]) * dy) / length2).clamp(0.0, 1.0)
    };
    let q = [a[0] + t * dx, a[1] + t * dy];
    (distance(p, q), q)
}

/// Which points of a wall loop may take its seam, after [`restrict`]
/// added points to it.
pub(crate) struct Restriction {
    /// For every point of the loop: may it take the seam?
    pub(crate) allowed: Vec<bool>,
    /// For every point of the loop: was it added? Added points that do not
    /// take the seam are removed again by [`Restriction::finish`].
    added: Vec<bool>,
}

impl Restriction {
    /// Removes the added points of `points` except the one at `start` and
    /// says where `start` is then.
    pub(crate) fn finish(&self, points: &mut Vec<Point>, start: usize) -> usize {
        let before = (0..start).filter(|&j| self.added[j]).count();
        let mut index = 0;
        points.retain(|_| {
            index += 1;
            index - 1 == start || !self.added[index - 1]
        });
        start - before
    }
}

/// Prepares the closed wall loop `points` of line width `width` for its
/// seam: adds the points of the loop nearest to the painted lines that
/// take the seam and to the nearest of the seam points, and says which
/// points may take the seam. `None`, with the loop unchanged, where the
/// marks do not reach the loop.
pub(crate) fn restrict(
    marks: &SeamMarks,
    points: &mut Vec<Point>,
    width: f64,
) -> Option<Restriction> {
    if points.is_empty()
        || marks.enforce.is_empty() && marks.block.is_empty() && marks.points.is_empty()
    {
        return None;
    }
    // Only the lines near the loop count.
    let (mut low, mut high) = (points[0], points[0]);
    for p in points.iter() {
        low = [low[0].min(p[0]), low[1].min(p[1])];
        high = [high[0].max(p[0]), high[1].max(p[1])];
    }
    let reach = marks.reach;
    let near_box = |[a, b]: &[Point; 2]| {
        a[0].min(b[0]) <= high[0] + reach
            && a[0].max(b[0]) >= low[0] - reach
            && a[1].min(b[1]) <= high[1] + reach
            && a[1].max(b[1]) >= low[1] - reach
    };
    let enforce: Vec<[Point; 2]> = marks
        .enforce
        .iter()
        .filter(|l| near_box(l))
        .copied()
        .collect();
    let block: Vec<[Point; 2]> = marks
        .block
        .iter()
        .filter(|l| near_box(l))
        .copied()
        .collect();
    let mut added = vec![false; points.len()];
    for line in &enforce {
        let middle = [
            (line[0][0] + line[1][0]) / 2.0,
            (line[0][1] + line[1][1]) / 2.0,
        ];
        add_nearest(points, &mut added, middle, Some(reach));
    }
    // The seam point nearest to the loop.
    let target = marks
        .points
        .iter()
        .map(|&s| (loop_distance(points, s), s))
        .fold(None, |best: Option<(f64, Point)>, (d, s)| match best {
            Some((b, _)) if b <= d => best,
            _ => Some((d, s)),
        })
        .map(|(_, s)| s);
    if let Some(target) = target {
        add_nearest(points, &mut added, target, None);
    }
    // The points following the lines, or `None` if the loop passes none
    // of them within the reach.
    let near = |lines: &[[Point; 2]]| -> Option<Vec<bool>> {
        let d: Vec<f64> = points
            .iter()
            .map(|&p| {
                lines
                    .iter()
                    .map(|&line| nearest_on(p, line).0)
                    .fold(f64::INFINITY, f64::min)
            })
            .collect();
        let least = d.iter().copied().fold(f64::INFINITY, f64::min);
        (least <= reach).then(|| d.iter().map(|&x| x <= least + width).collect())
    };
    let mut allowed = match near(&block) {
        // A loop painted all over to block takes its seam anyway.
        Some(blocked) if !blocked.iter().all(|&b| b) => blocked.iter().map(|&b| !b).collect(),
        _ => vec![true; points.len()],
    };
    if let Some(enforced) = near(&enforce) {
        let both: Vec<bool> = (0..points.len())
            .map(|j| enforced[j] && allowed[j])
            .collect();
        allowed = if both.iter().any(|&b| b) {
            both
        } else {
            enforced
        };
    } else if let Some(target) = target {
        let at = (0..points.len())
            .filter(|&j| allowed[j])
            .fold(None, |best: Option<usize>, j| match best {
                Some(b) if distance(points[b], target) <= distance(points[j], target) => best,
                _ => Some(j),
            });
        allowed = (0..points.len()).map(|j| Some(j) == at).collect();
    } else if allowed.iter().all(|&a| a) {
        // Nothing reaches the loop; nothing was added to it either.
        return None;
    }
    Some(Restriction { allowed, added })
}

/// Distance from `p` to the closed loop `points`.
fn loop_distance(points: &[Point], p: Point) -> f64 {
    let n = points.len();
    (0..n)
        .map(|k| nearest_on(p, [points[k], points[(k + 1) % n]]).0)
        .fold(f64::INFINITY, f64::min)
}

/// Adds to the closed loop `points` its point nearest to `target`, unless
/// that is one of its points already or farther away than `limit`; marks
/// it in `added`.
fn add_nearest(points: &mut Vec<Point>, added: &mut Vec<bool>, target: Point, limit: Option<f64>) {
    let n = points.len();
    let mut best = (0, f64::INFINITY, target);
    for k in 0..n {
        let (d, q) = nearest_on(target, [points[k], points[(k + 1) % n]]);
        if d < best.1 {
            best = (k, d, q);
        }
    }
    let (k, d, q) = best;
    if limit.is_some_and(|limit| d > limit)
        || distance(q, points[k]) <= SAME_POINT
        || distance(q, points[(k + 1) % n]) <= SAME_POINT
    {
        return;
    }
    points.insert(k + 1, q);
    added.insert(k + 1, true);
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    fn square() -> Vec<Point> {
        vec![[0.0, 0.0], [20.0, 0.0], [20.0, 20.0], [0.0, 20.0]]
    }

    fn marks() -> SeamMarks {
        SeamMarks {
            reach: 1.5,
            ..SeamMarks::default()
        }
    }

    #[test]
    fn a_plane_cuts_a_triangle_into_a_line() {
        let corners = [[0.0, 0.0, 0.0], [10.0, 0.0, 0.0], [0.0, 0.0, 10.0]];
        let lines = plane_lines(corners, 5.0);
        assert_eq!(lines, vec![[[5.0, 0.0], [0.0, 0.0]]]);
        // At its lowest edge, the edge; at its top, a point.
        assert_eq!(plane_lines(corners, 0.0), vec![[[0.0, 0.0], [10.0, 0.0]]]);
        assert_eq!(plane_lines(corners, 10.0), vec![[[0.0, 0.0], [0.0, 0.0]]]);
        assert!(plane_lines(corners, 11.0).is_empty());
    }

    #[test]
    fn painted_lines_reach_the_layers_they_pass() {
        // A cube with a triangle of its front face (y = 0) painted to take
        // the seam and one of its right face to keep it away; both reach
        // from the bottom to the top.
        let mut cube = Mesh::cuboid(10.0, 10.0, 10.0);
        cube.set_seam(5, SeamPaint::Enforce);
        cube.set_seam(9, SeamPaint::Block);
        let cuts: Vec<f64> = (0..10).map(|i| i as f64 + 0.5).collect();
        let heights = vec![1.0; 10];
        let all = layer_marks(&cube, &cuts, &heights, &[], 1.0);
        assert_eq!(all.len(), 10);
        for marks in &all {
            assert_eq!(marks.enforce.len(), 1);
            assert_eq!(marks.block.len(), 1);
            for p in marks.enforce[0] {
                assert_eq!(p[1], 0.0);
            }
        }
        // Without painting or points there is nothing.
        let plain = Mesh::cuboid(10.0, 10.0, 10.0);
        assert!(layer_marks(&plain, &cuts, &heights, &[], 1.0).is_empty());
    }

    #[test]
    fn enforcing_adds_the_nearest_point_of_a_long_wall() {
        let mut points = square();
        let mut marks = marks();
        // Painted on the front, near x = 7, just outside the loop.
        marks.enforce = vec![[[6.5, -0.2], [7.5, -0.2]]];
        let restriction = restrict(&marks, &mut points, 0.4).unwrap();
        assert_eq!(points.len(), 5);
        assert_eq!(points[1], [7.0, 0.0]);
        let allowed: Vec<usize> = (0..5).filter(|&j| restriction.allowed[j]).collect();
        assert_eq!(allowed, [1]);
        // Starting there keeps the added point; the others go again.
        let start = restriction.finish(&mut points, 1);
        assert_eq!((start, points.len()), (1, 5));
    }

    #[test]
    fn unused_added_points_are_removed() {
        let mut points = square();
        let mut marks = marks();
        marks.enforce = vec![[[6.5, -0.2], [7.5, -0.2]], [[20.2, 10.0], [20.2, 11.0]]];
        let restriction = restrict(&marks, &mut points, 0.4).unwrap();
        assert_eq!(points.len(), 6);
        let start = restriction.finish(&mut points, 3);
        assert_eq!(
            points,
            vec![
                [0.0, 0.0],
                [20.0, 0.0],
                [20.0, 10.5],
                [20.0, 20.0],
                [0.0, 20.0]
            ]
        );
        assert_eq!(start, 2);
    }

    #[test]
    fn blocking_keeps_the_seam_away() {
        let mut points = square();
        let mut marks = marks();
        // The rear left corner is blocked.
        marks.block = vec![[[-0.2, 19.0], [-0.2, 20.2]], [[-0.2, 20.2], [1.0, 20.2]]];
        let restriction = restrict(&marks, &mut points, 0.4).unwrap();
        assert_eq!(points, square());
        assert_eq!(restriction.allowed, [true, true, true, false]);
        // Far away, painting changes nothing.
        let mut far = marks.clone();
        far.block = vec![[[50.0, 50.0], [51.0, 50.0]]];
        assert!(restrict(&far, &mut points, 0.4).is_none());
        assert!(restrict(&NO_MARKS, &mut points, 0.4).is_none());
    }

    #[test]
    fn the_nearest_seam_point_sets_the_seam() {
        let mut points = square();
        let mut marks = marks();
        marks.points = vec![[100.0, 100.0], [-3.0, 12.0]];
        let restriction = restrict(&marks, &mut points, 0.4).unwrap();
        assert_eq!(points[4], [0.0, 12.0]);
        let allowed: Vec<usize> = (0..5).filter(|&j| restriction.allowed[j]).collect();
        assert_eq!(allowed, [4]);
    }
}
