//! A raft: a few layers of lines under the model and its supports
//! (`raft_layers`). The model starts `raft_contact_distance` above it, so
//! that the raft comes off after printing.
//!
//! The lowest layer is nearly solid and sticks to the bed, the layers above
//! it are as sparse as the supports and cross each other, and the top ones
//! (`support_interface_layers`, at least one) are solid, so that the first
//! layer of the model lies on a closed surface.
//!
//! Like Orca Slicer's raft, it prints with the extruders of the supports:
//! the lower layers with `support_extruder`, the solid top with
//! `support_interface_extruder`, so that a soluble interface material can
//! carry the model; with `support_soluble` the model then lies right on the
//! raft, without `raft_contact_distance`.

use slicer_core::polygon::{self, HatchDirection};
use slicer_core::{Point, Shapes};
use slicer_profiles::{SeamPosition, Settings};

use crate::{
    Layer, Path, PathKind, PrimeTower, Work, add_work, adhesion_work, outer_contours, push_work,
};

/// How densely the lowest layer of a raft is filled, as a share of solid.
const BASE_DENSITY: f64 = 0.9;

/// How much higher every layer of the model goes on a raft: the height of
/// its layers and the gap above them, none with `support_soluble` (the
/// solid top then comes off by dissolving); 0 without a raft.
pub(crate) fn lift(settings: &Settings) -> f64 {
    let gap = match settings.support_soluble {
        true => 0.0,
        false => settings.raft_contact_distance,
    };
    match settings.raft_layers {
        0 => 0.0,
        n => settings.first_layer_height + f64::from(n - 1) * settings.layer_height + gap,
    }
}

/// The height of every layer of a raft of `count` layers.
pub(crate) fn heights(settings: &Settings, count: usize) -> Vec<f64> {
    (0..count)
        .map(|index| match index {
            0 => settings.first_layer_height,
            _ => settings.layer_height,
        })
        .collect()
}

/// The layers of a raft as [`build`] lays them, without paths.
pub(crate) fn planned(settings: &Settings) -> Vec<Layer> {
    let mut z = 0.0;
    (heights(settings, settings.raft_layers as usize).into_iter())
        .map(|height| {
            z += height;
            Layer {
                z,
                height,
                paths: Vec::new(),
                spiral: false,
            }
        })
        .collect()
}

/// The extruders that print a raft: `skirt` the skirt around it (and a
/// draft shield), `base` its lower layers (`support_extruder`), `top` its
/// solid top layers (`support_interface_extruder`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Tools {
    /// Prints skirt and draft shield.
    pub(crate) skirt: u32,
    /// Prints the layers below the solid top.
    pub(crate) base: u32,
    /// Prints the solid top layers.
    pub(crate) top: u32,
}

/// Whether layer `index` of a raft of `count` layers is one of its solid
/// top layers (`support_interface_layers`, at least one).
fn is_top(settings: &Settings, index: usize, count: usize) -> bool {
    let solid = (settings.support_interface_layers as usize).clamp(1, count);
    index + solid >= count
}

/// Whether layer `index` of a raft has the skirt around it: the lowest
/// one, with `draft_shield` all of them.
fn has_skirt(settings: &Settings, index: usize) -> bool {
    settings.skirt_loops > 0 && (index == 0 || settings.draft_shield)
}

/// The extruders that print every layer of a raft of `count` layers, in
/// ascending order, as the layers of the model list theirs before they
/// are put in printing order.
pub(crate) fn extruders(settings: &Settings, tools: Tools, count: usize) -> Vec<Vec<u32>> {
    (0..count)
        .map(|index| {
            let raft = match is_top(settings, index, count) {
                true => tools.top,
                false => tools.base,
            };
            let mut list = vec![raft];
            if has_skirt(settings, index) {
                list.push(tools.skirt);
            }
            list.sort_unstable();
            list.dedup();
            list
        })
        .collect()
}

/// Where the raft lies under `first`, everything printed on the first
/// layer of the model (model, supports, prime tower): `raft_expansion`
/// around its outline, holes covered. Empty without anything to stand on
/// it.
pub(crate) fn footprint(first: &[&Shapes], settings: &Settings) -> Shapes {
    let all = first
        .iter()
        .fold(Shapes::new(), |all, shapes| polygon::union(&all, shapes));
    // Around the outside only: holes of the first layer are covered.
    // Grown one by one and joined: grown together, shapes that come to
    // overlap would leave their overlap out.
    outer_contours(&all)
        .into_iter()
        .fold(Shapes::new(), |raft, outline| {
            polygon::union(
                &raft,
                &polygon::offset(&vec![vec![outline]], settings.raft_expansion),
            )
        })
}

/// The layers of the raft on `footprint` ([`footprint`]), printed by
/// `tools`, with the skirt of `settings` around the raft and the points
/// `around` on its lowest layer, and with `draft_shield` the same skirt
/// without the brim on every layer above. Every layer prints its
/// extruders in the order `orders` gives (see [`extruders`]), each after
/// its share of the prime tower on that layer, where `tower` reaches into
/// the raft; there the tower takes the place of the raft. `None` if
/// `raft_layers` is 0 or the footprint is empty. The model goes [`lift`]
/// higher.
pub(crate) fn build(
    footprint: &Shapes,
    around: &[Point],
    settings: &Settings,
    tools: Tools,
    orders: &[Vec<u32>],
    tower: Option<&PrimeTower>,
) -> Option<Vec<Layer>> {
    let count = settings.raft_layers as usize;
    if count == 0 || footprint.is_empty() {
        return None;
    }
    let normal = settings.line_width;
    let mut layers = Vec::with_capacity(count);
    let mut z = 0.0;
    let mut position: Point = [0.0, 0.0];
    for index in 0..count {
        let height = if index == 0 {
            settings.first_layer_height
        } else {
            settings.layer_height
        };
        z += height;
        // The lowest layer may print wider lines, as the first layer of
        // the model would without a raft.
        let wide = index == 0 && settings.first_layer_line_width > 0.0;
        let width = if wide {
            settings.first_layer_line_width
        } else {
            normal
        };
        // Where the prime tower stands on this layer, it replaces the raft.
        let inner = match tower.filter(|t| t.prints(index)) {
            Some(tower) => {
                let beside = polygon::difference(footprint, &tower.footprint);
                polygon::offset(&beside, -0.5 * width)
            }
            None => polygon::offset(footprint, -0.5 * width),
        };
        let mut skirt = Vec::new();
        // A draft shield goes up from the skirt around the raft.
        if has_skirt(settings, index) {
            let skirt_only = Settings {
                brim_width: 0.0,
                line_width: width,
                ..settings.clone()
            };
            adhesion_work(footprint, None, around, true, &skirt_only, &[], &mut skirt);
        }
        let mut groups = vec![(tools.skirt, skirt)];
        let mut work = Vec::new();
        let top = is_top(settings, index, count);
        let (spacing, kind) = if top {
            (width, PathKind::SupportInterface)
        } else if index == 0 {
            (width / BASE_DENSITY, PathKind::Support)
        } else {
            (settings.support_spacing.max(width), PathKind::Support)
        };
        // Every layer crosses the one below it.
        let direction = if index % 2 == 0 {
            HatchDirection::Horizontal
        } else {
            HatchDirection::Vertical
        };
        work.push(Work::Loops(
            outer_contours(&inner),
            kind,
            width,
            SeamPosition::Nearest,
        ));
        let lines = polygon::hatch(&inner, spacing, direction, 0.5 * width);
        work.push(Work::Lines(lines, kind, 0.0));
        add_work(&mut groups, if top { tools.top } else { tools.base }, work);
        groups.retain(|(_, work)| !work.is_empty());
        let mut paths: Vec<Path> = Vec::new();
        let order = orders.get(index).map_or(&[][..], Vec::as_slice);
        // Whatever the order leaves out follows, so that nothing is lost.
        let rest: Vec<u32> = groups.iter().map(|(e, _)| *e).collect();
        for e in order.iter().chain(&rest).copied() {
            let Some(at) = groups.iter().position(|(g, _)| *g == e) else {
                continue;
            };
            let (_, work) = groups.remove(at);
            let start = paths.len();
            if let Some(tower) = tower {
                tower.push(index, e, &mut position, &mut paths);
            }
            for piece in work {
                push_work(
                    piece,
                    &mut position,
                    &mut paths,
                    &crate::seam_paint::NO_MARKS,
                );
            }
            for path in &mut paths[start..] {
                path.extruder = e;
            }
        }
        // From one line to the next the nozzle stays over the raft; the
        // first path of a layer is reached from the layer below.
        let mut from: Option<Point> = None;
        for path in &mut paths {
            // The prime tower keeps its lines.
            if wide && path.kind != PathKind::PrimeTower {
                path.width = Some(width);
            }
            path.travel_inside = match (from, path.points.first()) {
                (Some(from), Some(&to)) if path.kind != PathKind::Skirt => {
                    polygon::segment_inside(footprint, from, to)
                }
                _ => false,
            };
            from = if path.closed {
                path.points.first().copied()
            } else {
                path.points.last().copied()
            };
        }
        layers.push(Layer {
            z,
            height,
            paths,
            spiral: false,
        });
    }
    Some(layers)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use slicer_core::Mesh;

    /// One extruder for all of a raft.
    const ONE: Tools = Tools {
        skirt: 0,
        base: 0,
        top: 0,
    };

    fn square(x: f64, y: f64, size: f64) -> Shapes {
        vec![vec![vec![
            [x, y],
            [x + size, y],
            [x + size, y + size],
            [x, y + size],
        ]]]
    }

    #[test]
    fn a_raft_joins_what_stands_close_together() {
        let settings = Settings {
            raft_layers: 2,
            skirt_loops: 0,
            ..Settings::default()
        };
        // 2 mm apart, each grown by 1.5 mm: one raft.
        let (a, b) = (square(0.0, 0.0, 10.0), square(12.0, 0.0, 10.0));
        let layers = build(
            &footprint(&[&a, &b], &settings),
            &[],
            &settings,
            ONE,
            &[],
            None,
        )
        .unwrap();
        let loops = layers[1].paths.iter().filter(|p| p.closed).count();
        assert_eq!(loops, 1);
        // 5 mm apart: two.
        let c = square(15.0, 0.0, 10.0);
        let layers = build(
            &footprint(&[&a, &c], &settings),
            &[],
            &settings,
            ONE,
            &[],
            None,
        )
        .unwrap();
        let loops = layers[1].paths.iter().filter(|p| p.closed).count();
        assert_eq!(loops, 2);
    }

    #[test]
    fn the_model_stands_on_the_raft() {
        let mesh = Mesh::cuboid(10.0, 10.0, 2.0);
        let plain = Settings {
            brim_width: 3.0,
            ..Settings::default()
        };
        // Nearly solid, sparse, and two solid layers.
        let rafted = Settings {
            raft_layers: 4,
            ..plain.clone()
        };
        let without = crate::generate(&mesh, &plain).unwrap();
        let with = crate::generate(&mesh, &rafted).unwrap();
        assert_eq!(with.layers.len(), without.layers.len() + 4);
        // 0.2 + 3 * 0.2 mm of raft and the gap of 0.1 mm.
        let lift = lift(&rafted);
        assert!((lift - 0.9).abs() < 1e-9);
        for (model, plain) in with.layers[4..].iter().zip(&without.layers) {
            assert!((model.z - plain.z - lift).abs() < 1e-9);
        }
        // The skirt goes around the raft, which replaces the brim.
        let kinds = |layer: &Layer| layer.paths.iter().map(|p| p.kind).collect::<Vec<_>>();
        assert!(kinds(&with.layers[0]).contains(&PathKind::Skirt));
        assert!(with.layers[4..].iter().all(|l| {
            !kinds(l).contains(&PathKind::Skirt) && !kinds(l).contains(&PathKind::Brim)
        }));
        assert!(kinds(&without.layers[0]).contains(&PathKind::Brim));
        // Sparse in the middle, solid on top, wider than the model.
        let length = |layer: &Layer| layer.paths.iter().map(Path::length).sum::<f64>();
        assert!(length(&with.layers[0]) > 2.0 * length(&with.layers[1]));
        assert!(length(&with.layers[2]) > 2.0 * length(&with.layers[1]));
        let kinds_of = |index: usize| kinds(&with.layers[index]);
        assert!(kinds_of(1).iter().all(|&k| k == PathKind::Support));
        assert!(kinds_of(3).iter().all(|&k| k == PathKind::SupportInterface));
        let reach = with.layers[3]
            .paths
            .iter()
            .flat_map(|p| p.points.iter())
            .map(|p| p[0])
            .fold(f64::INFINITY, f64::min);
        let model = with.layers[4]
            .paths
            .iter()
            .flat_map(|p| p.points.iter())
            .map(|p| p[0])
            .fold(f64::INFINITY, f64::min);
        assert!((model - reach - 1.5).abs() < 0.3, "{model} {reach}");
    }

    #[test]
    fn a_raft_must_fit_under_the_printer() {
        let mesh = Mesh::cuboid(10.0, 10.0, 10.0);
        let settings = Settings {
            raft_layers: 3,
            max_print_height: 10.5,
            ..Settings::default()
        };
        assert!(matches!(
            crate::generate(&mesh, &settings),
            Err(crate::FdmError::TooLarge { .. })
        ));
    }

    /// Whether `point` lies inside the default prime tower, 15 mm wide at
    /// X and Y 190, by more than `margin`.
    fn in_tower(point: &Point, margin: f64) -> bool {
        point.iter().all(|c| (c - 190.0).abs() < 7.5 - margin)
    }

    /// The points of `paths` and the middles of their segments.
    fn samples(paths: &[Path]) -> Vec<Point> {
        let mut found = Vec::new();
        for path in paths {
            found.extend(&path.points);
            let middles = path.points.windows(2).map(|p| {
                let [a, b] = [p[0], p[1]];
                [(a[0] + b[0]) / 2.0, (a[1] + b[1]) / 2.0]
            });
            found.extend(middles);
        }
        found
    }

    #[test]
    fn a_raft_prints_with_the_extruders_of_the_supports() {
        let mesh = Mesh::cuboid(10.0, 10.0, 2.0);
        // Two lower layers and a solid top of two.
        let settings = Settings {
            raft_layers: 4,
            extruder_count: 2,
            support_interface_extruder: 2,
            ..Settings::default()
        };
        let toolpaths = crate::generate(&mesh, &settings).unwrap();
        let layers = &toolpaths.layers;
        let raft = |layer: &Layer| {
            let paths = layer.paths.iter();
            paths
                .filter(|p| matches!(p.kind, PathKind::Support | PathKind::SupportInterface))
                .cloned()
                .collect::<Vec<Path>>()
        };
        for (index, layer) in layers[..4].iter().enumerate() {
            let (kind, extruder) = match index {
                0 | 1 => (PathKind::Support, 0),
                _ => (PathKind::SupportInterface, 1),
            };
            let own = raft(layer);
            assert!(!own.is_empty());
            assert!(own.iter().all(|p| p.kind == kind && p.extruder == extruder));
            // The tool changes on the raft prime into the tower, which goes
            // down to the bed and takes the place of the raft.
            assert!(layer.paths.iter().any(|p| p.kind == PathKind::PrimeTower));
            let points = samples(&own);
            assert!(points.iter().all(|p| !in_tower(p, 1e-6)), "{index}");
            assert!(points.iter().any(|p| in_tower(p, -2.0)), "{index}");
        }
        // The skirt keeps the first extruder, the model too, after a last
        // change on its first layer.
        let skirt = layers[0].paths.iter().filter(|p| p.kind == PathKind::Skirt);
        assert!(skirt.clone().count() > 0 && skirt.clone().all(|p| p.extruder == 0));
        assert!(
            layers[4..]
                .iter()
                .flat_map(|l| &l.paths)
                .all(|p| p.extruder == 0)
        );
        assert!(
            layers[4]
                .paths
                .iter()
                .any(|p| p.kind == PathKind::PrimeTower)
        );
        assert!(
            layers[5..]
                .iter()
                .flat_map(|l| &l.paths)
                .all(|p| p.kind != PathKind::PrimeTower)
        );
        // 0.2 + 3 * 0.2 mm of raft and the gap of 0.1 mm; none with a
        // soluble interface.
        assert!((layers[4].z - 1.1).abs() < 1e-9, "{}", layers[4].z);
        let soluble = Settings {
            support_soluble: true,
            ..settings.clone()
        };
        let toolpaths = crate::generate(&mesh, &soluble).unwrap();
        assert!((toolpaths.layers[4].z - 1.0).abs() < 1e-9);
        // With one extruder for the whole raft the tower stands on it, as
        // before: the raft reaches under it.
        let plain = Settings {
            support_interface_extruder: 0,
            ..settings.clone()
        };
        let mut cubes = Mesh::cuboid(10.0, 10.0, 2.0);
        let mut other = Mesh::cuboid(10.0, 10.0, 2.0);
        other.translate([20.0, 0.0, 0.0]);
        other.set_extruder(0, 1);
        cubes.merge(&other);
        let toolpaths = crate::generate(&cubes, &plain).unwrap();
        let layers = &toolpaths.layers;
        for layer in &layers[..4] {
            assert!(layer.paths.iter().all(|p| p.kind != PathKind::PrimeTower));
            assert!(layer.paths.iter().all(|p| p.extruder == 0));
            assert!(samples(&raft(layer)).iter().any(|p| in_tower(p, 1.0)));
        }
        assert!(
            layers[4]
                .paths
                .iter()
                .any(|p| p.kind == PathKind::PrimeTower)
        );
    }
}
