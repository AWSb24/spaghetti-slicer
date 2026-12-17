//! Flush-into-support handling for multi-colour printing.
//!
//! After a filament change the nozzle still holds a mixture of the old and the
//! new filament. Instead of dumping that mixture into a prime tower or an
//! infill-only purge object, paths that are still to be printed on the current
//! layer can be printed first, with the new filament. They soak up the mixed
//! colour and are hidden inside the support structure, the sparse infill or the
//! object itself.
//!
//! This module provides the volume estimate used to decide how much has to be
//! soaked up and the reordering pass that moves those paths directly behind the
//! filament change.
//!
//! Which paths may soak follows `WipingExtrusions` of Orca Slicer (AGPL-3.0),
//! src/libslic3r/GCode/ToolOrdering.cpp, commit
//! 73b509bae6e2c43388be1c17ec69117b35bbc3fa; the moving of the paths is our
//! own.

use crate::{Layer, Path, PathKind};
use slicer_profiles::Settings;

/// What of a path may soak up a filament change, from the settings of its
/// object.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Soak {
    /// Support and support interface paths may soak.
    pub support: bool,
    /// Sparse infill paths may soak.
    pub infill: bool,
    /// All paths of the object may soak.
    pub object: bool,
}

/// Returns true if the given path may soak up a filament change.
///
/// Prime tower, skirt and brim paths never soak. Support paths soak when
/// `soak.support` is set and no dedicated support extruder is configured, and
/// support interface paths soak when `soak.support` is set and no dedicated
/// support interface extruder is configured. Sparse infill soaks when
/// `soak.infill` or `soak.object` is set, every other path soaks when
/// `soak.object` is set.
fn soaks(path: &Path, settings: &Settings, soak: Soak) -> bool {
    match path.kind {
        PathKind::PrimeTower | PathKind::Skirt | PathKind::Brim => false,
        PathKind::Support => soak.support && settings.support_extruder == 0,
        PathKind::SupportInterface => soak.support && settings.support_interface_extruder == 0,
        PathKind::SparseInfill => soak.infill || soak.object,
        _ => soak.object,
    }
}

/// Estimates the extruded volume of a path in cubic millimetres.
///
/// The length of the polyline through the path points (including the closing
/// segment for closed paths) is multiplied by the cross section of the
/// extruded bead. The bead is modelled as a rectangle of width `w` and height
/// `h` with the two upper corners rounded off, which gives the cross section
/// `(w - h * (1 - PI / 4)) * h`. Returns 0 if that cross section is not
/// positive.
fn volume(path: &Path, layer_height: f64, line_width: f64) -> f64 {
    let w = path.width.unwrap_or(line_width);
    let h = path.height.unwrap_or(layer_height);
    let section = (w - h * (1.0 - std::f64::consts::FRAC_PI_4)) * h;
    if section <= 0.0 {
        return 0.0;
    }

    let mut length = 0.0;
    for pair in path.points.windows(2) {
        let dx = pair[1][0] - pair[0][0];
        let dy = pair[1][1] - pair[0][1];
        length += (dx * dx + dy * dy).sqrt();
    }
    if path.closed
        && let (Some(first), Some(last)) = (path.points.first(), path.points.last())
    {
        let dx = first[0] - last[0];
        let dy = first[1] - last[1];
        length += (dx * dx + dy * dy).sqrt();
    }

    length * section
}

/// Returns the volume of the paths that soak up the filament change.
///
/// `paths` are the paths that follow a filament change, in print order.
/// Leading prime tower paths are skipped, then the volumes of the consecutive
/// paths that soak are added up. The sum stops at the first path that does not
/// soak. `soak_of` gives the soak settings of the object a path belongs to.
pub fn soaked_up(
    paths: &[Path],
    layer_height: f64,
    settings: &Settings,
    soak_of: impl Fn(&Path) -> Soak,
) -> f64 {
    let mut total = 0.0;
    let mut started = false;
    for path in paths {
        if !started && path.kind == PathKind::PrimeTower {
            continue;
        }
        started = true;
        if !soaks(path, settings, soak_of(path)) {
            break;
        }
        total += volume(path, layer_height, settings.line_width);
    }
    total
}

/// A change that paths were moved behind.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Soaked {
    /// Index of the layer the change happened on.
    pub layer: usize,
    /// The extruder the change went to.
    pub extruder: u32,
    /// The volume of the paths that were moved behind the change.
    pub volume: f64,
}

/// Moves paths behind filament changes so they soak up the mixed colour.
///
/// All paths of all layers are walked in print order while remembering the
/// extruder of the previous path across layer boundaries. Whenever the
/// extruder changes, the paths that may soak up the change are moved directly
/// behind the change, assigned to the new extruder and stripped of their
/// travel moves, until the volume needed by `purge` is reached. `purge` is
/// called with the previous and the new extruder and returns the volume that
/// has to be flushed. `soak_of` gives the soak settings of the object a path
/// belongs to.
///
/// The candidates are taken in the order they stand in the layer: first the
/// paths before the change that soak and were not moved by an earlier change,
/// then the paths behind the change that soak, except sparse infill of an
/// object that may not soak as a whole, because that infill would print before
/// its walls. Returns one [`Soaked`] entry for every change that moved
/// something.
pub(crate) fn into_parts(
    layers: &mut [Layer],
    settings: &Settings,
    soak_of: impl Fn(&Path) -> Soak,
    purge: impl Fn(u32, u32) -> f64,
) -> Vec<Soaked> {
    let mut previous: Option<u32> = None;
    let mut soaked = Vec::new();

    for (index, layer) in layers.iter_mut().enumerate() {
        let layer_height = layer.height;
        let mut moved = vec![false; layer.paths.len()];
        let mut i = 0;
        while i < layer.paths.len() {
            let e = layer.paths[i].extruder;
            let from = match previous {
                Some(from) if from != e => from,
                _ => {
                    previous = Some(e);
                    i += 1;
                    continue;
                }
            };
            // Skip the prime tower paths that are printed with the new
            // filament right after the change.
            let mut at = i;
            while at < layer.paths.len()
                && layer.paths[at].kind == PathKind::PrimeTower
                && layer.paths[at].extruder == e
            {
                at += 1;
            }

            let need = purge(from, e);
            if need > 0.0 {
                // The candidates, in the order they stand in the layer.
                let mut candidates: Vec<usize> = Vec::new();
                for (j, path) in layer.paths.iter().enumerate().take(i) {
                    if !moved[j] && soaks(path, settings, soak_of(path)) {
                        candidates.push(j);
                    }
                }
                for (j, path) in layer.paths.iter().enumerate().skip(at) {
                    let soak = soak_of(path);
                    if path.kind == PathKind::SparseInfill && !soak.object {
                        continue;
                    }
                    if soaks(path, settings, soak) {
                        candidates.push(j);
                    }
                }

                let mut chosen: Vec<usize> = Vec::new();
                let mut sum = 0.0;
                for j in candidates {
                    if sum >= need {
                        break;
                    }
                    sum += volume(&layer.paths[j], layer_height, settings.line_width);
                    chosen.push(j);
                }

                if !chosen.is_empty() {
                    let mut taken: Vec<Path> = Vec::with_capacity(chosen.len());
                    for &j in chosen.iter().rev() {
                        taken.push(layer.paths.remove(j));
                        moved.remove(j);
                    }
                    taken.reverse();
                    for path in &mut taken {
                        path.extruder = e;
                        path.travel.clear();
                        path.travel_inside = false;
                    }

                    let before = chosen.iter().filter(|&&j| j < at).count();
                    let insert = at - before;
                    let count = taken.len();
                    for (offset, path) in taken.into_iter().enumerate() {
                        layer.paths.insert(insert + offset, path);
                        moved.insert(insert + offset, true);
                    }

                    // The paths that now directly follow a gap left by a
                    // removal, and the path following the inserted block, start
                    // a new extrusion run, so their travel moves are stale.
                    for &j in &chosen {
                        let gap = if j < at { j } else { j - before };
                        if let Some(next) = layer.paths.get_mut(gap) {
                            next.travel.clear();
                            next.travel_inside = false;
                        }
                    }
                    if let Some(next) = layer.paths.get_mut(insert + count) {
                        next.travel.clear();
                        next.travel_inside = false;
                    }

                    soaked.push(Soaked {
                        layer: index,
                        extruder: e,
                        volume: sum,
                    });

                    // Continue behind the inserted block.
                    previous = Some(e);
                    i = insert + count;
                    continue;
                }
            }

            previous = Some(layer.paths[i].extruder);
            i += 1;
        }
    }

    soaked
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::field_reassign_with_default)]

    use super::*;

    /// Builds a straight path of the given kind and extruder, running from
    /// `[0, 0]` to `[len, 0]`.
    fn path(kind: PathKind, extruder: u32, len: f64) -> Path {
        Path {
            kind,
            points: vec![[0.0, 0.0], [len, 0.0]],
            closed: false,
            travel_inside: true,
            extruder,
            object: 0,
            width: None,
            height: None,
            travel: vec![[1.0, 1.0]],
            hanging: false,
            overhang: 0,
            loop_length: None,
        }
    }

    fn layer(paths: Vec<Path>) -> Layer {
        Layer {
            z: 0.2,
            height: 0.2,
            spiral: false,
            paths,
        }
    }

    /// Soak settings that allow only support paths to soak.
    fn support_only() -> impl Fn(&Path) -> Soak {
        |_: &Path| Soak {
            support: true,
            ..Soak::default()
        }
    }

    #[test]
    fn support_moves_behind_the_change_after_the_prime_tower() {
        let mut settings = Settings::default();
        settings.support_extruder = 0;
        settings.line_width = 0.4;

        let mut layers = vec![layer(vec![
            path(PathKind::OuterWall, 1, 10.0),
            path(PathKind::PrimeTower, 2, 5.0),
            path(PathKind::OuterWall, 2, 10.0),
            path(PathKind::Support, 1, 10.0),
        ])];

        into_parts(&mut layers, &settings, support_only(), |_, _| 1.0);

        let kinds: Vec<PathKind> = layers[0].paths.iter().map(|p| p.kind).collect();
        assert_eq!(
            kinds,
            vec![
                PathKind::OuterWall,
                PathKind::PrimeTower,
                PathKind::Support,
                PathKind::OuterWall,
            ]
        );

        let support = &layers[0].paths[2];
        assert_eq!(support.extruder, 2);
        assert!(support.travel.is_empty());
        assert!(!support.travel_inside);

        // The path following the moved block lost its travel moves too.
        let following = &layers[0].paths[3];
        assert!(following.travel.is_empty());
        assert!(!following.travel_inside);
    }

    #[test]
    fn stops_once_the_needed_volume_is_reached() {
        let mut settings = Settings::default();
        settings.support_extruder = 0;
        settings.line_width = 0.4;

        let mut layers = vec![layer(vec![
            path(PathKind::OuterWall, 1, 10.0),
            path(PathKind::OuterWall, 2, 10.0),
            path(PathKind::Support, 1, 10.0),
            path(PathKind::Support, 1, 10.0),
            path(PathKind::Support, 1, 10.0),
        ])];

        // Enough for exactly one of the three support paths.
        let one = volume(&path(PathKind::Support, 1, 10.0), 0.2, 0.4);
        into_parts(&mut layers, &settings, support_only(), |_, _| one);

        let moved: Vec<u32> = layers[0]
            .paths
            .iter()
            .filter(|p| p.kind == PathKind::Support && p.extruder == 2)
            .map(|p| p.extruder)
            .collect();
        assert_eq!(moved.len(), 1);
        assert_eq!(layers[0].paths[1].kind, PathKind::Support);
        assert_eq!(layers[0].paths[1].extruder, 2);
        assert_eq!(layers[0].paths[2].kind, PathKind::OuterWall);
        assert_eq!(layers[0].paths[3].extruder, 1);
        assert_eq!(layers[0].paths[4].extruder, 1);
    }

    #[test]
    fn nothing_moves_with_a_dedicated_support_extruder() {
        let mut settings = Settings::default();
        settings.support_extruder = 2;
        settings.line_width = 0.4;

        let mut layers = vec![layer(vec![
            path(PathKind::OuterWall, 1, 10.0),
            path(PathKind::Support, 1, 10.0),
        ])];

        into_parts(&mut layers, &settings, support_only(), |_, _| 100.0);

        let kinds: Vec<PathKind> = layers[0].paths.iter().map(|p| p.kind).collect();
        assert_eq!(kinds, vec![PathKind::OuterWall, PathKind::Support]);
        assert_eq!(layers[0].paths[1].extruder, 1);
        assert!(!layers[0].paths[1].travel.is_empty());
        assert!(layers[0].paths[1].travel_inside);
    }

    #[test]
    fn soaked_up_counts_only_the_support_right_after_the_tower() {
        let mut settings = Settings::default();
        settings.support_extruder = 0;
        settings.line_width = 0.4;

        let paths = vec![
            path(PathKind::PrimeTower, 2, 5.0),
            path(PathKind::Support, 2, 10.0),
            path(PathKind::SupportInterface, 2, 10.0),
            path(PathKind::OuterWall, 2, 10.0),
            path(PathKind::Support, 2, 10.0),
        ];

        let expected = volume(&path(PathKind::Support, 2, 10.0), 0.2, 0.4)
            + volume(&path(PathKind::SupportInterface, 2, 10.0), 0.2, 0.4);
        let got = soaked_up(&paths, 0.2, &settings, support_only());
        assert!((got - expected).abs() < 1e-9);
    }

    #[test]
    fn sparse_infill_moves_behind_the_change() {
        let mut settings = Settings::default();
        settings.line_width = 0.4;

        let mut layers = vec![layer(vec![
            path(PathKind::OuterWall, 1, 10.0),
            path(PathKind::SparseInfill, 1, 10.0),
            path(PathKind::OuterWall, 2, 10.0),
        ])];

        let infill_only = |_: &Path| Soak {
            infill: true,
            ..Soak::default()
        };
        into_parts(&mut layers, &settings, infill_only, |_, _| 100.0);

        let kinds: Vec<PathKind> = layers[0].paths.iter().map(|p| p.kind).collect();
        assert_eq!(
            kinds,
            vec![
                PathKind::OuterWall,
                PathKind::SparseInfill,
                PathKind::OuterWall,
            ]
        );
        let extruders: Vec<u32> = layers[0].paths.iter().map(|p| p.extruder).collect();
        assert_eq!(extruders, vec![1, 2, 2]);
    }

    #[test]
    fn sparse_infill_after_the_change_is_not_pulled_before_the_walls() {
        let mut settings = Settings::default();
        settings.line_width = 0.4;

        let mut layers = vec![layer(vec![
            path(PathKind::OuterWall, 1, 10.0),
            path(PathKind::OuterWall, 2, 10.0),
            path(PathKind::SparseInfill, 2, 10.0),
        ])];

        let infill_only = |_: &Path| Soak {
            infill: true,
            ..Soak::default()
        };
        into_parts(&mut layers, &settings, infill_only, |_, _| 100.0);

        let kinds: Vec<PathKind> = layers[0].paths.iter().map(|p| p.kind).collect();
        assert_eq!(
            kinds,
            vec![
                PathKind::OuterWall,
                PathKind::OuterWall,
                PathKind::SparseInfill,
            ]
        );
        let extruders: Vec<u32> = layers[0].paths.iter().map(|p| p.extruder).collect();
        assert_eq!(extruders, vec![1, 2, 2]);
    }

    #[test]
    fn whole_object_soaks_and_defers_the_wall_before_the_change() {
        let mut settings = Settings::default();
        settings.line_width = 0.4;

        let mut layers = vec![layer(vec![
            path(PathKind::OuterWall, 1, 10.0),
            path(PathKind::OuterWall, 2, 10.0),
        ])];

        let whole_object = |_: &Path| Soak {
            object: true,
            ..Soak::default()
        };
        into_parts(&mut layers, &settings, whole_object, |_, _| 100.0);

        let extruders: Vec<u32> = layers[0].paths.iter().map(|p| p.extruder).collect();
        assert_eq!(extruders, vec![2, 2]);
    }
}
