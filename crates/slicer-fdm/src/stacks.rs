//! Objects with layers of their own printed together: every stack of
//! objects whose layers are planned alike (see [`objects::stacks`]) is
//! generated on its own, and the layers of all stacks are merged by height.
//! Every printed layer lies at a height where at least one stack has a
//! layer, and every object prints only on the layers of its stack, with
//! lines as thick as its own layers.

use std::sync::atomic::AtomicBool;

use slicer_core::slice::slice_mesh;
use slicer_core::{Diagnostics, Mesh, Point, Shapes, polygon};
use slicer_profiles::Settings;

use crate::objects::{self, Stack};
use crate::plate::{self, Placement};
use crate::sequential::{self, Placed};
use crate::{
    FdmError, HeightRange, Layer, NO_OBJECT, OwnSettings, Path, PathKind, Progress, Toolpaths,
};

/// Layers of different stacks whose tops lie closer together than this, in
/// millimetres, are printed as one.
const SAME_Z: f64 = 1e-4;

/// Area in mm² by which the outlines of objects of different stacks seen
/// from above must overlap to count as overlapping.
const MIN_OVERLAP: f64 = 0.01;

/// Why the objects of `stacks` cannot print with layers of their own on a
/// plate with `settings`, if they cannot: a raft (laid once under all
/// objects), several extruders (whose prime tower and tool changes follow
/// the layers of the whole plate), a draft shield (which goes up around
/// all objects) or objects of different stacks whose outlines overlap seen
/// from above (which print as one).
pub(crate) fn obstacle(
    objects: &[Mesh],
    stacks: &[Stack],
    settings: &Settings,
) -> Option<&'static str> {
    if settings.raft_layers > 0 {
        return Some("raft_layers");
    }
    if settings.extruder_count > 1 {
        return Some("extruder_count");
    }
    if settings.draft_shield && settings.skirt_loops > 0 {
        return Some("draft_shield");
    }
    let outlines: Vec<Shapes> = objects
        .iter()
        .map(|o| vec![vec![plate::footprint(o)]])
        .collect();
    let stack_of = |object: usize| stacks.iter().position(|s| s.objects.contains(&object));
    for i in 0..objects.len() {
        for j in i + 1..objects.len() {
            if stack_of(i) != stack_of(j)
                && polygon::area(&polygon::intersection(&outlines[i], &outlines[j])) > MIN_OVERLAP
            {
                return Some("objects_overlap");
            }
        }
    }
    None
}

/// Generates the objects of every stack on their own, as if they stood
/// alone on the plate with the layer settings of their stack, and merges
/// their layers by height (see [`merge`]). The skirt goes with the first
/// stack, around the first layers of all objects; every object keeps its
/// brim and its supports, but where they would reach the objects of other
/// stacks they are cut back (see [`keep_off`]).
// ponytail: supports of one stack do not stand on the objects of another,
// they are only cut where those stand. The first layer of another stack
// counts for the skirt as its objects cut there, without its supports and
// brim. Diagnostics of the stacks come once for every stack that reports
// them, and the progress starts over with every stack.
#[allow(clippy::too_many_arguments)]
pub(crate) fn generate(
    objects: &[Mesh],
    own: OwnSettings,
    placement: Placement,
    settings: &Settings,
    stacks: &[Stack],
    diagnostics: &mut Diagnostics,
    stop: &AtomicBool,
    progress: &Progress,
) -> Result<Toolpaths, FdmError> {
    plate::check(objects, placement, settings, diagnostics)?;
    let Placed {
        objects: placed,
        modifiers,
        negatives,
        support_volumes,
    } = sequential::place(objects, own, placement, settings)?;
    let (object_settings, range_settings) =
        objects::speed_table(objects.len(), own.objects, own.ranges, settings);
    // The G-code writer finds the settings of the objects by their paths.
    let label = settings.label_objects || !object_settings.is_empty() || !range_settings.is_empty();
    let around: Vec<Point> = if settings.skirt_loops > 0 {
        let others: Vec<Mesh> = stacks[1..]
            .iter()
            .flat_map(|stack| &stack.objects)
            .map(|&i| placed[i].clone())
            .collect();
        let mesh = plate::merge(&others, Placement::AsGiven);
        slice_mesh(&mesh, &[settings.first_layer_height / 2.0])
            .iter()
            .flatten()
            .filter_map(|shape| shape.first())
            .flatten()
            .copied()
            .collect()
    } else {
        Vec::new()
    };
    let mut parts: Vec<(usize, Layer)> = Vec::new();
    for (number, stack) in stacks.iter().enumerate() {
        let alone = Settings {
            skirt_loops: if number == 0 { settings.skirt_loops } else { 0 },
            label_objects: label,
            ..stack.settings.clone()
        };
        let meshes: Vec<Mesh> = stack.objects.iter().map(|&i| placed[i].clone()).collect();
        let own_of: Vec<Option<Settings>> = stack
            .objects
            .iter()
            .map(|&i| {
                let object = own.objects.get(i).and_then(Option::as_ref);
                object.map(|o| objects::with_layers(o, &stack.settings))
            })
            .collect();
        let pick =
            |i: usize| -> Vec<HeightRange> { own.ranges.get(i).cloned().unwrap_or_default() };
        let ranges_of: Vec<Vec<HeightRange>> = stack.objects.iter().map(|&i| pick(i)).collect();
        let modifiers_of: Vec<_> = stack
            .objects
            .iter()
            .map(|&i| modifiers.get(i).cloned().unwrap_or_default())
            .collect();
        let negatives_of: Vec<_> = stack
            .objects
            .iter()
            .map(|&i| negatives.get(i).cloned().unwrap_or_default())
            .collect();
        let volumes_of: Vec<_> = stack
            .objects
            .iter()
            .map(|&i| support_volumes.get(i).cloned().unwrap_or_default())
            .collect();
        let one = OwnSettings {
            objects: &own_of,
            ranges: &ranges_of,
            modifiers: &modifiers_of,
            negatives: &negatives_of,
            support_volumes: &volumes_of,
        };
        let mut found = Diagnostics::new();
        let toolpaths = crate::generate_together(
            &meshes,
            one,
            Placement::AsGiven,
            &alone,
            &mut found,
            stop,
            progress,
            if number == 0 { &around } else { &[] },
        );
        // Overlaps were reported for the whole plate, with its numbers.
        for diagnostic in found.as_slice() {
            if diagnostic.code != "slicing.objects_overlap"
                && !diagnostics.as_slice().contains(diagnostic)
            {
                diagnostics.push(diagnostic.clone());
            }
        }
        let mut layers = toolpaths?.layers;
        // The objects of the other stacks, cut in the middle of every layer
        // of this one.
        let others: Vec<Mesh> = (0..objects.len())
            .filter(|i| !stack.objects.contains(i))
            .map(|i| placed[i].clone())
            .collect();
        if !others.is_empty() {
            let mesh = plate::merge(&others, Placement::AsGiven);
            let middles: Vec<f64> = layers.iter().map(|l| l.z - l.height / 2.0).collect();
            let half = settings.line_width / 2.0;
            for (layer, taken) in layers.iter_mut().zip(slice_mesh(&mesh, &middles)) {
                let brim = polygon::offset(&taken, settings.brim_object_gap.max(0.0) + half);
                let support = polygon::offset(&taken, settings.support_xy_distance + half);
                layer.paths = keep_off(std::mem::take(&mut layer.paths), &brim, &support);
            }
        }
        for mut layer in layers {
            for path in &mut layer.paths {
                if let Some(&object) = stack.objects.get(path.object as usize) {
                    path.object = object as u32;
                } else {
                    path.object = NO_OBJECT;
                }
            }
            parts.push((number, layer));
        }
    }
    Ok(Toolpaths {
        layers: merge(parts),
        object_settings,
        range_settings,
    })
}

/// `paths` without the parts of brim lines that lie on `brim` and of
/// support lines that lie on `support` (where objects of other stacks
/// stand, grown by the gap kept to them): such a path is cut into open
/// pieces outside; every other path stays as it is.
fn keep_off(paths: Vec<Path>, brim: &Shapes, support: &Shapes) -> Vec<Path> {
    let mut out = Vec::with_capacity(paths.len());
    for path in paths {
        let taken = match path.kind {
            PathKind::Brim => brim,
            PathKind::Support | PathKind::SupportInterface => support,
            _ => {
                out.push(path);
                continue;
            }
        };
        let mut line = path.points.clone();
        if path.closed
            && let Some(&first) = line.first()
        {
            line.push(first);
        }
        if taken.is_empty() || polygon::clip_polylines(taken, &[line.clone()]).is_empty() {
            out.push(path);
            continue;
        }
        // Everything around the path but `taken`.
        let (mut low, mut high) = ([f64::INFINITY; 2], [f64::NEG_INFINITY; 2]);
        for p in &line {
            for a in 0..2 {
                low[a] = low[a].min(p[a] - 1.0);
                high[a] = high[a].max(p[a] + 1.0);
            }
        }
        let around = vec![vec![vec![
            [low[0], low[1]],
            [high[0], low[1]],
            [high[0], high[1]],
            [low[0], high[1]],
        ]]];
        let free = polygon::difference(&around, taken);
        for (index, points) in polygon::clip_polylines(&free, &[line])
            .into_iter()
            .filter(|p| p.len() >= 2)
            .enumerate()
        {
            out.push(Path {
                points,
                closed: false,
                travel_inside: path.travel_inside && index == 0,
                travel: if index == 0 {
                    path.travel.clone()
                } else {
                    Vec::new()
                },
                ..path.clone()
            });
        }
    }
    out
}

/// The layers of all stacks, each with the number of its stack and those
/// of every stack in order from the bed up, merged by height: layers whose
/// tops lie within [`SAME_Z`] print as one, in the order of their stacks,
/// at the height of the first of them; every printed layer is as thick as
/// the distance to the one below. Lines of a stack whose layer is thicker
/// or thinner than that get their own height (see [`crate::Path::height`])
/// and so the material of their layer. Where the nozzle comes from another
/// stack, the first line of a stack is travelled to straight and with a
/// retraction, since the stack planned its travel from where it ended.
// ponytail: the writer still takes the height of the printed layer for the
// slope of a scarf joint seam, and `fan_off_layers` and similar counts of
// layers count the printed layers of all stacks.
fn merge(mut parts: Vec<(usize, Layer)>) -> Vec<Layer> {
    // Stable: layers at the same height keep the order of their stacks.
    parts.sort_by(|a, b| a.1.z.total_cmp(&b.1.z));
    let mut layers: Vec<Layer> = Vec::new();
    // The stack of the last path printed.
    let mut last = None;
    for (stack, layer) in parts {
        let below = layers.last().map(|l: &Layer| l.z);
        if below.is_none_or(|z| layer.z - z >= SAME_Z) {
            layers.push(Layer {
                z: layer.z,
                height: layer.z - below.unwrap_or(0.0),
                paths: Vec::new(),
                spiral: false,
            });
        }
        let Some(printed) = layers.last_mut() else {
            continue;
        };
        let mut paths = layer.paths;
        if (layer.height - printed.height).abs() > 1e-9 {
            for path in &mut paths {
                path.height.get_or_insert(layer.height);
            }
        }
        if last != Some(stack)
            && let Some(first) = paths.first_mut()
        {
            first.travel_inside = false;
            first.travel.clear();
        }
        if !paths.is_empty() {
            last = Some(stack);
        }
        printed.paths.extend(paths);
    }
    layers
}
