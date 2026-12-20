//! Distances between meshes and through their walls.

use slicer_core::Mesh;

/// The shortest distance found between two meshes, together with the two
/// points that realise it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Closest {
    /// The distance between the two points in millimetres.
    pub distance: f64,
    /// The point on the first mesh.
    pub on_a: [f64; 3],
    /// The point on the second mesh.
    pub on_b: [f64; 3],
}

/// A triangle with an axis-aligned bounding box around it.
#[derive(Debug, Clone, Copy)]
struct BoundedTriangle {
    corners: [[f64; 3]; 3],
    min: [f64; 3],
    max: [f64; 3],
}

/// Finds the shortest distance between the surfaces of `a` and `b` in
/// millimetres. The distance is approximated as the shortest distance
/// between every vertex of one mesh and the triangles of the other, in both
/// directions. Crossing edges without a nearby vertex are therefore only
/// approximated, and penetration is not detected. Returns `None` when either
/// mesh has no triangles.
pub fn closest_points(a: &Mesh, b: &Mesh) -> Option<Closest> {
    if a.triangles.is_empty() || b.triangles.is_empty() {
        return None;
    }
    let triangles_a = bounded_triangles(a);
    let triangles_b = bounded_triangles(b);
    if triangles_a.is_empty() || triangles_b.is_empty() {
        return None;
    }

    // Squared distance, point on `a`, point on `b`.
    let mut best: Option<(f64, [f64; 3], [f64; 3])> = None;

    let (hull_a, hull_b) = (hull(&triangles_a), hull(&triangles_b));

    // Vertices of `a` against the triangles of `b`.
    for point in used_vertices(a) {
        let limit = best.map_or(f64::INFINITY, |(squared, _, _)| squared);
        if distance_to_box_squared(point, hull_b.0, hull_b.1) >= limit {
            continue;
        }
        if let Some((squared, on_b)) = closest_to_triangles(point, &triangles_b, limit)
            && best.is_none_or(|(current, _, _)| squared < current)
        {
            best = Some((squared, point, on_b));
        }
    }

    // Vertices of `b` against the triangles of `a`.
    for point in used_vertices(b) {
        let limit = best.map_or(f64::INFINITY, |(squared, _, _)| squared);
        if distance_to_box_squared(point, hull_a.0, hull_a.1) >= limit {
            continue;
        }
        if let Some((squared, on_a)) = closest_to_triangles(point, &triangles_a, limit)
            && best.is_none_or(|(current, _, _)| squared < current)
        {
            best = Some((squared, on_a, point));
        }
    }

    best.map(|(squared, on_a, on_b)| Closest {
        distance: squared.sqrt(),
        on_a,
        on_b,
    })
}

/// The vertices that a triangle of `mesh` uses, each once.
fn used_vertices(mesh: &Mesh) -> Vec<[f64; 3]> {
    let mut used = vec![false; mesh.vertices.len()];
    for &index in mesh.triangles.iter().flatten() {
        if let Some(flag) = used.get_mut(index as usize) {
            *flag = true;
        }
    }
    mesh.vertices
        .iter()
        .zip(used)
        .filter_map(|(&vertex, used)| used.then_some(vertex))
        .collect()
}

/// The box around all of `triangles`, as its lowest and highest corner.
fn hull(triangles: &[BoundedTriangle]) -> ([f64; 3], [f64; 3]) {
    let mut min = [f64::INFINITY; 3];
    let mut max = [f64::NEG_INFINITY; 3];
    for triangle in triangles {
        for ((low, high), (&at, &to)) in min
            .iter_mut()
            .zip(max.iter_mut())
            .zip(triangle.min.iter().zip(&triangle.max))
        {
            *low = low.min(at);
            *high = high.max(to);
        }
    }
    (min, max)
}

/// Builds the triangles of `mesh` with their bounding boxes, skipping any
/// triangle whose vertices are missing.
fn bounded_triangles(mesh: &Mesh) -> Vec<BoundedTriangle> {
    let mut triangles = Vec::new();
    for triangle in &mesh.triangles {
        let mut corners = [[0.0; 3]; 3];
        let mut valid = true;
        for (slot, &index) in corners.iter_mut().zip(triangle.iter()) {
            match mesh.vertices.get(index as usize) {
                Some(&vertex) => *slot = vertex,
                None => {
                    valid = false;
                    break;
                }
            }
        }
        if !valid {
            continue;
        }
        let mut min = [f64::INFINITY; 3];
        let mut max = [f64::NEG_INFINITY; 3];
        for corner in corners {
            for ((low, high), value) in min.iter_mut().zip(max.iter_mut()).zip(corner) {
                *low = low.min(value);
                *high = high.max(value);
            }
        }
        triangles.push(BoundedTriangle { corners, min, max });
    }
    triangles
}

/// Finds the closest point to `point` on any of `triangles`, considering
/// only results closer than `limit` (squared distance). Triangles whose
/// bounding box is already at least that far away are skipped.
fn closest_to_triangles(
    point: [f64; 3],
    triangles: &[BoundedTriangle],
    limit: f64,
) -> Option<(f64, [f64; 3])> {
    let mut best: Option<(f64, [f64; 3])> = None;
    let mut bound = limit;
    for triangle in triangles {
        let box_distance = distance_to_box_squared(point, triangle.min, triangle.max);
        if box_distance >= bound {
            continue;
        }
        let closest = closest_on_triangle(point, triangle.corners);
        let squared = distance_squared(point, closest);
        if squared < bound {
            bound = squared;
            best = Some((squared, closest));
        }
    }
    best
}

/// Squared distance between `point` and the axis-aligned box from `min` to
/// `max`.
fn distance_to_box_squared(point: [f64; 3], min: [f64; 3], max: [f64; 3]) -> f64 {
    let mut sum = 0.0;
    for ((&p, &low), &high) in point.iter().zip(min.iter()).zip(max.iter()) {
        let delta = if p < low {
            low - p
        } else if p > high {
            p - high
        } else {
            0.0
        };
        sum += delta * delta;
    }
    sum
}

/// The point of triangle `[a, b, c]` closest to `p`, following Ericson,
/// *Real-Time Collision Detection*, section 5.1.5.
fn closest_on_triangle(p: [f64; 3], [a, b, c]: [[f64; 3]; 3]) -> [f64; 3] {
    let ab = sub(b, a);
    let ac = sub(c, a);
    let ap = sub(p, a);
    let d1 = dot(ab, ap);
    let d2 = dot(ac, ap);
    if d1 <= 0.0 && d2 <= 0.0 {
        return a;
    }

    let bp = sub(p, b);
    let d3 = dot(ab, bp);
    let d4 = dot(ac, bp);
    if d3 >= 0.0 && d4 <= d3 {
        return b;
    }

    let vc = d1 * d4 - d3 * d2;
    if vc <= 0.0 && d1 >= 0.0 && d3 <= 0.0 {
        let denominator = d1 - d3;
        return if denominator == 0.0 {
            a
        } else {
            along(a, b, d1 / denominator)
        };
    }

    let cp = sub(p, c);
    let d5 = dot(ab, cp);
    let d6 = dot(ac, cp);
    if d6 >= 0.0 && d5 <= d6 {
        return c;
    }

    let vb = d5 * d2 - d1 * d6;
    if vb <= 0.0 && d2 >= 0.0 && d6 <= 0.0 {
        let denominator = d2 - d6;
        return if denominator == 0.0 {
            a
        } else {
            along(a, c, d2 / denominator)
        };
    }

    let va = d3 * d6 - d5 * d4;
    if va <= 0.0 && d4 - d3 >= 0.0 && d5 - d6 >= 0.0 {
        let denominator = (d4 - d3) + (d5 - d6);
        return if denominator == 0.0 {
            b
        } else {
            along(b, c, (d4 - d3) / denominator)
        };
    }

    let total = va + vb + vc;
    if total == 0.0 {
        return a;
    }
    let v = vb / total;
    let w = vc / total;
    let [ax, ay, az] = a;
    let [abx, aby, abz] = ab;
    let [acx, acy, acz] = ac;
    [
        ax + abx * v + acx * w,
        ay + aby * v + acy * w,
        az + abz * v + acz * w,
    ]
}

/// Measures the wall thickness of `mesh` at `point` along the inward
/// direction opposite to `normal`. Returns `None` when the normal has no
/// usable length or the ray does not hit the mesh again.
pub fn wall_thickness(mesh: &Mesh, point: [f64; 3], normal: [f64; 3]) -> Option<f64> {
    let [nx, ny, nz] = normal;
    let length = (nx * nx + ny * ny + nz * nz).sqrt();
    if length < 1e-12 {
        return None;
    }
    let direction = [-nx / length, -ny / length, -nz / length];
    let [dx, dy, dz] = direction;
    let [px, py, pz] = point;
    let offset = 1e-6;
    let origin = [px + offset * dx, py + offset * dy, pz + offset * dz];
    let (_, along) = mesh.ray_hit(origin, direction)?;
    Some(along + offset)
}

fn along(from: [f64; 3], to: [f64; 3], t: f64) -> [f64; 3] {
    let [fx, fy, fz] = from;
    let [tx, ty, tz] = to;
    [fx + t * (tx - fx), fy + t * (ty - fy), fz + t * (tz - fz)]
}

fn distance_squared(a: [f64; 3], b: [f64; 3]) -> f64 {
    let difference = sub(a, b);
    dot(difference, difference)
}

fn sub(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    let [ax, ay, az] = a;
    let [bx, by, bz] = b;
    [ax - bx, ay - by, az - bz]
}

fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    let [ax, ay, az] = a;
    let [bx, by, bz] = b;
    ax * bx + ay * by + az * bz
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    fn assert_near(actual: [f64; 3], expected: [f64; 3]) {
        for (value, target) in actual.iter().zip(expected.iter()) {
            assert!((value - target).abs() < 1e-9, "{actual:?} != {expected:?}");
        }
    }

    #[test]
    fn cubes_with_a_gap_are_measured_along_x() {
        let a = Mesh::cuboid(10.0, 10.0, 10.0);
        let mut b = Mesh::cuboid(10.0, 10.0, 10.0);
        b.translate([15.0, 0.0, 0.0]);
        let closest = closest_points(&a, &b).unwrap();
        assert!((closest.distance - 5.0).abs() < 1e-9);
        // Two parallel faces face each other, so any pair of points opposite
        // each other is as close; the two lie on the faces, 5 mm apart.
        assert!((closest.on_a[0] - 10.0).abs() < 1e-9);
        assert!((closest.on_b[0] - 15.0).abs() < 1e-9);
        assert_near(
            [closest.on_a[1], closest.on_a[2], 0.0],
            [closest.on_b[1], closest.on_b[2], 0.0],
        );
    }

    #[test]
    fn diagonal_gap_is_measured_between_corners() {
        let a = Mesh::cuboid(10.0, 10.0, 10.0);
        let mut b = Mesh::cuboid(10.0, 10.0, 10.0);
        b.translate([15.0, 15.0, 15.0]);
        let closest = closest_points(&a, &b).unwrap();
        let expected = 5.0 * 3.0_f64.sqrt();
        assert!((closest.distance - expected).abs() < 1e-9);
        assert_near(closest.on_a, [10.0, 10.0, 10.0]);
        assert_near(closest.on_b, [15.0, 15.0, 15.0]);
    }

    #[test]
    fn mesh_without_triangles_has_no_distance() {
        let empty = Mesh::default();
        let cube = Mesh::cuboid(10.0, 10.0, 10.0);
        assert!(closest_points(&empty, &cube).is_none());
        assert!(closest_points(&cube, &empty).is_none());
        assert!(closest_points(&empty, &empty).is_none());
    }

    #[test]
    fn distance_is_symmetric() {
        let a = Mesh::cuboid(10.0, 10.0, 10.0);
        let mut b = Mesh::cuboid(10.0, 10.0, 10.0);
        b.translate([15.0, 15.0, 15.0]);
        let ab = closest_points(&a, &b).unwrap();
        let ba = closest_points(&b, &a).unwrap();
        assert!((ab.distance - ba.distance).abs() < 1e-9);
        assert_near(ab.on_a, ba.on_b);
        assert_near(ab.on_b, ba.on_a);
    }

    #[test]
    fn closest_on_triangle_covers_interior_edge_and_corner() {
        let triangle = [[0.0, 0.0, 0.0], [10.0, 0.0, 0.0], [0.0, 10.0, 0.0]];
        assert_near(
            closest_on_triangle([2.0, 3.0, 4.0], triangle),
            [2.0, 3.0, 0.0],
        );
        assert_near(
            closest_on_triangle([7.0, 7.0, 0.0], triangle),
            [5.0, 5.0, 0.0],
        );
        assert_near(
            closest_on_triangle([-3.0, -4.0, 0.0], triangle),
            [0.0, 0.0, 0.0],
        );
    }

    #[test]
    fn wall_thickness_measures_the_cube() {
        let cube = Mesh::cuboid(10.0, 10.0, 10.0);
        let top = [5.0, 5.0, 10.0];
        let thickness = wall_thickness(&cube, top, [0.0, 0.0, 1.0]).unwrap();
        assert!((thickness - 10.0).abs() < 1e-6);
        let scaled = wall_thickness(&cube, top, [0.0, 0.0, 3.0]).unwrap();
        assert!((scaled - 10.0).abs() < 1e-6);
        assert_eq!(wall_thickness(&cube, top, [0.0, 0.0, 0.0]), None);
        assert_eq!(
            wall_thickness(&cube, [15.0, 5.0, 10.0], [0.0, 0.0, 1.0]),
            None
        );
    }
}
