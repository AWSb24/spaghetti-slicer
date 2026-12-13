//! Reading Wavefront OBJ files: the vertices (`v`) and faces (`f`) of every
//! object as one mesh. OBJ has no unit; its numbers are taken as
//! millimetres. Texture coordinates, normals, materials, groups and curves
//! are left out.
// ponytail: a face with more than three corners is cut into a fan from its
// first corner, which is right for convex faces (what exporters write);
// a concave face would get triangles outside it.

use slicer_core::{Diagnostic, Mesh};

/// Whether `bytes` look like an OBJ file: text with a vertex line (`v x y
/// z`) and a face line near the start, and not an ASCII STL file.
pub fn looks_like_obj(bytes: &[u8]) -> bool {
    let head = String::from_utf8_lossy(&bytes[..bytes.len().min(64 << 10)]);
    if head.trim_start().starts_with("solid") || head.contains('\0') {
        return false;
    }
    let starts = |prefix: &str| {
        head.lines()
            .any(|line| line.trim_start().starts_with(prefix))
    };
    starts("v ") && (starts("f ") || bytes.len() > head.len())
}

/// An error at line `line`.
fn error(code: &'static str, message: &str, line: usize) -> Diagnostic {
    Diagnostic::error(code, format!("line {line}: {message}")).with("line", line)
}

/// Reads an OBJ file.
///
/// # Errors
///
/// `model.invalid_vertex` for a vertex without three numbers,
/// `model.non_finite` for one that is not finite, `model.invalid_index`
/// for a face with fewer than three corners or one naming a vertex that
/// does not exist, `model.no_triangles` for a file without faces; each
/// with the line.
pub fn parse_obj(bytes: &[u8]) -> Result<Mesh, Diagnostic> {
    let text = String::from_utf8_lossy(bytes);
    let mut mesh = Mesh::default();
    // Faces with the line they come from, by index from 0 (negative
    // indices are resolved where they stand).
    let mut faces: Vec<(usize, Vec<i64>)> = Vec::new();
    for (number, line) in text.lines().enumerate() {
        let number = number + 1;
        let line = line.split('#').next().unwrap_or("");
        let mut words = line.split_whitespace();
        match words.next() {
            Some("v") => {
                let mut coordinates = [0.0; 3];
                for slot in &mut coordinates {
                    *slot = words
                        .next()
                        .and_then(|word| word.parse::<f64>().ok())
                        .ok_or_else(|| {
                            error(
                                "model.invalid_vertex",
                                "a vertex needs three numbers",
                                number,
                            )
                        })?;
                }
                if coordinates.iter().any(|c| !c.is_finite()) {
                    return Err(error("model.non_finite", "a vertex is not finite", number));
                }
                mesh.vertices.push(coordinates);
            }
            Some("f") => {
                let count = mesh.vertices.len() as i64;
                let corners = words
                    .map(|word| {
                        let index: i64 = word.split('/').next()?.parse().ok()?;
                        match index {
                            0 => None,
                            i if i < 0 => Some(count + i),
                            i => Some(i - 1),
                        }
                    })
                    .collect::<Option<Vec<i64>>>()
                    .filter(|corners| corners.len() >= 3)
                    .ok_or_else(|| {
                        error(
                            "model.invalid_index",
                            "a face needs three or more vertex numbers",
                            number,
                        )
                    })?;
                faces.push((number, corners));
            }
            _ => {}
        }
    }
    let count = mesh.vertices.len() as i64;
    for (number, corners) in faces {
        if corners.iter().any(|&c| c < 0 || c >= count) {
            return Err(error(
                "model.invalid_index",
                "a face names a vertex that does not exist",
                number,
            ));
        }
        for k in 1..corners.len() - 1 {
            let triangle = [corners[0], corners[k], corners[k + 1]].map(|c| c as u32);
            if triangle[0] != triangle[1]
                && triangle[1] != triangle[2]
                && triangle[0] != triangle[2]
            {
                mesh.triangles.push(triangle);
            }
        }
    }
    if mesh.triangles.is_empty() {
        return Err(Diagnostic::error(
            "model.no_triangles",
            "the OBJ file has no faces",
        ));
    }
    Ok(mesh)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    const CUBE: &str = "# a cube
o cube
v 0 0 0
v 10 0 0
v 10 10 0
v 0 10 0
v 0 0 10
v 10 0 10
v 10 10 10
v 0 10 10
vn 0 0 1
f 1//1 4//1 3//1 2//1
f 5/1 6/1 7/1 8/1
f 1 2 6 5
f 2 3 7 6
f -5 -1 -2 -6
f 4 1 5 8
";

    #[test]
    fn faces_with_more_corners_and_relative_indices() {
        assert!(looks_like_obj(CUBE.as_bytes()));
        let mesh = parse_obj(CUBE.as_bytes()).unwrap();
        assert_eq!(mesh.triangles.len(), 12);
        assert_eq!(mesh.open_edge_count(), 0);
        assert!((mesh.signed_volume() - 1000.0).abs() < 1e-9);
    }

    #[test]
    fn broken_files_say_where() {
        let cases = [
            ("v 1 2\nf 1 2 3\n", "model.invalid_vertex", "1"),
            (
                "v 0 0 0\nv 1 0 0\nv 0 1 0\nf 1 2\n",
                "model.invalid_index",
                "4",
            ),
            (
                "v 0 0 0\nv 1 0 0\nv 0 1 0\nf 1 2 9\n",
                "model.invalid_index",
                "4",
            ),
            ("v 0 0 0\nv 1 0 nan\n", "model.non_finite", "2"),
            ("v 0 0 0\n", "model.no_triangles", ""),
        ];
        for (text, code, line) in cases {
            let error = parse_obj(text.as_bytes()).unwrap_err();
            assert_eq!(error.code, code, "{text}");
            assert_eq!(error.context.get("line").map_or("", String::as_str), line);
        }
        assert!(!looks_like_obj(b"solid cube\nfacet normal 0 0 1\n"));
        let mut state = 7;
        for _ in 0..500 {
            if let Ok(mesh) = parse_obj(&crate::mutate(CUBE.as_bytes(), &mut state)) {
                let count = mesh.vertices.len() as u32;
                assert!(mesh.triangles.iter().flatten().all(|&v| v < count));
            }
        }
    }
}
