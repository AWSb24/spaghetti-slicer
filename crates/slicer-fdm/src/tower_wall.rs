//! Prime tower wall outlines, ported from Orca Slicer (AGPL-3.0):
//! `src/libslic3r/GCode/WipeTower2.cpp` and `src/libslic3r/GCode/WipeTower.cpp`,
//! commit `73b509bae6e2c43388be1c17ec69117b35bbc3fa`.

use slicer_core::Shapes;
use slicer_core::polygon::{self, Point, sin_cos_degrees};

/// Parameters of the rib (diagonal) walls of a prime tower.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct RibWall {
    /// Total width of a rib rectangle.
    pub rib_width: f64,
    /// Extra length added to each rib beyond the square diagonal.
    pub extra_rib_length: f64,
    /// Whether the outer contour gets rounded corners.
    pub fillet: bool,
}

/// Minimum rib depth for a tower of the given `height`, linearly interpolated.
pub(crate) fn least_depth(height: f64) -> f64 {
    const TABLE: [(f64, f64); 4] = [(5.0, 5.0), (100.0, 20.0), (250.0, 40.0), (350.0, 60.0)];
    if height <= TABLE[0].0 {
        return TABLE[0].1;
    }
    for pair in TABLE.windows(2) {
        let (h0, d0) = pair[0];
        let (h1, d1) = pair[1];
        if height <= h1 {
            return d0 + (d1 - d0) * (height - h0) / (h1 - h0);
        }
    }
    TABLE[TABLE.len() - 1].1
}

/// Outline of the square tower cross-section plus its two diagonal ribs.
pub(crate) fn rib_outline(center: Point, side: f64, z: f64, height: f64, wall: &RibWall) -> Shapes {
    let diagonal = side * 2f64.sqrt();
    let mut len = diagonal;
    if side < least_depth(height) {
        len = len.max(least_depth(height) * 2f64.sqrt());
    }
    len += wall.extra_rib_length;
    len = len.max(diagonal);
    let width = wall.rib_width.min(side / 2.0);
    let e = if height > 0.0 {
        (len - diagonal) / 2.0 * (height - z).abs() / height
    } else {
        0.0
    };

    let square = square_outline(center, side);
    let half = width / 2.0;
    let mut result = square.clone();
    for sign in [1.0, -1.0] {
        // Direction of the diagonal, extended by `e` at both ends.
        let dir: [f64; 2] = [sign, 1.0];
        let norm = (dir[0] * dir[0] + dir[1] * dir[1]).sqrt();
        let u = [dir[0] / norm, dir[1] / norm];
        let n = [-u[1], u[0]];
        let reach = diagonal / 2.0 + e;
        let a = [center[0] - u[0] * reach, center[1] - u[1] * reach];
        let b = [center[0] + u[0] * reach, center[1] + u[1] * reach];
        let rect = vec![
            [a[0] - n[0] * half, a[1] - n[1] * half],
            [b[0] - n[0] * half, b[1] - n[1] * half],
            [b[0] + n[0] * half, b[1] + n[1] * half],
            [a[0] + n[0] * half, a[1] + n[1] * half],
        ];
        result = polygon::union(&result, &vec![vec![rect]]);
    }

    if wall.fillet {
        let rounded: Shapes = result
            .iter()
            .map(|shape| {
                let mut out = shape.clone();
                if let Some(first) = out.first_mut() {
                    *first = round_corners(first);
                }
                out
            })
            .collect();
        result = polygon::union(&rounded, &square);
    }
    result
}

/// Counter-clockwise square outline of the given `side` around `center`.
fn square_outline(center: Point, side: f64) -> Shapes {
    let h = side / 2.0;
    vec![vec![vec![
        [center[0] - h, center[1] - h],
        [center[0] + h, center[1] - h],
        [center[0] + h, center[1] + h],
        [center[0] - h, center[1] + h],
    ]]]
}

/// Replaces sharp corners of `contour` by quadratic Bezier approximations.
///
/// Orca draws a circular arc here; a quadratic Bezier is used as an
/// approximation of that arc.
fn round_corners(contour: &[Point]) -> Vec<Point> {
    let n = contour.len();
    if n < 3 {
        return contour.to_vec();
    }
    let mut out = Vec::with_capacity(n * 4);
    for i in 0..n {
        let a = contour[(i + n - 1) % n];
        let b = contour[i];
        let c = contour[(i + 1) % n];
        let ab_raw = [b[0] - a[0], b[1] - a[1]];
        let bc_raw = [c[0] - b[0], c[1] - b[1]];
        let lab = (ab_raw[0] * ab_raw[0] + ab_raw[1] * ab_raw[1]).sqrt();
        let lbc = (bc_raw[0] * bc_raw[0] + bc_raw[1] * bc_raw[1]).sqrt();
        if lab == 0.0 || lbc == 0.0 {
            out.push(b);
            continue;
        }
        let ab = [ab_raw[0] / lab, ab_raw[1] / lab];
        let bc = [bc_raw[0] / lbc, bc_raw[1] / lbc];
        let cos = ab[0] * bc[0] + ab[1] * bc[1];
        if cos.abs() < 3f64.sqrt() / 2.0 {
            let d = 2f64.min(lab / 2.1).min(lbc / 2.1);
            let left = [b[0] - ab[0] * d, b[1] - ab[1] * d];
            let right = [b[0] + bc[0] * d, b[1] + bc[1] * d];
            for k in 0..=8 {
                let t = f64::from(k) / 8.0;
                let s = 1.0 - t;
                out.push([
                    s * s * left[0] + 2.0 * s * t * b[0] + t * t * right[0],
                    s * s * left[1] + 2.0 * s * t * b[1] + t * t * right[1],
                ]);
            }
        } else {
            out.push(b);
        }
    }
    out
}

/// Outline of the square tower cross-section plus the conical support.
pub(crate) fn cone_outline(center: Point, side: f64, z: f64, height: f64, angle: f64) -> Shapes {
    let (s, c) = sin_cos_degrees(angle / 2.0);
    let tan = s / c;
    let big = tan * height;
    let r = tan * (height - z);

    let w = 0.66 * side;
    let diag = (w / 2.0).hypot(side / 2.0);
    let scale = if big > diag {
        let sn = 0.5 * side / diag;
        let tn = side / w;
        let t = (big - diag) * sn;
        (w / 2.0 + t / tn + t * tn) / (w / 2.0)
    } else {
        1.0
    };

    let square = square_outline(center, side);
    if angle > 0.0 && r > side / 2.0 + 0.01 {
        let a0 = ((side / 2.0) / r).asin().to_degrees();
        let mut upper = Vec::with_capacity(41);
        for k in 0..=40 {
            let a = a0 + (180.0 - 2.0 * a0) * f64::from(k) / 40.0;
            let (sa, ca) = sin_cos_degrees(a);
            upper.push([center[0] + r * ca / scale, center[1] + r * sa]);
        }
        let lower: Vec<Point> = upper
            .iter()
            .rev()
            .map(|p| [p[0], 2.0 * center[1] - p[1]])
            .collect();
        let mut result = polygon::union(&square, &vec![vec![upper]]);
        result = polygon::union(&result, &vec![vec![lower]]);
        result
    } else {
        square
    }
}

/// Rotates `point` counter-clockwise about `center` by `degrees`.
pub(crate) fn turned(point: Point, center: Point, degrees: f64) -> Point {
    if degrees == 0.0 {
        return point;
    }
    let (s, c) = sin_cos_degrees(degrees);
    let dx = point[0] - center[0];
    let dy = point[1] - center[1];
    [center[0] + dx * c - dy * s, center[1] + dx * s + dy * c]
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Bounding box of all points of all shapes.
    fn bounds(shapes: &Shapes) -> (f64, f64, f64, f64) {
        let mut min_x = f64::MAX;
        let mut max_x = f64::MIN;
        let mut min_y = f64::MAX;
        let mut max_y = f64::MIN;
        for shape in shapes {
            for contour in shape {
                for p in contour {
                    min_x = min_x.min(p[0]);
                    max_x = max_x.max(p[0]);
                    min_y = min_y.min(p[1]);
                    max_y = max_y.max(p[1]);
                }
            }
        }
        (min_x, max_x, min_y, max_y)
    }

    #[test]
    fn least_depth_table() {
        assert_eq!(least_depth(1.0), 5.0);
        assert_eq!(least_depth(100.0), 20.0);
        assert_eq!(least_depth(175.0), 30.0);
        assert_eq!(least_depth(500.0), 60.0);
    }

    #[test]
    fn rib_outline_extends_square() {
        let wall = RibWall {
            rib_width: 2.0,
            extra_rib_length: 0.0,
            fillet: false,
        };
        let shapes = rib_outline([0.0, 0.0], 20.0, 0.0, 10.0, &wall);
        assert_eq!(shapes.len(), 1);
        let (min_x, max_x, min_y, max_y) = bounds(&shapes);
        // The ribs reach past every side, by less than their width.
        for over in [max_x - 10.0, -10.0 - min_x, max_y - 10.0, -10.0 - min_y] {
            assert!(over > 0.0 && over < wall.rib_width, "{over}");
        }
    }

    #[test]
    fn rib_outline_extra_length_shrinks_with_z() {
        let wall = RibWall {
            rib_width: 2.0,
            extra_rib_length: 10.0,
            fillet: false,
        };
        let low = rib_outline([0.0, 0.0], 20.0, 0.0, 10.0, &wall);
        let high = rib_outline([0.0, 0.0], 20.0, 10.0, 10.0, &wall);
        let (_, low_max, _, _) = bounds(&low);
        let (_, high_max, _, _) = bounds(&high);
        assert!(low_max > high_max);
    }

    #[test]
    fn cone_outline_zero_angle_is_square() {
        let shapes = cone_outline([0.0, 0.0], 20.0, 0.0, 100.0, 0.0);
        assert_eq!(shapes.len(), 1);
        let (min_x, max_x, min_y, max_y) = bounds(&shapes);
        assert!((min_x + 10.0).abs() < 1e-9);
        assert!((max_x - 10.0).abs() < 1e-9);
        assert!((min_y + 10.0).abs() < 1e-9);
        assert!((max_y - 10.0).abs() < 1e-9);
    }

    #[test]
    fn cone_outline_tapers_with_z() {
        let low = cone_outline([0.0, 0.0], 20.0, 0.0, 100.0, 30.0);
        let high = cone_outline([0.0, 0.0], 20.0, 90.0, 100.0, 30.0);
        let (low_min_x, low_max_x, low_min_y, low_max_y) = bounds(&low);
        let (high_min_x, high_max_x, high_min_y, high_max_y) = bounds(&high);
        assert!(low_max_y - low_min_y > high_max_y - high_min_y);
        assert!((low_max_x - low_min_x - 20.0).abs() < 1e-6);
        assert!((high_max_x - high_min_x - 20.0).abs() < 1e-6);
    }

    #[test]
    fn turned_rotates_counter_clockwise() {
        let p = turned([1.0, 0.0], [0.0, 0.0], 90.0);
        assert!(p[0].abs() < 1e-9);
        assert!((p[1] - 1.0).abs() < 1e-9);
        assert_eq!(turned([1.0, 2.0], [0.0, 0.0], 0.0), [1.0, 2.0]);
    }
}
