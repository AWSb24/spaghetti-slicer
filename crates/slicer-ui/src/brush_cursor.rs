//! Where the brush of the paint tool lies on the surface: the ring that shows it.

/// Points of a ring of `radius` around `centre`, in the plane through `centre` with the unit-length-or-not face normal `normal`, `segments` points counterclockwise seen from where `normal` points, in the same coordinates as `centre` (for the plate view: model coordinates). The ring lies `lift` away from the plane along the normal so that it does not vanish in the surface. Returns an empty list when `normal` has length 0, `radius <= 0` or `segments < 3`.
pub fn ring_points(
    centre: [f64; 3],
    normal: [f64; 3],
    radius: f64,
    segments: usize,
    lift: f64,
) -> Vec<[f64; 3]> {
    if segments < 3 || radius.is_nan() || radius <= 0.0 {
        return Vec::new();
    }
    let n_len = dot(normal, normal).sqrt();
    if !n_len.is_finite() || n_len <= 0.0 {
        return Vec::new();
    }
    let n = [normal[0] / n_len, normal[1] / n_len, normal[2] / n_len];

    // Pick the coordinate axis least aligned with the normal.
    let abs = [n[0].abs(), n[1].abs(), n[2].abs()];
    let axis = if abs[0] <= abs[1] && abs[0] <= abs[2] {
        [1.0, 0.0, 0.0]
    } else if abs[1] <= abs[2] {
        [0.0, 1.0, 0.0]
    } else {
        [0.0, 0.0, 1.0]
    };

    let u_raw = cross(n, axis);
    let u_len = dot(u_raw, u_raw).sqrt();
    if !u_len.is_finite() || u_len <= 0.0 {
        return Vec::new();
    }
    let u = [u_raw[0] / u_len, u_raw[1] / u_len, u_raw[2] / u_len];
    let v = cross(n, u);

    let base = [
        centre[0] + lift * n[0],
        centre[1] + lift * n[1],
        centre[2] + lift * n[2],
    ];

    let step = std::f64::consts::TAU / segments as f64;
    let mut points = Vec::with_capacity(segments);
    for k in 0..segments {
        let t = step * k as f64;
        let (sin_t, cos_t) = t.sin_cos();
        points.push([
            base[0] + radius * (cos_t * u[0] + sin_t * v[0]),
            base[1] + radius * (cos_t * u[1] + sin_t * v[1]),
            base[2] + radius * (cos_t * u[2] + sin_t * v[2]),
        ]);
    }
    points
}

/// The height band of the height tool as the two heights it is limited by: `[z - band / 2, z + band / 2]`, with the lower one never below 0.
pub fn band_limits(z: f64, band: f64) -> [f64; 2] {
    let half = band / 2.0;
    let lower = (z - half).max(0.0);
    [lower, z + half]
}

fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    fn dist(a: [f64; 3], b: [f64; 3]) -> f64 {
        let d = [a[0] - b[0], a[1] - b[1], a[2] - b[2]];
        dot(d, d).sqrt()
    }

    #[test]
    fn ring_of_16_points() {
        let centre = [1.0, 2.0, 3.0];
        let lifted = [1.0, 2.0, 3.1];
        let pts = ring_points(centre, [0.0, 0.0, 2.0], 5.0, 16, 0.1);
        assert_eq!(pts.len(), 16);
        for p in &pts {
            assert!((dist(*p, lifted) - 5.0).abs() < 1e-9);
            assert!((p[2] - 3.1).abs() < 1e-9);
        }
        // First and fifth point are perpendicular as seen from the centre.
        let a = [
            pts[0][0] - lifted[0],
            pts[0][1] - lifted[1],
            pts[0][2] - lifted[2],
        ];
        let b = [
            pts[4][0] - lifted[0],
            pts[4][1] - lifted[1],
            pts[4][2] - lifted[2],
        ];
        assert!(dot(a, b).abs() < 1e-9);
    }

    #[test]
    fn empty_results() {
        assert!(ring_points([0.0; 3], [0.0, 0.0, 1.0], 0.0, 16, 0.0).is_empty());
        assert!(ring_points([0.0; 3], [0.0, 0.0, 1.0], 1.0, 2, 0.0).is_empty());
        assert!(ring_points([0.0; 3], [0.0, 0.0, 0.0], 1.0, 16, 0.0).is_empty());
    }

    #[test]
    fn band_limits_work() {
        assert_eq!(band_limits(10.0, 4.0), [8.0, 12.0]);
        assert_eq!(band_limits(1.0, 4.0), [0.0, 3.0]);
    }
}
