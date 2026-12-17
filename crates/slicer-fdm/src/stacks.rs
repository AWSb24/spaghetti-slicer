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
use crate::raft;
use crate::sequential::{self, Placed};
use crate::{
    FdmError, HeightRange, Layer, NO_OBJECT, OwnSettings, Path, PathKind, PrimeTower, Progress,
    Shared, Toolpaths,
};

/// Layers of different stacks whose tops lie closer together than this, in
/// millimetres, are printed as one.
const SAME_Z: f64 = 1e-4;

/// Area in mm² by which the outlines of objects of different stacks seen
/// from above must overlap to count as overlapping.
const MIN_OVERLAP: f64 = 0.01;

/// Why the objects of `stacks` cannot print with layers of their own on a
/// plate with `settings`, if they cannot: a raft with several extruders
/// (whose prime tower would go through it), a draft shield (which goes up around all objects) or objects of different
/// stacks whose outlines overlap seen from above (which print as one).
pub(crate) fn obstacle(
    objects: &[Mesh],
    stacks: &[Stack],
    settings: &Settings,
) -> Option<&'static str> {
    // ponytail: a raft with tool changes needs the prime tower through it.
    if settings.extruder_count > 1 && settings.raft_layers > 0 {
        return Some("raft_layers");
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
/// stacks they are cut back (see [`keep_off`]). A raft is laid once under
/// all of them, with the layers of the plate, and the skirt goes around it;
/// every stack prints on it as it would on a raft of its own. With several
/// extruders one prime tower serves the merged layers (see
/// [`change_tools`]); the draft shield goes around it, the skirt only where
/// it would run over it.
// ponytail: supports of one stack do not stand on the objects of another,
// they are only cut where those stand. The first layer of another stack
// counts for the skirt as its objects cut there, without its supports and
// brim. Diagnostics of the stacks come once for every stack that reports
// them, and the progress starts over with every stack. Where the plate
// gets a prime tower and a skirt, the first stack is generated twice, the
// second time knowing where the tower stands.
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
    plan: bool,
) -> Result<Toolpaths, FdmError> {
    plate::check(objects, placement, settings, diagnostics)?;
    let placed = sequential::place(objects, own, placement, settings)?;
    let (object_settings, range_settings) =
        objects::speed_table(objects.len(), own.objects, own.ranges, settings);
    // The G-code writer finds the settings of the objects by their paths.
    let label = settings.label_objects || !object_settings.is_empty() || !range_settings.is_empty();
    let rafted = settings.raft_layers > 0;
    let lift = raft::lift(settings);
    let around: Vec<Point> = if settings.skirt_loops > 0 && !rafted {
        let others: Vec<Mesh> = stacks[1..]
            .iter()
            .flat_map(|stack| &stack.objects)
            .map(|&i| placed.objects[i].clone())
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
    let plate = Plate {
        objects,
        own,
        placed: &placed,
        settings,
        label,
        raft_lift: rafted.then_some(lift),
        stop,
        progress,
        plan,
    };
    let mut parts: Vec<(usize, Layer)> = Vec::new();
    let mut raft_under: Option<RaftUnder> = None;
    for (number, stack) in stacks.iter().enumerate() {
        let start = if number == 0 { &around[..] } else { &[] };
        let none = Shapes::new();
        let (layers, raft) = plate.stack(number, stack, start, &none, diagnostics)?;
        if let Some((footprint, tools)) = raft {
            raft_under = Some(match raft_under {
                Some((under, first)) => (polygon::union(&under, &footprint), first),
                None => (footprint, tools),
            });
        }
        parts.extend(layers.into_iter().map(|layer| (number, layer)));
    }
    let tools = settings.extruder_count > 1;
    let again = tools && settings.skirt_loops > 0;
    let mut layers = merge(match again {
        true => parts.clone(),
        false => std::mem::take(&mut parts),
    });
    let mut tower = tools.then(|| change_tools(&mut layers, settings)).flatten();
    // The skirt and the draft shield treat the tower as they would on a
    // plate printed as one.
    if let Some(found) = &tower
        && settings.skirt_loops > 0
    {
        let mut unreported = Diagnostics::new();
        let (first, _) = plate.stack(0, &stacks[0], &around, &found.footprint, &mut unreported)?;
        parts.retain(|(number, _)| *number != 0);
        parts.extend(first.into_iter().map(|layer| (0, layer)));
        layers = merge(parts);
        tower = change_tools(&mut layers, settings);
    }
    if let Some(tower) = &tower {
        let overlap = objects.iter().any(|object| {
            let outline = vec![vec![plate::footprint(object)]];
            !polygon::intersection(&outline, &tower.footprint).is_empty()
        });
        tower.report(overlap, settings, diagnostics);
    }
    // The raft goes under all stacks, which move up onto it.
    let raft = match plan {
        true => raft_under.map(|_| raft::planned(settings)),
        false => raft_under.and_then(|(footprint, tools)| {
            raft::build(&footprint, &[], settings, tools, &[], None)
        }),
    };
    if let Some(raft) = raft {
        for layer in &mut layers {
            layer.z += lift;
        }
        layers.splice(0..0, raft);
    }
    Ok(Toolpaths {
        layers,
        object_settings,
        range_settings,
    })
}

/// Where a raft lies under a stack, and the extruders that print it.
type RaftUnder = (Shapes, raft::Tools);

/// What every stack of a plate is generated with.
struct Plate<'a> {
    objects: &'a [Mesh],
    own: OwnSettings<'a>,
    placed: &'a Placed,
    settings: &'a Settings,
    /// Whether the paths name their objects.
    label: bool,
    /// With a raft, how much higher the model goes on it.
    raft_lift: Option<f64>,
    stop: &'a AtomicBool,
    progress: &'a Progress,
    /// Whether only the layers are wanted, without paths.
    plan: bool,
}

impl Plate<'_> {
    /// The layers of stack `number` as if its objects stood alone on the
    /// plate, with the skirt (on the first stack only) around the points
    /// `around` too and clear of the prime tower `tower`, its paths cut back where objects of other stacks stand
    /// and numbered like the objects of the plate; with a raft, not lifted
    /// onto it, and where the raft lies under it.
    fn stack(
        &self,
        number: usize,
        stack: &Stack,
        around: &[Point],
        tower: &Shapes,
        diagnostics: &mut Diagnostics,
    ) -> Result<(Vec<Layer>, Option<RaftUnder>), FdmError> {
        let (settings, own) = (self.settings, self.own);
        let Placed {
            objects: placed,
            modifiers,
            negatives,
            support_volumes,
        } = self.placed;
        let alone = Settings {
            skirt_loops: if number == 0 { settings.skirt_loops } else { 0 },
            label_objects: self.label,
            // The tower is planned for the layers of the whole plate.
            prime_tower_width: 0.0,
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
        let mut shared = Shared {
            around: around.to_vec(),
            tower: tower.clone(),
            raft_lift: self.raft_lift,
            raft: None,
            plan: self.plan,
        };
        let toolpaths = crate::generate_together(
            &meshes,
            one,
            Placement::AsGiven,
            &alone,
            &mut found,
            self.stop,
            self.progress,
            &mut shared,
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
        let others: Vec<Mesh> = (0..self.objects.len())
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
        for layer in &mut layers {
            for path in &mut layer.paths {
                if let Some(&object) = stack.objects.get(path.object as usize) {
                    path.object = object as u32;
                } else {
                    path.object = NO_OBJECT;
                }
            }
        }
        Ok((layers, shared.raft))
    }
}

/// With several extruders: every layer of the plate prints its extruders
/// one after the other, in the order with the least purge from the one
/// before or as the settings ask (see [`crate::ToolOrder`]), each after its share of the
/// prime tower planned for all layers, and every extruder its paths in
/// their order. A path that no longer follows the one it followed before
/// is travelled to straight, with a retraction. The tower, if any.
fn change_tools(layers: &mut [Layer], settings: &Settings) -> Option<PrimeTower> {
    let flush = settings.flush_matrix().unwrap_or_default();
    let mut tool = layers.iter().flat_map(|l| &l.paths).next()?.extruder;
    let mut orders = Vec::with_capacity(layers.len());
    let sequence = crate::ToolOrder::new(settings);
    for (index, layer) in layers.iter().enumerate() {
        let mut used: Vec<u32> = layer.paths.iter().map(|p| p.extruder).collect();
        used.sort_unstable();
        used.dedup();
        let order = sequence.order(index, used, tool, &flush);
        tool = order.last().copied().unwrap_or(tool);
        orders.push(order);
    }
    let heights: Vec<f64> = layers.iter().map(|l| l.height).collect();
    let tower = PrimeTower::plan(&orders, &heights, settings, settings.flow_ratio, 0);
    let mut position: Point = [0.0, 0.0];
    for (index, (layer, order)) in layers.iter_mut().zip(&orders).enumerate() {
        let mut old: Vec<Option<Path>> = std::mem::take(&mut layer.paths)
            .into_iter()
            .map(Some)
            .collect();
        // The path printed last, by its place before; `None` at the start
        // of the layer or after the tower.
        let mut previous: Option<usize> = None;
        let mut fresh = true;
        for &e in order {
            let start = layer.paths.len();
            if let Some(tower) = &tower {
                tower.push(index, e, &mut position, &mut layer.paths);
            }
            if layer.paths.len() > start {
                fresh = false;
                previous = None;
            }
            for path in &mut layer.paths[start..] {
                path.extruder = e;
            }
            for (i, slot) in old.iter_mut().enumerate() {
                let Some(mut path) = slot.take_if(|p| p.extruder == e) else {
                    continue;
                };
                let follows = match previous {
                    Some(p) => p + 1 == i,
                    None => fresh && i == 0,
                };
                if !follows {
                    path.travel_inside = false;
                    path.travel.clear();
                }
                position = match path.closed {
                    true => path.points.first(),
                    false => path.points.last(),
                }
                .copied()
                .unwrap_or(position);
                previous = Some(i);
                fresh = false;
                layer.paths.push(path);
            }
        }
    }
    tower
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
