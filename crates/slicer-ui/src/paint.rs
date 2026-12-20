//! Painting triangles of a model: seams, supports and colours.

use std::sync::Arc;

use slicer_core::{Mesh, SeamPaint, SupportPaint};

use crate::camera::Mat4;
use crate::plate::{Item, Plate};
use crate::refine;
use crate::scene::Triangles;
use crate::{brush_cursor, circle, fill};

/// Colour of triangles that enforce a seam or support.
const ENFORCE: [u8; 3] = [0x2e, 0x86, 0xde];

/// Colour of triangles that block a seam or support.
const BLOCK: [u8; 3] = [0xd9, 0x3a, 0x3a];

/// Colour of an extruder the palette does not name.
const NO_COLOUR: [u8; 3] = [0x80; 3];

/// What a brush stroke writes onto triangles.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Brush {
    /// Paints for the seams; [`SeamPaint::None`] erases.
    Seam(SeamPaint),
    /// Paints for supports; [`SeamPaint::None`] erases.
    Support(SupportPaint),
    /// Gives triangles to an extruder, counted from 0.
    Colour(u32),
}

/// How a stroke picks the triangles it paints.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Tool {
    /// A sphere of the brush radius around the touched point.
    #[default]
    Brush,
    /// The surface around the touched triangle, as far as it bends less than
    /// an angle between neighbours (the bucket of Orca's "Smart fill").
    Fill,
    /// A horizontal band of the model, centred on the touched height.
    Height,
    /// The connected surface within the brush radius of the touched point
    /// that does not turn away from the touched triangle by more than 80°
    /// (Orca's "Circle"); whole triangles, no splitting.
    Circle,
    /// The connected patch of triangles around the touched one that have its
    /// state, if the patch is smaller than the gap area (Orca's "Gap fill");
    /// a larger patch, such as the whole unpainted model, is left alone.
    GapFill,
}

/// The point in model coordinates that `matrix` (rotation, uniform scale
/// and translation) maps to `point`.
pub fn to_model(matrix: &Mat4, point: [f32; 3]) -> [f64; 3] {
    let d = [0, 1, 2].map(|a| f64::from(point[a]) - f64::from(matrix[12 + a]));
    let column = |c: usize| [0, 1, 2].map(|r| f64::from(matrix[4 * c + r]));
    let length_squared = dot(column(0), column(0));
    if length_squared == 0.0 {
        return [0.0; 3];
    }
    [0, 1, 2].map(|c| dot(column(c), d) / length_squared)
}

/// The triangles a brush of `radius` mm (model coordinates) around `point`
/// paints: always `hit`, and every triangle within `radius` of `point`
/// that faces the same side as `hit`, so that the brush does not paint
/// through a thin wall.
pub fn brush_triangles(mesh: &Mesh, hit: usize, point: [f64; 3], radius: f64) -> Vec<usize> {
    let Some(hit_corners) = corners(mesh, hit) else {
        return Vec::new();
    };
    let hit_normal = normal(hit_corners);
    (0..mesh.triangles.len())
        .filter(|&index| {
            index == hit
                || corners(mesh, index).is_some_and(|triangle| {
                    dot(normal(triangle), hit_normal) > 0.0
                        && distance_to_triangle(point, triangle) <= radius
                })
        })
        .collect()
}

/// Whether a filament is set for the object or one of its parts; it then
/// overrides painted colours.
pub fn colour_locked(item: &Item) -> bool {
    item.extruder.is_some() || item.parts.iter().any(|part| part.extruder.is_some())
}

/// Paints `triangles` of the model of `item`, in its mesh and in the meshes
/// of its parts. Returns whether anything changed; only then is the model
/// copied. Colour strokes change nothing while the colour is locked.
pub fn paint(item: &mut Item, triangles: &[usize], brush: Brush) -> bool {
    if matches!(brush, Brush::Colour(_)) && colour_locked(item) {
        return false;
    }
    let mesh = &item.model.mesh;
    let changed: Vec<usize> = triangles
        .iter()
        .copied()
        .filter(|&index| index < mesh.triangles.len() && differs(mesh, index, brush))
        .collect();
    if changed.is_empty() {
        return false;
    }
    write(&mut Arc::make_mut(&mut item.model).mesh, &changed, brush);
    // The model lists the triangles of the parts one after the other, and is
    // built from the parts again when they change. Should the two ever not
    // match, the parts are left alone rather than painted in wrong places.
    let listed: usize = item
        .parts
        .iter()
        .map(|part| part.mesh.triangles.len())
        .sum();
    if listed != item.model.mesh.triangles.len() {
        return true;
    }
    let mut offset = 0;
    for part in &mut item.parts {
        let count = part.mesh.triangles.len();
        let local: Vec<usize> = changed
            .iter()
            .filter_map(|&index| index.checked_sub(offset).filter(|&local| local < count))
            .collect();
        if !local.is_empty() {
            write(Arc::make_mut(&mut part.mesh), &local, brush);
        }
        offset += count;
    }
    true
}

/// The shortest edge in mm on the bed that the rim of a brush splits.
const FINEST_EDGE: f64 = 0.2;

/// Splits the model of `item` as `split` does on its mesh, and the parts the
/// same way, so that a stroke is finer than the model's triangles (see
/// [`refine::refine`]).
fn refine_item(item: &mut Item, split: impl FnOnce(&mut Mesh) -> Vec<Vec<u8>>) {
    let listed: usize = item
        .parts
        .iter()
        .map(|part| part.mesh.triangles.len())
        .sum();
    // Parts that do not match the model could not be split with it.
    if !item.parts.is_empty() && listed != item.model.mesh.triangles.len() {
        return;
    }
    let passes = split(&mut Arc::make_mut(&mut item.model).mesh);
    for masks in passes {
        let mut offset = 0;
        for part in &mut item.parts {
            let count = part.mesh.triangles.len();
            if let Some(own) = masks.get(offset..offset + count)
                && own.iter().any(|&mask| mask != 0)
            {
                refine::split_edges(Arc::make_mut(&mut part.mesh), own);
            }
            offset += count;
        }
    }
}

/// The triangles a brush paints once its rim is fine: those facing the way of
/// `normal` whose middle lies within `radius` of `point`, and those `point`
/// lies on.
fn within_brush(mesh: &Mesh, normal_hit: [f64; 3], point: [f64; 3], radius: f64) -> Vec<usize> {
    (0..mesh.triangles.len())
        .filter(|&index| {
            corners(mesh, index).is_some_and(|triangle| {
                let [a, b, c] = triangle;
                let middle = [0, 1, 2].map(|i| (a[i] + b[i] + c[i]) / 3.0);
                let gap = sub(middle, point);
                dot(normal(triangle), normal_hit) > 0.0
                    && (dot(gap, gap) <= radius * radius
                        || distance_to_triangle(point, triangle) <= 1e-6)
            })
        })
        .collect()
}

/// What a stroke picks and how far it reaches: the tool, and its settings in
/// mm on the bed (or degrees for the fill).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Pick {
    /// How the stroke picks its triangles.
    pub tool: Tool,
    /// Radius of the brush.
    pub radius: f64,
    /// Largest angle between neighbours the fill crosses, in degrees.
    pub fill_angle: f64,
    /// The fill only crosses triangles that have the state of the first one.
    pub fill_same: bool,
    /// Thickness of the band of the height tool.
    pub band: f64,
    /// Largest area in mm² of a patch the gap filler repaints.
    pub gap_area: f64,
}

impl Pick {
    /// The brush with `radius` mm.
    pub fn sphere(radius: f64) -> Self {
        Self {
            tool: Tool::Brush,
            radius,
            fill_angle: 30.0,
            fill_same: false,
            band: 2.0,
            gap_area: 2.0,
        }
    }
}

/// What `brush` has written on triangle `index`, as a number to compare.
fn state_of(mesh: &Mesh, index: usize, brush: Brush) -> u64 {
    match brush {
        Brush::Seam(_) => mesh.seam(index) as u64,
        Brush::Support(_) => mesh.support(index) as u64,
        Brush::Colour(_) => u64::from(mesh.extruder(index)),
    }
}

/// One step of a stroke on model `index` of the plate: the pointer touches
/// triangle `hit` at `point` (model coordinates). `pick` says which triangles
/// it paints: the brush splits the triangles at its rim first (a radius of 0
/// paints the triangle `hit` as it is), the fill takes the surface around
/// `hit`, the gap filler does the same but only for a patch below its area,
/// the height tool a band of the whole model, split at its edges.
/// Returns whether anything changed; the plate then counts as changed.
pub fn stroke(
    plate: &mut Plate,
    index: usize,
    hit: usize,
    point: [f64; 3],
    pick: Pick,
    brush: Brush,
) -> bool {
    let Some(item) = plate.items.get_mut(index) else {
        return false;
    };
    if matches!(brush, Brush::Colour(_)) && colour_locked(item) {
        return false;
    }
    let scale = item.placement.scale.max(1e-6);
    let mesh = &item.model.mesh;
    let triangles = match pick.tool {
        Tool::Brush => {
            let radius = pick.radius / scale;
            let reach = brush_triangles(mesh, hit, point, radius);
            // Splitting is only worth it where the stroke changes something.
            if !reach.iter().any(|&i| differs(mesh, i, brush)) {
                return false;
            }
            match corners(mesh, hit) {
                Some(touched) if radius > 0.0 => {
                    let toward = normal(touched);
                    let resolution = (radius / 4.0).max(FINEST_EDGE / scale);
                    refine_item(item, |mesh| {
                        refine::refine(mesh, toward, point, radius, resolution, &|mesh, i| {
                            differs(mesh, i, brush)
                        })
                    });
                    within_brush(&item.model.mesh, toward, point, radius)
                }
                _ => reach,
            }
        }
        Tool::Fill => {
            if hit >= mesh.triangles.len() || !differs(mesh, hit, brush) {
                return false;
            }
            let state = |i: usize| state_of(mesh, i, brush);
            let same: Option<&dyn Fn(usize) -> u64> = pick.fill_same.then_some(&state);
            fill::fill_region(mesh, hit, pick.fill_angle, same)
        }
        Tool::GapFill => {
            if hit >= mesh.triangles.len() || !differs(mesh, hit, brush) {
                return false;
            }
            let state = |i: usize| state_of(mesh, i, brush);
            let patch = fill::fill_region(mesh, hit, 180.0, Some(&state));
            // The model is in model coordinates, the limit on the bed.
            let area: f64 = patch
                .iter()
                .filter_map(|&i| corners(mesh, i))
                .map(|[a, b, c]| {
                    let face = cross(sub(b, a), sub(c, a));
                    dot(face, face).sqrt() / 2.0
                })
                .sum::<f64>()
                * scale
                * scale;
            if patch.is_empty() || area >= pick.gap_area {
                return false;
            }
            patch
        }
        Tool::Circle => {
            let reach = circle::circle_region(mesh, hit, point, pick.radius / scale, 80.0);
            if !reach.iter().any(|&i| differs(mesh, i, brush)) {
                return false;
            }
            reach
        }
        Tool::Height => {
            let [low, high] = brush_cursor::band_limits(point[2], pick.band / scale);
            let in_band = |mesh: &Mesh, i: usize| {
                corners(mesh, i).is_some_and(|c| {
                    let z = (c[0][2] + c[1][2] + c[2][2]) / 3.0;
                    (low..=high).contains(&z)
                })
            };
            if !(0..mesh.triangles.len()).any(|i| in_band(mesh, i) && differs(mesh, i, brush)) {
                return false;
            }
            let resolution = (pick.band / scale / 4.0).max(FINEST_EDGE / scale);
            refine_item(item, |mesh| {
                refine::refine_where(mesh, resolution, &|mesh, i| {
                    differs(mesh, i, brush)
                        && corners(mesh, i).is_some_and(|c| {
                            let (lo, hi) = (0..3).fold((f64::MAX, f64::MIN), |(lo, hi), k| {
                                (lo.min(c[k][2]), hi.max(c[k][2]))
                            });
                            [low, high].iter().any(|&edge| lo < edge && edge < hi)
                        })
                })
            });
            let mesh = &item.model.mesh;
            (0..mesh.triangles.len())
                .filter(|&i| in_band(mesh, i))
                .collect()
        }
    };
    let changed = paint(item, &triangles, brush);
    if changed {
        plate.serial += 1;
    }
    changed
}

/// The painted triangles of `mesh` for the kind of `brush`, one colour per
/// state, to draw over the model. Seam and support show what is enforced
/// and blocked; colour shows every triangle in the `palette` entry of its
/// extruder. States without triangles are left out.
pub fn overlay(mesh: &Mesh, brush: Brush, palette: &[[u8; 3]]) -> Vec<([u8; 3], Triangles)> {
    let mut groups: Vec<([u8; 3], Triangles)> = Vec::new();
    for index in 0..mesh.triangles.len() {
        let state = match brush {
            Brush::Seam(_) => mesh.seam(index),
            Brush::Support(_) => mesh.support(index),
            Brush::Colour(_) => SeamPaint::None,
        };
        let colour = match (brush, state) {
            (Brush::Colour(_), _) => palette
                .get(mesh.extruder(index) as usize)
                .copied()
                .unwrap_or(NO_COLOUR),
            (_, SeamPaint::Enforce) => ENFORCE,
            (_, SeamPaint::Block) => BLOCK,
            (_, SeamPaint::None) => continue,
        };
        let Some(triangle) = corners(mesh, index) else {
            continue;
        };
        let triangle = triangle.map(|p| p.map(|c| c as f32));
        match groups.iter_mut().find(|(known, _)| *known == colour) {
            Some((_, drawn)) => drawn.push(triangle),
            None => {
                let mut drawn = Triangles::default();
                drawn.push(triangle);
                groups.push((colour, drawn));
            }
        }
    }
    groups
}

/// Whether `brush` would change triangle `index`.
fn differs(mesh: &Mesh, index: usize, brush: Brush) -> bool {
    match brush {
        Brush::Seam(paint) => mesh.seam(index) != paint,
        Brush::Support(paint) => mesh.support(index) != paint,
        Brush::Colour(extruder) => mesh.extruder(index) != extruder,
    }
}

/// Writes `brush` onto the triangles `indices` of `mesh`.
fn write(mesh: &mut Mesh, indices: &[usize], brush: Brush) {
    match brush {
        Brush::Seam(paint) => indices.iter().for_each(|&i| mesh.set_seam(i, paint)),
        Brush::Support(paint) => indices.iter().for_each(|&i| mesh.set_support(i, paint)),
        Brush::Colour(extruder) => {
            mesh.extruders.resize(mesh.triangles.len(), 0);
            for &index in indices {
                if let Some(slot) = mesh.extruders.get_mut(index) {
                    *slot = extruder;
                }
            }
        }
    }
}

/// The corners of triangle `index`, if it and its indices exist.
fn corners(mesh: &Mesh, index: usize) -> Option<[[f64; 3]; 3]> {
    let [a, b, c] = mesh
        .triangles
        .get(index)?
        .map(|i| mesh.vertices.get(i as usize).copied());
    Some([a?, b?, c?])
}

/// The face normal of a triangle, not normalised.
fn normal([a, b, c]: [[f64; 3]; 3]) -> [f64; 3] {
    cross(sub(b, a), sub(c, a))
}

/// The distance between `point` and a triangle.
pub(crate) fn distance_to_triangle(point: [f64; 3], triangle: [[f64; 3]; 3]) -> f64 {
    let gap = sub(closest_point(point, triangle), point);
    dot(gap, gap).sqrt()
}

/// The point of the triangle closest to `p`, after Ericson, Real-Time
/// Collision Detection.
fn closest_point(p: [f64; 3], [a, b, c]: [[f64; 3]; 3]) -> [f64; 3] {
    let along = |from: [f64; 3], by: [f64; 3], t: f64| [0, 1, 2].map(|i| from[i] + by[i] * t);
    let ratio = |n: f64, d: f64| if d == 0.0 { 0.0 } else { n / d };
    let (ab, ac, ap) = (sub(b, a), sub(c, a), sub(p, a));
    let (d1, d2) = (dot(ab, ap), dot(ac, ap));
    if d1 <= 0.0 && d2 <= 0.0 {
        return a;
    }
    let bp = sub(p, b);
    let (d3, d4) = (dot(ab, bp), dot(ac, bp));
    if d3 >= 0.0 && d4 <= d3 {
        return b;
    }
    let vc = d1 * d4 - d3 * d2;
    if vc <= 0.0 && d1 >= 0.0 && d3 <= 0.0 {
        return along(a, ab, ratio(d1, d1 - d3));
    }
    let cp = sub(p, c);
    let (d5, d6) = (dot(ab, cp), dot(ac, cp));
    if d6 >= 0.0 && d5 <= d6 {
        return c;
    }
    let vb = d5 * d2 - d1 * d6;
    if vb <= 0.0 && d2 >= 0.0 && d6 <= 0.0 {
        return along(a, ac, ratio(d2, d2 - d6));
    }
    let va = d3 * d6 - d5 * d4;
    if va <= 0.0 && d4 - d3 >= 0.0 && d5 - d6 >= 0.0 {
        return along(b, sub(c, b), ratio(d4 - d3, (d4 - d3) + (d5 - d6)));
    }
    let sum = va + vb + vc;
    if sum == 0.0 {
        return a;
    }
    along(along(a, ab, vb / sum), ac, vc / sum)
}

/// `a - b`.
pub(crate) fn sub(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [0, 1, 2].map(|i| a[i] - b[i])
}

/// The dot product.
pub(crate) fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

/// The cross product.
pub(crate) fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use slicer_profiles::Settings;

    use super::*;
    use crate::plate::{Model, Placement, Plate};
    use crate::project::{ProjectInfo, ProjectSettings, load_project, save_project};
    use crate::scene::model_matrix;
    use crate::settings::CommonSettings;

    fn cube() -> Mesh {
        Mesh::cuboid(10.0, 10.0, 10.0)
    }

    fn item() -> Item {
        let model = Model::from_mesh("cube", cube()).unwrap();
        Item::new(model, Placement::centered(&Settings::default()))
    }

    /// The triangles of `mesh` that lie flat at height `z`.
    fn at_height(mesh: &Mesh, z: f64) -> Vec<usize> {
        (0..mesh.triangles.len())
            .filter(|&i| {
                corners(mesh, i)
                    .unwrap()
                    .iter()
                    .all(|c| (c[2] - z).abs() < 1e-9)
            })
            .collect()
    }

    fn enforced(mesh: &Mesh) -> Vec<usize> {
        (0..mesh.triangles.len())
            .filter(|&i| mesh.support(i) == SeamPaint::Enforce)
            .collect()
    }

    #[test]
    fn brush_stays_on_the_side_it_hits() {
        let mesh = cube();
        let top = at_height(&mesh, 10.0);
        // A thin wall: the bottom is within reach but faces the other way.
        let found = brush_triangles(&mesh, top[0], [5.0, 5.0, 10.0], 20.0);
        assert!(top.iter().all(|i| found.contains(i)), "{found:?}");
        let bottom = at_height(&mesh, 0.0);
        assert!(bottom.iter().all(|i| !found.contains(i)), "{found:?}");
        assert_eq!(
            brush_triangles(&mesh, top[0], [500.0; 3], 0.0),
            vec![top[0]]
        );
        assert!(brush_triangles(&mesh, 99, [0.0; 3], 1.0).is_empty());
    }

    #[test]
    fn to_model_undoes_the_model_matrix() {
        let model = Model::from_mesh("cube", cube()).unwrap();
        let placement = Placement {
            center: [70.0, 40.0],
            rotation_deg: 30.0,
            scale: 2.0,
        };
        let m = model_matrix(&model, &placement);
        let p = [1.0_f32, -2.0, 3.0];
        let placed = [0, 1, 2].map(|r| m[r] * p[0] + m[4 + r] * p[1] + m[8 + r] * p[2] + m[12 + r]);
        let back = to_model(&m, placed);
        for a in 0..3 {
            assert!((back[a] - f64::from(p[a])).abs() < 1e-4, "{back:?}");
        }
    }

    #[test]
    fn a_stroke_copies_the_model_only_if_it_changes_something() {
        let mut item = item();
        let held = Arc::clone(&item.model);
        assert!(!paint(&mut item, &[0], Brush::Support(SeamPaint::None)));
        assert!(Arc::ptr_eq(&held, &item.model));
        assert!(paint(
            &mut item,
            &[0, 99],
            Brush::Support(SeamPaint::Enforce)
        ));
        assert_eq!(enforced(&item.model.mesh), vec![0]);
        assert!(!held.mesh.has_support_paint());
    }

    #[test]
    fn paint_survives_changes_of_the_parts() {
        let mut item = item();
        item.add_part("second", cube());
        let first = item.parts[0].mesh.triangles.len();
        let painted = [1, first + 2];
        assert!(paint(
            &mut item,
            &painted,
            Brush::Support(SeamPaint::Enforce)
        ));
        assert!(paint(&mut item, &painted, Brush::Colour(1)));
        assert_eq!(enforced(&item.parts[1].mesh), vec![2]);
        item.rebuild();
        assert_eq!(enforced(&item.model.mesh), painted);
        assert_eq!(item.model.mesh.extruder(first + 2), 1);
        let mirrored = item.model.mirrored(0, 0.0);
        assert_eq!(enforced(&mirrored.mesh), painted);
    }

    #[test]
    fn the_circle_stays_on_the_surface_it_stands_on() {
        let mut plate = Plate::default();
        plate.items.push(item());
        let mesh = &plate.items[0].model.mesh;
        let top = at_height(mesh, 10.0)[0];
        // A huge radius still does not turn the corner of the cube.
        let pick = Pick {
            tool: Tool::Circle,
            ..Pick::sphere(1000.0)
        };
        assert!(stroke(
            &mut plate,
            0,
            top,
            [0.0, 0.0, 10.0],
            pick,
            Brush::Colour(1)
        ));
        let mesh = &plate.items[0].model.mesh;
        let painted: Vec<usize> = (0..mesh.triangles.len())
            .filter(|&i| mesh.extruder(i) == 1)
            .collect();
        assert_eq!(painted, at_height(mesh, 10.0));
    }

    #[test]
    fn the_fill_takes_the_surface_it_stands_on() {
        let mut plate = Plate::default();
        plate.items.push(item());
        let mesh = &plate.items[0].model.mesh;
        let top = at_height(mesh, 10.0)[0];
        let point = [0.0, 0.0, 10.0];
        let pick = Pick {
            tool: Tool::Fill,
            fill_angle: 30.0,
            ..Pick::sphere(2.0)
        };
        assert!(stroke(&mut plate, 0, top, point, pick, Brush::Colour(1)));
        let mesh = &plate.items[0].model.mesh;
        // The whole top face and nothing else, as it was not split.
        let painted: Vec<usize> = (0..mesh.triangles.len())
            .filter(|&i| mesh.extruder(i) == 1)
            .collect();
        assert_eq!(painted, at_height(mesh, 10.0));
        // Filling again changes nothing.
        assert!(!stroke(&mut plate, 0, top, point, pick, Brush::Colour(1)));
        // No limit on the angle takes the whole cube.
        let mut all = Plate::default();
        all.items.push(item());
        let none = Pick {
            fill_angle: 180.0,
            ..pick
        };
        assert!(stroke(&mut all, 0, top, point, none, Brush::Colour(1)));
        let mesh = &all.items[0].model.mesh;
        assert!((0..mesh.triangles.len()).all(|i| mesh.extruder(i) == 1));
    }

    #[test]
    fn the_gap_filler_paints_only_small_patches() {
        /// A cube of 2 mm, each triangle 2 mm², with one triangle painted.
        fn gap_plate() -> Plate {
            let model = Model::from_mesh("cube", Mesh::cuboid(2.0, 2.0, 2.0)).unwrap();
            let item = Item::new(model, Placement::centered(&Settings::default()));
            let mut plate = Plate::default();
            plate.items.push(item);
            assert!(paint(&mut plate.items[0], &[0], Brush::Colour(1)));
            plate
        }
        let gap_pick = |gap_area: f64| Pick {
            tool: Tool::GapFill,
            gap_area,
            ..Pick::sphere(2.0)
        };
        let point = [0.0, 0.0, 1.0];
        let extruder = |plate: &Plate, index: usize| plate.items[0].model.mesh.extruder(index);

        // The one painted triangle is a patch of 2 mm², below 3 mm².
        let mut plate = gap_plate();
        let count = plate.items[0].model.mesh.triangles.len();
        assert!(stroke(
            &mut plate,
            0,
            0,
            point,
            gap_pick(3.0),
            Brush::Colour(2)
        ));
        assert_eq!(extruder(&plate, 0), 2);
        assert!((1..count).all(|i| extruder(&plate, i) == 0));

        // A limit below the area of the patch leaves it alone.
        let mut plate = gap_plate();
        let held = Arc::clone(&plate.items[0].model);
        assert!(!stroke(
            &mut plate,
            0,
            0,
            point,
            gap_pick(1.0),
            Brush::Colour(2)
        ));
        assert_eq!(extruder(&plate, 0), 1);
        assert!(Arc::ptr_eq(&held, &plate.items[0].model));

        // The unpainted rest of the cube is far too large for the filler.
        let mut plate = gap_plate();
        let held = Arc::clone(&plate.items[0].model);
        assert!(!stroke(
            &mut plate,
            0,
            1,
            point,
            gap_pick(3.0),
            Brush::Colour(2)
        ));
        assert_eq!(extruder(&plate, 1), 0);
        assert!(Arc::ptr_eq(&held, &plate.items[0].model));
    }

    #[test]
    fn the_height_tool_paints_a_band_of_the_model() {
        let mut plate = Plate::default();
        plate.items.push(item());
        let mesh = &plate.items[0].model.mesh;
        let side = (0..mesh.triangles.len())
            .find(|&i| corners(mesh, i).is_some_and(|c| c.iter().all(|p| p[0] > 4.9)))
            .unwrap();
        let pick = Pick {
            tool: Tool::Height,
            band: 2.0,
            ..Pick::sphere(2.0)
        };
        assert!(stroke(
            &mut plate,
            0,
            side,
            [5.0, 0.0, 4.0],
            pick,
            Brush::Colour(1)
        ));
        let mesh = &plate.items[0].model.mesh;
        assert!(mesh.triangles.len() > 12);
        let area = |index: usize| {
            let [a, b, c] = corners(mesh, index).unwrap();
            let n = cross(sub(b, a), sub(c, a));
            dot(n, n).sqrt() / 2.0
        };
        let painted: Vec<usize> = (0..mesh.triangles.len())
            .filter(|&i| mesh.extruder(i) == 1)
            .collect();
        // Heights 3 to 5 on the four sides, 10 mm wide each.
        let total: f64 = painted.iter().map(|&i| area(i)).sum();
        assert!((total - 4.0 * 10.0 * 2.0).abs() < 2.0, "{total}");
        for &i in &painted {
            let c = corners(mesh, i).unwrap();
            let z = (c[0][2] + c[1][2] + c[2][2]) / 3.0;
            assert!((3.0 - 1e-9..=5.0 + 1e-9).contains(&z), "{z}");
        }
    }

    #[test]
    fn a_stroke_colours_only_the_stroke() {
        let mut plate = Plate::default();
        let mut item = item();
        item.add_part("second", cube());
        plate.items.push(item);
        let mesh = &plate.items[0].model.mesh;
        let top = at_height(mesh, 10.0)[0];
        let point = [0.0, 0.0, 10.0];
        assert!(stroke(
            &mut plate,
            0,
            top,
            point,
            Pick::sphere(2.0),
            Brush::Colour(1)
        ));
        let item = &mut plate.items[0];
        let mesh = item.model.mesh.clone();
        let area = |index: usize| {
            let [a, b, c] = corners(&mesh, index).unwrap();
            let n = cross(sub(b, a), sub(c, a));
            dot(n, n).sqrt() / 2.0
        };
        let painted: f64 = (0..mesh.triangles.len())
            .filter(|&i| mesh.extruder(i) == 1)
            .map(area)
            .sum();
        // A disc of 2 mm radius, on triangles of 50 mm² before. Both cubes
        // lie on each other, the stroke goes to both.
        let disc = std::f64::consts::PI * 4.0;
        assert!(painted > disc && painted < 3.0 * disc, "{painted}");
        for index in (0..mesh.triangles.len()).filter(|&i| mesh.extruder(i) == 1) {
            let corners = corners(&mesh, index).unwrap();
            assert!(
                corners.iter().all(|c| c[0].hypot(c[1]) < 3.0),
                "{corners:?}"
            );
        }
        // The parts are split the same way: building the model from them
        // again gives the same triangles.
        item.rebuild();
        let rebuilt = &item.model.mesh;
        assert_eq!(rebuilt.extruders, mesh.extruders);
        for index in 0..mesh.triangles.len() {
            assert_eq!(corners(rebuilt, index), corners(&mesh, index));
        }
    }

    #[test]
    fn a_stroke_marks_the_plate_as_changed_and_scales_the_brush() {
        let mut plate = Plate::default();
        let mut item = item();
        item.placement.scale = 2.0;
        plate.items.push(item);
        let brush = Brush::Seam(SeamPaint::Enforce);
        let mesh = &plate.items[0].model.mesh;
        let top = at_height(mesh, 10.0)[0];
        // 8 mm on the bed are 4 mm of the model: from a corner of the top
        // only the triangles at that corner are in reach.
        let point = [-5.0, -5.0, 10.0];
        assert!(stroke(&mut plate, 0, top, point, Pick::sphere(8.0), brush));
        assert_eq!(plate.serial, 1);
        let painted = (0..12)
            .filter(|&i| plate.items[0].model.mesh.seam(i) == SeamPaint::Enforce)
            .count();
        assert!((1..12).contains(&painted), "{painted}");
        assert!(!stroke(&mut plate, 0, top, point, Pick::sphere(8.0), brush));
        assert!(!stroke(&mut plate, 5, top, point, Pick::sphere(8.0), brush));
        assert_eq!(plate.serial, 1);
    }

    #[test]
    fn strokes_reach_the_meshes_that_are_sliced() {
        let mut plate = Plate::default();
        plate.items.push(item());
        let mesh = &plate.items[0].model.mesh;
        let top = at_height(mesh, 10.0)[0];
        let point = [0.0, 0.0, 10.0];
        for brush in [
            Brush::Seam(SeamPaint::Block),
            Brush::Support(SeamPaint::Enforce),
            Brush::Colour(1),
        ] {
            assert!(stroke(&mut plate, 0, top, point, Pick::sphere(0.0), brush));
        }
        let painted = enforced(&plate.items[0].model.mesh);
        assert!(painted.contains(&top), "{painted:?}");
        let sliced = &plate.meshes()[0];
        assert_eq!(enforced(sliced), painted);
        for index in painted {
            assert_eq!(sliced.seam(index), SeamPaint::Block);
            assert_eq!(sliced.extruder(index), 1);
        }
    }

    #[test]
    fn a_set_filament_locks_the_colour() {
        let mut item = item();
        item.set_object_extruder(Some(1));
        assert!(colour_locked(&item));
        assert!(!paint(&mut item, &[0], Brush::Colour(0)));
        assert!(paint(&mut item, &[0], Brush::Seam(SeamPaint::Block)));
    }

    #[test]
    fn overlay_groups_triangles_by_state() {
        let mut mesh = cube();
        assert!(overlay(&mesh, Brush::Seam(SeamPaint::None), &[]).is_empty());
        mesh.set_seam(0, SeamPaint::Block);
        let seams = overlay(&mesh, Brush::Seam(SeamPaint::None), &[]);
        assert_eq!(seams.len(), 1);
        assert_eq!(seams[0].0, BLOCK);
        let colours = overlay(&mesh, Brush::Colour(0), &[[1, 2, 3]]);
        assert_eq!(colours.len(), 1);
        assert_eq!(colours[0].1.positions.len(), 3 * mesh.triangles.len());
    }

    #[test]
    fn a_fine_stroke_keeps_the_mesh_closed_and_survives_the_project_file() {
        // Read from a file, as users' models are: STL lists corners per
        // triangle, the reader joins them.
        let mesh =
            slicer_formats::parse_stl(include_bytes!("../../../examples/cube_20mm.stl")).unwrap();
        let before = mesh.triangles.len();
        let mut item = item();
        item.model = Arc::new(Model::from_mesh("cube", mesh).unwrap());
        let mut plate = Plate::default();
        plate.items.push(item);
        let mesh = &plate.items[0].model.mesh;
        let top = at_height(mesh, 20.0)[0];
        let [a, b, c] = corners(mesh, top).unwrap();
        let point = [0, 1, 2].map(|i| (a[i] + b[i] + c[i]) / 3.0);
        assert!(stroke(
            &mut plate,
            0,
            top,
            point,
            Pick::sphere(3.0),
            Brush::Colour(1)
        ));

        let mesh = plate.items[0].model.mesh.clone();
        assert!(mesh.triangles.len() > before);
        let edges: std::collections::HashSet<(u32, u32)> = (mesh.triangles.iter())
            .flat_map(|t| [(t[0], t[1]), (t[1], t[2]), (t[2], t[0])])
            .collect();
        assert_eq!(edges.len(), 3 * mesh.triangles.len(), "an edge twice");
        assert!(edges.iter().all(|&(a, b)| edges.contains(&(b, a))), "open");

        let slice = Settings::default();
        let settings = ProjectSettings {
            files: Vec::new(),
            common: CommonSettings::from_settings(&slice),
            edits: Default::default(),
            overrides: String::new(),
        };
        let bytes = save_project(&[&plate], &settings, &ProjectInfo::default(), &slice).unwrap();
        let (loaded, _) = load_project(&bytes).unwrap();
        let back = &loaded.plates[0].items[0].model.mesh;
        assert_eq!(back.triangles.len(), mesh.triangles.len());
        let painted = |mesh: &Mesh| {
            let mut middles: Vec<[i64; 3]> = (0..mesh.triangles.len())
                .filter(|&i| mesh.extruder(i) == 1)
                .filter_map(|i| corners(mesh, i))
                .map(|[a, b, c]| [0, 1, 2].map(|i| ((a[i] + b[i] + c[i]) * 1000.0).round() as i64))
                .collect();
            middles.sort_unstable();
            middles
        };
        assert!(!painted(&mesh).is_empty());
        assert_eq!(painted(back), painted(&mesh));
    }

    #[test]
    fn paint_of_parts_survives_the_project_file() {
        let mut item = item();
        item.add_part("second", cube());
        let first = item.parts[0].mesh.triangles.len();
        let painted = [1, first + 2];
        assert!(paint(
            &mut item,
            &painted,
            Brush::Support(SeamPaint::Enforce)
        ));
        let mut plate = Plate::default();
        plate.items.push(item);
        let slice = Settings::default();
        let settings = ProjectSettings {
            files: Vec::new(),
            common: CommonSettings::from_settings(&slice),
            edits: Default::default(),
            overrides: String::new(),
        };
        let info = ProjectInfo::default();
        let bytes = save_project(&[&plate], &settings, &info, &slice).unwrap();
        let (loaded, _) = load_project(&bytes).unwrap();
        let back = &loaded.plates[0].items[0];
        assert_eq!(enforced(&back.model.mesh), painted);
        assert_eq!(enforced(&back.parts[1].mesh), vec![2]);
    }
}
