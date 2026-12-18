//! Fill tool of the paint tool: the surface a bucket fill reaches from one triangle.

use std::collections::{HashMap, VecDeque};

use slicer_core::Mesh;

/// The triangles reached from triangle `start` of `mesh` over shared edges, `start` first, each once, in breadth first order. A step from a triangle to the neighbour on one of its edges is taken only if
///
/// - the angle between the face normals of the two is at most `max_angle_deg` degrees (use 180.0 or more for no limit), and
/// - the neighbour has the same state as `start` according to `state`, when `state` is `Some`.
///
/// Two triangles are neighbours when they share an edge, that is two vertex indices (compare indices, not positions). An edge shared by more than two triangles leads to all of them. A `start` outside the mesh gives an empty list. Triangles without area (zero normal) are not stepped onto.
pub(crate) fn fill_region(
    mesh: &Mesh,
    start: usize,
    max_angle_deg: f64,
    state: Option<&dyn Fn(usize) -> u64>,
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

    let start_state = state.map(|f| f(start));
    let cos_limit = max_angle_deg.to_radians().cos() - 1e-12;

    let edge_map = build_edge_map(mesh);

    let mut visited = vec![false; tri_count];
    let mut result = Vec::new();
    let mut queue = VecDeque::new();

    visited[start] = true;
    queue.push_back(start);

    while let Some(current) = queue.pop_front() {
        result.push(current);

        let Some(tri) = mesh.triangles.get(current) else {
            continue;
        };
        let current_normal = normals[current];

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
                if !angle_allowed(current_normal, next_normal, cos_limit) {
                    continue;
                }
                if let (Some(f), Some(wanted)) = (state, start_state)
                    && f(next) != wanted
                {
                    continue;
                }
                visited[next] = true;
                queue.push_back(next);
            }
        }
    }

    result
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

    #[test]
    fn cuboid_30_degrees_gives_same_face() {
        let mesh = Mesh::cuboid(10.0, 10.0, 10.0);
        for start in 0..mesh.triangles.len() {
            let region = fill_region(&mesh, start, 30.0, None);
            assert_eq!(region.len(), 2, "start {start}");
            assert_eq!(region[0], start, "start {start}");
        }
    }

    #[test]
    fn cuboid_180_degrees_gives_all_triangles() {
        let mesh = Mesh::cuboid(10.0, 10.0, 10.0);
        for start in 0..mesh.triangles.len() {
            let region = fill_region(&mesh, start, 180.0, None);
            assert_eq!(region.len(), 12, "start {start}");
            assert_eq!(region[0], start, "start {start}");
            let mut sorted = region.clone();
            sorted.sort_unstable();
            sorted.dedup();
            assert_eq!(sorted.len(), 12, "start {start}");
        }
    }

    #[test]
    fn state_filter_keeps_only_matching_triangles() {
        let mesh = Mesh::cuboid(10.0, 10.0, 10.0);
        let state = |index: usize| if index < 4 { 1 } else { 0 };
        let region = fill_region(&mesh, 0, 180.0, Some(&state));
        assert_eq!(region.first().copied(), Some(0));
        assert!(region.iter().all(|&index| index < 4));
        // The two triangles of the face of 0; the next face is not a
        // neighbour of it.
        assert_eq!(region.len(), 2);
        assert!(region.contains(&1));
    }

    #[test]
    fn start_outside_mesh_gives_empty_list() {
        let mesh = Mesh::cuboid(10.0, 10.0, 10.0);
        let region = fill_region(&mesh, 99, 180.0, None);
        assert!(region.is_empty());
    }
}
