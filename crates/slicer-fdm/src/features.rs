//! Extruders of single line types (`outer_wall_extruder` and the like),
//! like Orca Slicer's filaments for features: what the settings name goes
//! before the extruder of the object or part, and painting goes before
//! the settings.

use slicer_core::Shapes;
use slicer_core::polygon::{self, Point};
use slicer_profiles::Settings;

use crate::{PathKind, Work, line_length};

/// The settings that name the extruder of a line type, with their values.
pub(crate) fn named(settings: &Settings) -> [(&'static str, u32); 7] {
    [
        ("outer_wall_extruder", settings.outer_wall_extruder),
        ("inner_wall_extruder", settings.inner_wall_extruder),
        ("sparse_infill_extruder", settings.sparse_infill_extruder),
        ("solid_infill_extruder", settings.solid_infill_extruder),
        ("top_surface_extruder", settings.top_surface_extruder),
        ("bottom_surface_extruder", settings.bottom_surface_extruder),
        ("brim_extruder", settings.brim_extruder),
    ]
}

/// The extruder `settings` give lines of `kind`, counted from 0; `None`
/// where that of the object or part prints them, also for a number the
/// printer does not have.
pub(crate) fn extruder_of(settings: &Settings, kind: PathKind) -> Option<u32> {
    let number = match kind {
        PathKind::OuterWall => settings.outer_wall_extruder,
        PathKind::InnerWall => settings.inner_wall_extruder,
        // Gap fill lies between the walls.
        PathKind::GapFill if settings.wall_loops > 1 => settings.inner_wall_extruder,
        PathKind::GapFill => settings.outer_wall_extruder,
        PathKind::SparseInfill => settings.sparse_infill_extruder,
        PathKind::SolidInfill | PathKind::Bridge => settings.solid_infill_extruder,
        PathKind::TopSurface | PathKind::Ironing => settings.top_surface_extruder,
        PathKind::BottomSurface => settings.bottom_surface_extruder,
        PathKind::Brim => settings.brim_extruder,
        _ => 0,
    };
    let has = settings.extruder_count > 1 && number <= settings.extruder_count;
    (number > 0 && has).then(|| number - 1)
}

/// The work of a region that prints with `own`, shared out to the
/// extruders of its line types; each keeps its pieces in their order. A
/// loop or line of which most lies in `painted` stays with `own`.
pub(crate) fn split(
    work: Vec<Work>,
    own: u32,
    settings: &Settings,
    painted: &Shapes,
) -> Vec<(u32, Vec<Work>)> {
    if named(settings).iter().all(|&(_, number)| number == 0) {
        return vec![(own, work)];
    }
    let mut out: Vec<(u32, Vec<Work>)> = Vec::new();
    for piece in work {
        for (tool, piece) in split_piece(piece, own, settings, painted) {
            match out.iter_mut().find(|(t, _)| *t == tool) {
                Some((_, pieces)) => pieces.push(piece),
                None => out.push((tool, vec![piece])),
            }
        }
    }
    out
}

fn split_piece(piece: Work, own: u32, settings: &Settings, painted: &Shapes) -> Vec<(u32, Work)> {
    // Where the elements of `kind` go, unless painted.
    let other = |kind| extruder_of(settings, kind).filter(|&tool| tool != own);
    let inner = |pieces: Vec<Work>| split(pieces, own, settings, painted).into_iter();
    match piece {
        Work::Loops(loops, kind, min_length, seam) => match other(kind) {
            Some(tool) => part(loops, own, tool, painted, |l| (l.clone(), true))
                .into_iter()
                .map(|(t, loops)| (t, Work::Loops(loops, kind, min_length, seam)))
                .collect(),
            None => vec![(own, Work::Loops(loops, kind, min_length, seam))],
        },
        Work::Lines(lines, kind, join) => match other(kind) {
            Some(tool) => part(lines, own, tool, painted, |l| (l.to_vec(), false))
                .into_iter()
                .map(|(t, lines)| (t, Work::Lines(lines, kind, join)))
                .collect(),
            None => vec![(own, Work::Lines(lines, kind, join))],
        },
        Work::Ordered(lines, kind) => match other(kind) {
            Some(tool) => part(lines, own, tool, painted, |l| (l.to_vec(), false))
                .into_iter()
                .map(|(t, lines)| (t, Work::Ordered(lines, kind)))
                .collect(),
            None => vec![(own, Work::Ordered(lines, kind))],
        },
        Work::Polylines(lines, kind, join) => match other(kind) {
            Some(tool) => part(lines, own, tool, painted, |l| (l.clone(), false))
                .into_iter()
                .map(|(t, lines)| (t, Work::Polylines(lines, kind, join)))
                .collect(),
            None => vec![(own, Work::Polylines(lines, kind, join))],
        },
        Work::Centred(lines, kind) => match other(kind) {
            Some(tool) => part(lines, own, tool, painted, |l| (l.0.clone(), l.1))
                .into_iter()
                .map(|(t, lines)| (t, Work::Centred(lines, kind)))
                .collect(),
            None => vec![(own, Work::Centred(lines, kind))],
        },
        // Only supports come in islands.
        islands @ Work::Islands(..) => vec![(own, islands)],
        Work::Combined(pieces, height) => inner(pieces)
            .map(|(t, pieces)| (t, Work::Combined(pieces, height)))
            .collect(),
        Work::Widths(pieces, widths) => inner(pieces)
            .map(|(t, pieces)| (t, Work::Widths(pieces, widths)))
            .collect(),
        Work::Staggered(pieces, by) => inner(pieces)
            .map(|(t, pieces)| (t, Work::Staggered(pieces, by)))
            .collect(),
    }
}

/// `elements` for `tool`, but those mostly in `painted` for `own`, in
/// their order; without the empty one. `line` gives the points of an
/// element and whether it is closed.
fn part<T>(
    elements: Vec<T>,
    own: u32,
    tool: u32,
    painted: &Shapes,
    line: impl Fn(&T) -> (Vec<Point>, bool),
) -> Vec<(u32, Vec<T>)> {
    let (kept, moved): (Vec<T>, Vec<T>) = elements.into_iter().partition(|element| {
        !painted.is_empty() && {
            let (points, closed) = line(element);
            mostly_inside(points, closed, painted)
        }
    });
    [(own, kept), (tool, moved)]
        .into_iter()
        .filter(|(_, elements)| !elements.is_empty())
        .collect()
}

/// Whether more than half of the line lies in `area`.
fn mostly_inside(mut points: Vec<Point>, closed: bool, area: &Shapes) -> bool {
    if closed && let Some(&first) = points.first() {
        points.push(first);
    }
    let length = line_length(&points, false);
    let inside: f64 = polygon::clip_polylines(area, &[points])
        .iter()
        .map(|piece| line_length(piece, false))
        .sum();
    inside > 0.5 * length
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use std::collections::BTreeSet;

    use slicer_core::{Diagnostics, Mesh};

    use super::*;
    use crate::{Toolpaths, generate_reporting};

    /// Three extruders, room for the prime tower, and `pairs` set.
    fn settings(pairs: &[(&str, &str)]) -> Settings {
        let mut settings = Settings::default();
        let tower = [
            ("extruder_count", "3"),
            ("prime_tower_x", "150"),
            ("prime_tower_y", "150"),
        ];
        settings
            .set_all(tower.iter().chain(pairs).copied())
            .unwrap();
        settings
    }

    fn slice(mesh: &Mesh, settings: &Settings) -> (Toolpaths, Diagnostics) {
        let mut diagnostics = Diagnostics::new();
        let toolpaths = generate_reporting(mesh, settings, &mut diagnostics).unwrap();
        (toolpaths, diagnostics)
    }

    /// The extruders that print lines of `kind`.
    fn of(toolpaths: &Toolpaths, kind: PathKind) -> BTreeSet<u32> {
        (toolpaths.layers.iter())
            .flat_map(|layer| &layer.paths)
            .filter(|path| path.kind == kind)
            .map(|path| path.extruder)
            .collect()
    }

    #[test]
    fn line_types_print_with_their_extruders() {
        let cube = Mesh::cuboid(20.0, 20.0, 4.0);
        let settings = settings(&[
            ("sparse_infill_extruder", "2"),
            ("top_surface_extruder", "3"),
        ]);
        let (toolpaths, diagnostics) = slice(&cube, &settings);
        assert!(diagnostics.is_empty(), "{:?}", diagnostics.codes());
        assert_eq!(of(&toolpaths, PathKind::SparseInfill), [1].into());
        assert_eq!(of(&toolpaths, PathKind::TopSurface), [2].into());
        assert_eq!(of(&toolpaths, PathKind::OuterWall), [0].into());
        assert_eq!(of(&toolpaths, PathKind::InnerWall), [0].into());
        assert_eq!(of(&toolpaths, PathKind::SolidInfill), [0].into());
        assert!(!of(&toolpaths, PathKind::PrimeTower).is_empty());
    }

    #[test]
    fn walls_and_first_layer_can_have_their_own() {
        let cube = Mesh::cuboid(20.0, 20.0, 2.0);
        let settings = settings(&[
            ("outer_wall_extruder", "2"),
            ("bottom_surface_extruder", "3"),
        ]);
        let (toolpaths, _) = slice(&cube, &settings);
        assert_eq!(of(&toolpaths, PathKind::OuterWall), [1].into());
        assert_eq!(of(&toolpaths, PathKind::InnerWall), [0].into());
        assert_eq!(of(&toolpaths, PathKind::BottomSurface), [2].into());
    }

    #[test]
    fn the_brim_prints_with_its_extruder_once() {
        let cube = Mesh::cuboid(20.0, 20.0, 2.0);
        let pairs = [("brim_width", "3"), ("skirt_loops", "1")];
        let (plain, _) = slice(&cube, &settings(&pairs));
        let mut pairs = pairs.to_vec();
        pairs.push(("brim_extruder", "2"));
        let (toolpaths, _) = slice(&cube, &settings(&pairs));
        assert_eq!(of(&toolpaths, PathKind::Brim), [1].into());
        assert_eq!(of(&toolpaths, PathKind::Skirt), [0].into());
        let brims = |t: &Toolpaths| {
            (t.layers[0].paths.iter())
                .filter(|path| path.kind == PathKind::Brim)
                .count()
        };
        assert_eq!(brims(&toolpaths), brims(&plain));
    }

    #[test]
    fn painted_faces_keep_their_extruder() {
        let mut cube = Mesh::cuboid(20.0, 20.0, 4.0);
        // The face at x = 0 is painted with the second extruder.
        cube.extruders = (cube.triangles.iter())
            .map(|t| {
                let on_face = t.iter().all(|&v| cube.vertices[v as usize][0] < 1e-9);
                u32::from(on_face)
            })
            .collect();
        let settings = settings(&[("outer_wall_extruder", "3")]);
        let (toolpaths, _) = slice(&cube, &settings);
        // The painted face stays in its colour, the rest of the outer wall
        // takes the one of the setting.
        assert_eq!(of(&toolpaths, PathKind::OuterWall), [1, 2].into());
    }

    #[test]
    fn painted_colours_reach_as_deep_as_the_settings_say() {
        let mut cube = Mesh::cuboid(20.0, 20.0, 2.0);
        cube.extruders = (cube.triangles.iter())
            .map(|t| u32::from(t.iter().all(|&v| cube.vertices[v as usize][0] < 1e-9)))
            .collect();
        // How far in from the painted face its colour is printed, on the
        // second and third layer.
        let reach = |pairs: &[(&str, &str)]| {
            let (toolpaths, _) = slice(&cube, &settings(pairs));
            let points = |index: usize, painted: bool| {
                (toolpaths.layers[index].paths.iter())
                    .filter(move |p| p.kind != PathKind::PrimeTower && p.kind != PathKind::Skirt)
                    .filter(move |p| (p.extruder == 1) == painted)
                    .flat_map(|p| p.points.iter().map(|q| q[0]))
            };
            [1, 2].map(|index| {
                let left =
                    (points(index, false).chain(points(index, true))).fold(f64::INFINITY, f64::min);
                points(index, true).fold(left, f64::max) - left
            })
        };
        let [a, b] = reach(&[]);
        assert!(a < 1.0 && b < 1.0, "{a} {b}");
        let [a, b] = reach(&[("mmu_segmented_region_max_width", "3")]);
        assert!(a > 2.0 && b > 2.0, "{a} {b}");
        let [a, b] = reach(&[
            ("mmu_segmented_region_max_width", "3"),
            ("mmu_segmented_region_interlocking_depth", "6"),
        ]);
        assert!(a > 2.0 && a < 3.0 && b > 5.0, "{a} {b}");
    }

    #[test]
    fn a_change_of_filament_at_a_height_prints_everything_above_it() {
        let cube = Mesh::cuboid(20.0, 20.0, 4.0);
        let settings = settings(&[("sparse_infill_extruder", "2"), ("extruder_changes", "2:3")]);
        let (toolpaths, _) = slice(&cube, &settings);
        for layer in toolpaths.layers.iter().filter(|layer| layer.z > 2.0) {
            let model = (layer.paths.iter()).filter(|p| p.kind != PathKind::PrimeTower);
            assert!(model.map(|p| p.extruder).all(|e| e == 2), "z {}", layer.z);
        }
    }

    #[test]
    fn an_extruder_the_printer_lacks_is_reported_and_left() {
        let cube = Mesh::cuboid(20.0, 20.0, 2.0);
        let settings = settings(&[("inner_wall_extruder", "4")]);
        let (toolpaths, diagnostics) = slice(&cube, &settings);
        assert_eq!(diagnostics.codes(), ["slicing.missing_feature_extruder"]);
        assert_eq!(of(&toolpaths, PathKind::InnerWall), [0].into());
    }
}
