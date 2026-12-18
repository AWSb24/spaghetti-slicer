//! Telling many points apart by whether they lie inside a set of shapes.

use slicer_core::polygon::Shape;

use crate::Point;

/// Edges of a set of shapes sorted into horizontal bands, so that testing a
/// point looks at the edges of its band only, not at every edge of the
/// shapes. Answers like [`crate::point_inside`] (even-odd), which reads
/// all edges for every point; with outlines of thousands of points and a
/// point every half millimetre of every wall that is the difference
/// between seconds and many minutes on a plate of fine models.
pub(crate) struct Locator {
    low: f64,
    /// Height of a band.
    band: f64,
    /// Per band the edges (start, end) that reach into it.
    edges: Vec<Vec<[Point; 2]>>,
}

impl Locator {
    pub(crate) fn new(shapes: &[Shape]) -> Self {
        let all = || shapes.iter().flatten();
        let (mut low, mut high) = (f64::INFINITY, f64::NEG_INFINITY);
        let mut count = 0;
        for contour in all() {
            count += contour.len();
            for p in contour {
                low = low.min(p[1]);
                high = high.max(p[1]);
            }
        }
        if count == 0 {
            return Self {
                low: 0.0,
                band: 1.0,
                edges: Vec::new(),
            };
        }
        // About four edges per band, at most 4096 bands.
        let bands = (count / 4).clamp(1, 4096);
        let band = ((high - low) / bands as f64).max(1e-9);
        let mut edges = vec![Vec::new(); bands];
        let at = |y: f64| (((y - low) / band) as usize).min(bands - 1);
        for contour in all() {
            for (i, &p) in contour.iter().enumerate() {
                let q = contour[(i + 1) % contour.len()];
                if p[1] == q[1] {
                    continue;
                }
                let (from, to) = (at(p[1].min(q[1])), at(p[1].max(q[1])));
                for list in &mut edges[from..=to] {
                    list.push([p, q]);
                }
            }
        }
        Self { low, band, edges }
    }

    /// Whether `point` lies inside the shapes (even-odd).
    pub(crate) fn contains(&self, point: Point) -> bool {
        let Some(last) = self.edges.len().checked_sub(1) else {
            return false;
        };
        let index = (point[1] - self.low) / self.band;
        // Outside the bands no edge crosses the point's row; NaN too.
        if !(index >= 0.0 && index <= (last + 1) as f64) {
            return false;
        }
        let mut inside = false;
        for &[p, q] in &self.edges[(index as usize).min(last)] {
            if (p[1] > point[1]) != (q[1] > point[1])
                && point[0] < p[0] + (point[1] - p[1]) / (q[1] - p[1]) * (q[0] - p[0])
            {
                inside = !inside;
            }
        }
        inside
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ring(centre: Point, radius: f64, points: usize) -> Vec<Point> {
        (0..points)
            .map(|i| {
                let a = i as f64 / points as f64 * std::f64::consts::TAU;
                [centre[0] + radius * a.cos(), centre[1] + radius * a.sin()]
            })
            .collect()
    }

    #[test]
    fn it_answers_like_the_plain_test() {
        // A disc with a hole and a second disc beside it.
        let shapes: Vec<Shape> = vec![
            vec![ring([0.0, 0.0], 10.0, 500), ring([0.0, 0.0], 4.0, 300)],
            vec![ring([30.0, 5.0], 6.0, 200)],
        ];
        let locator = Locator::new(&shapes);
        for i in 0..80 {
            for j in 0..60 {
                let p = [-15.0 + i as f64 * 0.7, -12.0 + j as f64 * 0.41];
                assert_eq!(
                    locator.contains(p),
                    crate::point_inside(&shapes, p),
                    "{p:?}"
                );
            }
        }
    }

    #[test]
    fn nothing_is_inside_no_shapes() {
        assert!(!Locator::new(&[]).contains([0.0, 0.0]));
        assert!(!Locator::new(&[]).contains([f64::NAN, 0.0]));
    }
}
