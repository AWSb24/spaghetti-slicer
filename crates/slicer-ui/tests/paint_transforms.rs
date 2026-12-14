//! UI-G04 (F3): painting stays on its surface when a model is mirrored,
//! tilted, laid on a face and placed on the bed. No operation may drop or
//! move paint, so every triangle keeps its paint and the painted face points
//! where the operation turns it.
#![allow(clippy::unwrap_used)]

use slicer_core::{Mesh, SeamPaint};
use slicer_fdm::project::placed_mesh;
use slicer_ui::plate::{Model, Placement};

/// The direction triangle `index` faces, as a unit vector.
fn normal(mesh: &Mesh, index: usize) -> [f64; 3] {
    let [a, b, c] = mesh.triangles[index].map(|i| mesh.vertices[i as usize]);
    let u = [0, 1, 2].map(|k| b[k] - a[k]);
    let v = [0, 1, 2].map(|k| c[k] - a[k]);
    let n = [
        u[1] * v[2] - u[2] * v[1],
        u[2] * v[0] - u[0] * v[2],
        u[0] * v[1] - u[1] * v[0],
    ];
    let length = n.iter().map(|x| x * x).sum::<f64>().sqrt();
    n.map(|x| x / length)
}

fn facing(mesh: &Mesh, index: usize, direction: [f64; 3]) -> bool {
    let n = normal(mesh, index);
    (0..3).all(|k| (n[k] - direction[k]).abs() < 1e-6)
}

/// A box with its face towards +X painted for seams, supports and colour.
fn painted_box() -> (Model, Vec<usize>) {
    let mut mesh = Mesh::cuboid(20.0, 10.0, 5.0);
    let face: Vec<usize> = (0..mesh.triangles.len())
        .filter(|&i| facing(&mesh, i, [1.0, 0.0, 0.0]))
        .collect();
    assert_eq!(face.len(), 2);
    mesh.extruders = vec![0; mesh.triangles.len()];
    for &i in &face {
        mesh.set_seam(i, SeamPaint::Enforce);
        mesh.set_support(i, SeamPaint::Block);
        mesh.extruders[i] = 1;
    }
    (Model::from_mesh("box", mesh).unwrap(), face)
}

/// `after` has the paint of `before`, triangle by triangle, and the painted
/// face points towards `direction`.
fn assert_paint(before: &Mesh, after: &Mesh, face: &[usize], direction: [f64; 3]) {
    assert_eq!(after.triangles.len(), before.triangles.len());
    for i in 0..before.triangles.len() {
        assert_eq!(after.seam(i), before.seam(i), "seam of triangle {i}");
        assert_eq!(
            after.support(i),
            before.support(i),
            "support of triangle {i}"
        );
        assert_eq!(
            after.extruder(i),
            before.extruder(i),
            "colour of triangle {i}"
        );
    }
    for &i in face {
        assert!(
            facing(after, i, direction),
            "triangle {i} faces {:?}, not {direction:?}",
            normal(after, i)
        );
    }
}

#[test]
fn paint_stays_on_its_face() {
    let (model, face) = painted_box();
    let check = |after: &Mesh, direction| assert_paint(&model.mesh, after, &face, direction);

    // Mirrored across the painted direction, and across it while the model
    // stands turned by a quarter, where it is the bed's Y.
    check(&model.mirrored(0, 0.0).mesh, [-1.0, 0.0, 0.0]);
    check(&model.mirrored(1, 90.0).mesh, [-1.0, 0.0, 0.0]);
    // Mirrored along another axis, the face stays where it is.
    check(&model.mirrored(2, 0.0).mesh, [1.0, 0.0, 0.0]);
    // Tipped a quarter around Y, +X points down.
    check(&model.tilted(1, 90.0, 0.0).mesh, [0.0, 0.0, -1.0]);
    // Laid on the painted face.
    check(&model.laid_on([1.0, 0.0, 0.0]).mesh, [0.0, 0.0, -1.0]);
    // Turned, scaled and moved onto the bed.
    let placement = Placement {
        center: [100.0, 80.0],
        rotation_deg: 90.0,
        scale: 2.0,
    };
    check(&placed_mesh(&model.mesh, &placement), [0.0, 1.0, 0.0]);
}
