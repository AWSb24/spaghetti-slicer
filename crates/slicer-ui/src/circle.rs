//! Circle tool of the paint tool: the surface a round brush reaches without crossing to the far side of the model.

use std::collections::{HashMap, VecDeque};

use slicer_core::Mesh;

/// The triangles reached from triangle `start` of `mesh` by a round brush, `start` first, each once, in breadth first order. The search walks over shared edges; two triangles are neighbours when they share an edge, that is two vertex indices (compare indices, not positions). An edge shared by more than two triangles leads to all of them.
///
/// A neighbour is entered only if
///
/// - the distance from its centroid to `centre` is at most `radius`,
/// - the angle between its face normal and the face normal of `start` is at most `max_angle_deg` degrees (use 180.0 or more for no limit), and
/// - it has area (non-zero normal).
///
/// `start` is part of the result even if its centroid is farther than `radius` away. A `start` outside the mesh or without area gives an empty list. A `radius` that is not positive (or NaN) gives just `start`.
pub(crate) fn circle_region(
    mesh: &Mesh,
    start: usize,
    centre: [f64; 3],
    radius: f64,
    max_angle_deg: f64,
) -> Vec<usize> {
    let tri_count = mesh.triangles.len();
    if start >= tri_count {
        return Vec::new();
    }

    let normals: Vec<[f64; 3]> = mesh
        .triangles
        .iter()
        .map(|tri| face_normal(mesh, *tri))
        .collect();

    let start_normal = normals[start];
    if is_zero(start_normal) {
        return Vec::new();
    }

    let mut result = vec![start];
    if radius.is_nan() || radius <= 0.0 {
        return result;
    }

    let cos_limit = angle_limit_cos(max_angle_deg);
    let radius_sq = radius * radius;
    let edge_map = build_edge_map(mesh);

    let mut visited = vec![false; tri_count];
    visited[start] = true;
    let mut queue = VecDeque::new();
    queue.push_back(start);

    while let Some(current) = queue.pop_front() {
        let Some(tri) = mesh.triangles.get(current) else {
            continue;
        };

        for edge in edges_of(*tri) {
            let Some(neighbours) = edge_map.get(&edge) else {
                continue;
            };
            for &next in neighbours {
                if next >= tri_count || visited[next] {
                    continue;
                }
                let next_normal = normals[next];
                if is_zero(next_normal) {
                    continue;
                }
                if !within_radius(mesh, next, centre, radius_sq) {
                    continue;
                }
                if !angle_allowed(start_normal, next_normal, cos_limit) {
                    continue;
                }
                visited[next] = true;
                result.push(next);
                queue.push_back(next);
            }
        }
    }

    result
}

/// Cosine of the allowed angle between two face normals. A limit of 180 degrees or more allows every angle, a limit of 0 degrees or less allows only parallel normals.
fn angle_limit_cos(max_angle_deg: f64) -> f64 {
    if max_angle_deg.is_nan() {
        return 1.0;
    }
    if max_angle_deg >= 180.0 {
        return -1.0;
    }
    if max_angle_deg <= 0.0 {
        return 1.0;
    }
    max_angle_deg.to_radians().cos() - 1e-12
}

/// Whether the centroid of triangle `index` lies within `radius_sq` of `centre`.
fn within_radius(mesh: &Mesh, index: usize, centre: [f64; 3], radius_sq: f64) -> bool {
    let Some(tri) = mesh.triangles.get(index) else {
        return false;
    };
    let a = vertex(mesh, tri[0]);
    let b = vertex(mesh, tri[1]);
    let c = vertex(mesh, tri[2]);
    let centroid = [
        (a[0] + b[0] + c[0]) / 3.0,
        (a[1] + b[1] + c[1]) / 3.0,
        (a[2] + b[2] + c[2]) / 3.0,
    ];
    let offset = sub(centroid, centre);
    dot(offset, offset) <= radius_sq
}

fn build_edge_map(mesh: &Mesh) -> HashMap<(u32, u32), Vec<usize>> {
    let mut map: HashMap<(u32, u32), Vec<usize>> = HashMap::new();
    for (index, tri) in mesh.triangles.iter().enumerate() {
        for edge in edges_of(*tri) {
            map.entry(edge).or_default().push(index);
        }
    }
    map
}

fn edges_of(tri: [u32; 3]) -> [(u32, u32); 3] {
    [
        edge_key(tri[0], tri[1]),
        edge_key(tri[1], tri[2]),
        edge_key(tri[2], tri[0]),
    ]
}

fn edge_key(a: u32, b: u32) -> (u32, u32) {
    if a <= b { (a, b) } else { (b, a) }
}

fn face_normal(mesh: &Mesh, tri: [u32; 3]) -> [f64; 3] {
    let a = vertex(mesh, tri[0]);
    let b = vertex(mesh, tri[1]);
    let c = vertex(mesh, tri[2]);
    cross(sub(b, a), sub(c, a))
}

fn vertex(mesh: &Mesh, index: u32) -> [f64; 3] {
    mesh.vertices
        .get(index as usize)
        .copied()
        .unwrap_or([0.0, 0.0, 0.0])
}

fn sub(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn length(a: [f64; 3]) -> f64 {
    dot(a, a).sqrt()
}

fn is_zero(a: [f64; 3]) -> bool {
    length(a) <= 0.0
}

fn angle_allowed(n1: [f64; 3], n2: [f64; 3], cos_limit: f64) -> bool {
    let len1 = length(n1);
    let len2 = length(n2);
    if len1 <= 0.0 || len2 <= 0.0 {
        return false;
    }
    dot(n1, n2) / (len1 * len2) >= cos_limit
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    /// A flat strip of `count` unit squares along x (two triangles each) plus a second strip folded 90 degrees up at the far end.
    fn folded_strip(count: usize) -> Mesh {
        let mut vertices: Vec<[f64; 3]> = Vec::new();
        for i in 0..=count {
            vertices.push([i as f64, 0.0, 0.0]);
            vertices.push([i as f64, 1.0, 0.0]);
        }
        let fold_base = vertices.len() as u32;
        vertices.push([count as f64, 0.0, 1.0]);
        vertices.push([count as f64, 1.0, 1.0]);

        let mut triangles: Vec<[u32; 3]> = Vec::new();
        for i in 0..count {
            let a = (2 * i) as u32;
            let b = (2 * i + 1) as u32;
            let c = (2 * i + 2) as u32;
            let d = (2 * i + 3) as u32;
            triangles.push([a, c, b]);
            triangles.push([b, c, d]);
        }
        let base_a = (2 * count) as u32;
        let base_b = (2 * count + 1) as u32;
        triangles.push([base_a, fold_base, base_b]);
        triangles.push([base_b, fold_base, fold_base + 1]);

        Mesh {
            vertices,
            triangles,
            ..Mesh::default()
        }
    }

    #[test]
    fn only_triangles_within_radius_on_flat_strip() {
        let mesh = folded_strip(10);
        let centre = [0.5, 0.5, 0.0];
        let radius = 1.2;
        let region = circle_region(&mesh, 0, centre, radius, 45.0);
        assert_eq!(region.first().copied(), Some(0));
        assert!(region.len() < mesh.triangles.len());
        for &index in &region {
            let tri = mesh.triangles[index];
            let a = vertex(&mesh, tri[0]);
            let b = vertex(&mesh, tri[1]);
            let c = vertex(&mesh, tri[2]);
            let centroid = [
                (a[0] + b[0] + c[0]) / 3.0,
                (a[1] + b[1] + c[1]) / 3.0,
                (a[2] + b[2] + c[2]) / 3.0,
            ];
            let offset = sub(centroid, centre);
            assert!(
                dot(offset, offset) <= radius * radius + 1e-9,
                "index {index}"
            );
        }
        // The third square of the strip is out of reach.
        assert!(!region.contains(&4));
        assert!(!region.contains(&5));
    }

    #[test]
    fn fold_blocks_with_small_angle_but_not_with_180() {
        let mesh = folded_strip(10);
        let start = 18;
        let centre = [10.0, 0.5, 0.5];
        let blocked = circle_region(&mesh, start, centre, 5.0, 45.0);
        assert_eq!(blocked.first().copied(), Some(start));
        assert!(!blocked.contains(&20));
        assert!(!blocked.contains(&21));

        let open = circle_region(&mesh, start, centre, 5.0, 180.0);
        assert!(open.contains(&20));
        assert!(open.contains(&21));
    }

    #[test]
    fn invalid_start_gives_empty() {
        let mesh = folded_strip(10);
        assert!(circle_region(&mesh, 999, [0.0, 0.0, 0.0], 5.0, 45.0).is_empty());
    }

    #[test]
    fn zero_radius_gives_only_start() {
        let mesh = folded_strip(10);
        let region = circle_region(&mesh, 3, [0.5, 0.5, 0.0], 0.0, 45.0);
        assert_eq!(region, vec![3]);
        let nan_radius = circle_region(&mesh, 3, [0.5, 0.5, 0.0], f64::NAN, 45.0);
        assert_eq!(nan_radius, vec![3]);
    }

    #[test]
    fn start_is_kept_even_outside_radius() {
        let mesh = folded_strip(10);
        let region = circle_region(&mesh, 0, [100.0, 100.0, 100.0], 1.0, 45.0);
        assert_eq!(region, vec![0]);
    }
}
