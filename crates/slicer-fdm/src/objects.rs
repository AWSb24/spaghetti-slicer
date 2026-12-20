//! Objects on the plate with settings of their own: which settings an
//! object may change, and the region of every layer that each group of
//! objects with the same settings takes.

use slicer_core::slice::slice_mesh;
use slicer_core::{Diagnose, Diagnostic, Mesh, Shapes, parallel_map, polygon};
use slicer_profiles::{InfillPattern, Settings};

use crate::plate::{self, Placement};
use crate::{DEGENERATE_HEIGHT, ObjectRange};

/// Process settings that an object on the plate may set for itself,
/// overriding the plate's: walls and their seam, top and bottom shells,
/// sparse infill, whether it gets supports and from which overhang angle,
/// the speeds and accelerations
/// of its walls, infill, top surfaces and bridges, the speeds of its
/// overhangs and ironing, its fan, flow ratio, and the retraction, wipe
/// and Z hop after its lines, its XY compensation, and its layer height
/// and adaptive layers (see [`crate::generate_plate_with_own_settings`]
/// for how objects with layers of their own print together). Everything
/// else, among it the first layer height, line width, skirt, brim, the
/// shape and speed of supports (their overhang angle counts for the
/// overhangs of the object itself; the reach of the strip they take
/// along walls stays the plate's), the speed and acceleration of the first
/// layer and of travel, the shortest travel that retracts and the minimum
/// layer time, stays the same for the whole plate.
pub const OBJECT_SETTINGS: &[&str] = &[
    "wall_loops",
    "only_one_wall_top",
    "min_width_top_surface",
    "wall_order",
    "seam_position",
    "seam_slope_type",
    "seam_slope_start_height",
    "seam_slope_min_length",
    "seam_slope_steps",
    "seam_slope_inner_walls",
    "seam_slope_entire_loop",
    "scarf_joint_speed",
    "scarf_joint_flow_ratio",
    "seam_slope_conditional",
    "scarf_angle_threshold",
    "scarf_overhang_threshold",
    "top_layers",
    "bottom_layers",
    "infill_density",
    "infill_pattern",
    "infill_angle",
    "infill_connect",
    "infill_overlap",
    "infill_combination",
    "infill_combination_max_layer_height",
    "flush_into_infill",
    "flush_into_objects",
    "outer_wall_line_width",
    "inner_wall_line_width",
    "sparse_infill_line_width",
    "solid_infill_line_width",
    "top_surface_line_width",
    "thick_bridges",
    "supports",
    "brim_width",
    "brim_type",
    "brim_object_gap",
    "support_threshold_angle",
    "outer_wall_speed",
    "inner_wall_speed",
    "infill_speed",
    "bridge_speed",
    "top_surface_speed",
    "gap_infill_speed",
    "small_perimeter_speed",
    "small_perimeter_threshold",
    "overhang_speed",
    "overhang_speed_full",
    "overhang_1_4_speed",
    "overhang_2_4_speed",
    "overhang_3_4_speed",
    "overhang_4_4_speed",
    "ironing_speed",
    "outer_wall_acceleration",
    "inner_wall_acceleration",
    "top_surface_acceleration",
    "infill_acceleration",
    "bridge_acceleration",
    "fan_speed",
    "bridge_fan_speed",
    "overhang_fan_speed",
    "fan_off_layers",
    "full_fan_speed_layer",
    "fan_layer_time",
    "fan_max_speed",
    "flow_ratio",
    "retraction_length",
    "retraction_speed",
    "deretraction_speed",
    "retract_restart_extra",
    "z_hop",
    "wipe_distance",
    "xy_contour_compensation",
    "xy_hole_compensation",
    "layer_height",
    "adaptive_layers",
    "adaptive_layer_quality",
    "layer_height_max_change",
];

/// Settings that an object may also set for a range of its height (see
/// [`HeightRange`]): those of [`OBJECT_SETTINGS`] but flushing into the
/// object and adaptive layers and their limits (walls and their seam, top and bottom shells, sparse
/// infill, whether it gets supports, XY compensation, the layer height, and
/// the speeds, accelerations, fan, flow ratio, retraction and scarf joint
/// that the G-code writer takes for every path by its object and layer,
/// see [`crate::Toolpaths::settings_on`]).
///
/// The layer height of a range sets the height of the layers of its object
/// there; objects with different layer heights at a height print with
/// layers of their own where they can (see
/// [`crate::generate_plate_with_own_settings`]).
pub const RANGE_SETTINGS: &[&str] = &[
    "wall_loops",
    "only_one_wall_top",
    "min_width_top_surface",
    "wall_order",
    "seam_position",
    "seam_slope_type",
    "seam_slope_start_height",
    "seam_slope_min_length",
    "seam_slope_steps",
    "seam_slope_inner_walls",
    "seam_slope_entire_loop",
    "scarf_joint_speed",
    "scarf_joint_flow_ratio",
    "seam_slope_conditional",
    "scarf_angle_threshold",
    "scarf_overhang_threshold",
    "top_layers",
    "bottom_layers",
    "infill_density",
    "infill_pattern",
    "infill_angle",
    "infill_connect",
    "infill_overlap",
    "infill_combination",
    "infill_combination_max_layer_height",
    "outer_wall_line_width",
    "inner_wall_line_width",
    "sparse_infill_line_width",
    "solid_infill_line_width",
    "top_surface_line_width",
    "thick_bridges",
    "supports",
    "support_threshold_angle",
    "outer_wall_speed",
    "inner_wall_speed",
    "infill_speed",
    "bridge_speed",
    "top_surface_speed",
    "gap_infill_speed",
    "small_perimeter_speed",
    "small_perimeter_threshold",
    "overhang_speed",
    "overhang_speed_full",
    "overhang_1_4_speed",
    "overhang_2_4_speed",
    "overhang_3_4_speed",
    "overhang_4_4_speed",
    "ironing_speed",
    "outer_wall_acceleration",
    "inner_wall_acceleration",
    "top_surface_acceleration",
    "infill_acceleration",
    "bridge_acceleration",
    "fan_speed",
    "bridge_fan_speed",
    "overhang_fan_speed",
    "fan_off_layers",
    "full_fan_speed_layer",
    "fan_layer_time",
    "fan_max_speed",
    "flow_ratio",
    "retraction_length",
    "retraction_speed",
    "deretraction_speed",
    "retract_restart_extra",
    "z_hop",
    "wipe_distance",
    "xy_contour_compensation",
    "xy_hole_compensation",
    "layer_height",
];

/// Settings of an object for a range of its height: every layer whose
/// middle lies at least `from` and less than `to` millimetres above the bed
/// prints with the object's settings and `values` over them. Where ranges
/// overlap, the later one counts.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct HeightRange {
    /// Height above the bed where the range starts, in millimetres.
    pub from: f64,
    /// Height above the bed where the range ends, in millimetres; a layer
    /// whose middle lies exactly there is above the range.
    pub to: f64,
    /// Settings by name with their values as text, in the form
    /// [`Settings::set`] takes; only those of [`RANGE_SETTINGS`] count.
    pub values: Vec<(String, String)>,
}

impl HeightRange {
    /// A range from `from` to `to` millimetres that changes nothing yet.
    pub fn new(from: f64, to: f64) -> Self {
        Self {
            from,
            to,
            values: Vec::new(),
        }
    }

    /// Whether a layer whose middle lies `z` millimetres above the bed is
    /// in the range.
    pub fn contains(&self, z: f64) -> bool {
        self.from <= z && z < self.to
    }

    /// Sets `key` to `value`, replacing an earlier value of it.
    fn put(&mut self, key: &str, value: String) {
        match self.values.iter_mut().find(|(k, _)| k == key) {
            Some(entry) => entry.1 = value,
            None => self.values.push((key.to_string(), value)),
        }
    }
}

/// The settings the layers of `range` print with: `object`, the settings
/// of the object, with the values of `range` that are settings of
/// [`RANGE_SETTINGS`] over them.
pub fn range_settings(object: &Settings, range: &HeightRange) -> Settings {
    let mut settings = object.clone();
    let values = range
        .values
        .iter()
        .filter(|(key, _)| RANGE_SETTINGS.contains(&key.as_str()))
        .map(|(key, value)| (key.as_str(), value.as_str()));
    // The values were checked when the range was made; values that do not
    // fit those of the object leave the object's settings as they are.
    if settings.set_all(values).is_err() {
        return object.clone();
    }
    settings
}

/// Layers a settings file in TOML form over `range`, a height range of an
/// object whose settings are `object`, as the command line and the server
/// do. Fails, changing nothing, if the file names a setting outside
/// [`RANGE_SETTINGS`] (`settings.not_per_range`) or holds a value that is
/// not valid.
pub fn apply_range_toml(
    range: &mut HeightRange,
    object: &Settings,
    text: &str,
) -> Result<(), Diagnostic> {
    let keys = Settings::toml_keys(text).map_err(|e| e.diagnostic())?;
    for key in &keys {
        if !RANGE_SETTINGS.contains(&key.as_str()) {
            let allowed = RANGE_SETTINGS.join(", ");
            return Err(Diagnostic::error(
                "settings.not_per_range",
                format!("setting '{key}' cannot be set per height range (allowed: {allowed})"),
            )
            .with("key", key)
            .with("allowed", allowed));
        }
    }
    let mut trial = range_settings(object, range);
    trial.apply_toml(text).map_err(|e| e.diagnostic())?;
    let values = trial.values();
    for key in keys {
        if let Some(value) = values.get(&key) {
            range.put(&key, value.clone());
        }
    }
    Ok(())
}

/// Layers settings by the names of Orca Slicer and Bambu Studio, as their
/// project files store them for a height range of an object, over
/// `range`; `object` are the settings of the object. Only settings of
/// [`RANGE_SETTINGS`] are taken; the others are returned by their Orca
/// name with the reason, as by [`apply_object_orca`].
pub fn apply_range_orca(
    range: &mut HeightRange,
    object: &Settings,
    values: &[(String, String)],
) -> Vec<(String, String)> {
    let mut trial = range_settings(object, range);
    let pairs = values
        .iter()
        .map(|(key, value)| (key.as_str(), value.as_str()));
    let import = slicer_profiles::import_orca_values(pairs, &mut trial.clone());
    let mut skipped = import.skipped;
    for (ours, value, orca) in import.taken {
        if !RANGE_SETTINGS.contains(&ours.as_str()) {
            skipped.push((orca, format!("'{ours}' cannot be set per height range")));
        } else if let Err(error) = trial.set(&ours, &value) {
            skipped.push((orca, error.to_string()));
        } else {
            range.put(&ours, value);
        }
    }
    skipped
}

/// Settings of [`RANGE_SETTINGS`] that a modifier (see [`Modifier`]) may
/// set for the part of its object inside it: its walls (count, order, seam
/// and one wall on top surfaces), the thickness of the top and bottom
/// shells, the sparse infill (density, pattern, angle, connecting its
/// lines) and whether it gets supports.
///
/// A modifier with walls of its own splits the layers of its object at
/// its border: the part inside and the rest each get their walls, along
/// that border too. The top and bottom surfaces are found in the whole
/// object, exactly as without the modifier. Otherwise only the fill area
/// inside the walls is split: the sparse
/// infill inside the modifier gets its pattern, density and angle (at
/// 100 % it is solid infill), the shells inside it are as thick as its
/// `top_layers` and `bottom_layers` ask for, measured against the
/// surfaces of the object. The modifier's own top and bottom therefore
/// start or end no surface: a modifier with 100 % infill inside an object
/// with 15 % fills its part of each layer with solid infill, without
/// extra shells above or below it.
// ponytail: the infill overlap stays that of the object. Lightning infill
// cannot be asked for, because it is planned for a whole region across its
// layers; a modifier of an object with lightning infill keeps that.
pub const MODIFIER_SETTINGS: &[&str] = &[
    "wall_loops",
    "only_one_wall_top",
    "wall_order",
    "seam_position",
    "top_layers",
    "bottom_layers",
    "infill_density",
    "infill_pattern",
    "infill_angle",
    "infill_connect",
    "supports",
];

/// Largest number of modifiers of one object.
pub const MAX_MODIFIERS: usize = 64;

/// A modifier of an object: a mesh that is not printed. Inside its volume
/// the object prints with `values` over its settings; only those of
/// [`MODIFIER_SETTINGS`] count. Where modifiers of an object overlap, the
/// later one counts. A modifier reaches only its own object, never other
/// objects it overlaps.
///
/// The value [`MODIFIER_EXTRUDER`] (an extruder from 1) gives the part of
/// the object inside the modifier to that extruder, as a modifier of a
/// project of Orca Slicer or Bambu Studio with a filament of its own does.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Modifier {
    /// The volume, in the same coordinates as the mesh of its object; it
    /// is moved with the object when that is put on the bed.
    pub mesh: Mesh,
    /// Settings by name with their values as text, in the form
    /// [`Settings::set`] takes, and [`MODIFIER_EXTRUDER`].
    pub values: Vec<(String, String)>,
}

/// The value of a [`Modifier`] that names the extruder, from 1, which
/// prints the part of its object inside it; 0 or none leaves the object's.
/// It is not a setting: with several extruders the part of the object
/// inside the modifier on every layer moves from the regions of the other
/// extruders to that of this one (later modifiers of an object taking
/// from earlier ones), with one extruder it changes nothing but counts
/// among the extruders the model asks for.
pub const MODIFIER_EXTRUDER: &str = "extruder";

impl Modifier {
    /// The extruder, from 0, that prints the part of the object inside
    /// the modifier, if it names one ([`MODIFIER_EXTRUDER`]).
    pub fn extruder(&self) -> Option<u32> {
        let (_, value) = self
            .values
            .iter()
            .rev()
            .find(|(key, _)| key == MODIFIER_EXTRUDER)?;
        value.trim().parse::<u32>().ok()?.checked_sub(1)
    }
}

impl Modifier {
    /// A modifier of the volume `mesh` that changes nothing yet.
    pub fn new(mesh: Mesh) -> Self {
        Self {
            mesh,
            values: Vec::new(),
        }
    }

    /// Sets `key` to `value`, replacing an earlier value of it.
    fn put(&mut self, key: &str, value: String) {
        match self.values.iter_mut().find(|(k, _)| k == key) {
            Some(entry) => entry.1 = value,
            None => self.values.push((key.to_string(), value)),
        }
    }
}

/// The settings inside `modifier`: `object`, the settings of its object on
/// a layer, with the values of the modifier that are settings of
/// [`MODIFIER_SETTINGS`] over them.
pub fn modifier_settings(object: &Settings, modifier: &Modifier) -> Settings {
    let mut settings = object.clone();
    let values = modifier
        .values
        .iter()
        .filter(|(key, _)| MODIFIER_SETTINGS.contains(&key.as_str()))
        .map(|(key, value)| (key.as_str(), value.as_str()));
    // The values were checked when the modifier was made; values that do
    // not fit leave the object's settings as they are, as does lightning
    // infill, which no modifier plans.
    if settings.set_all(values).is_err()
        || (settings.infill_pattern == InfillPattern::Lightning
            && object.infill_pattern != InfillPattern::Lightning)
    {
        return object.clone();
    }
    settings
}

/// Why `key` = `value` cannot be set per modifier, if it cannot.
fn not_per_modifier(key: &str, value: &Settings) -> Option<String> {
    if !MODIFIER_SETTINGS.contains(&key) {
        return Some(format!("'{key}' cannot be set per modifier"));
    }
    (key == "infill_pattern" && value.infill_pattern == InfillPattern::Lightning)
        .then(|| "lightning infill cannot be set per modifier".to_string())
}

/// Layers a settings file in TOML form over `modifier`, a modifier of an
/// object whose settings are `object`, as the command line and the server
/// do. Fails, changing nothing, if the file names a setting outside
/// [`MODIFIER_SETTINGS`] or asks for lightning infill
/// (`settings.not_per_modifier`), or holds a value that is not valid.
pub fn apply_modifier_toml(
    modifier: &mut Modifier,
    object: &Settings,
    text: &str,
) -> Result<(), Diagnostic> {
    let keys = Settings::toml_keys(text).map_err(|e| e.diagnostic())?;
    let refuse = |key: &str, reason: String| {
        let allowed = MODIFIER_SETTINGS.join(", ");
        Diagnostic::error(
            "settings.not_per_modifier",
            format!("{reason} (allowed: {allowed}, not lightning infill)"),
        )
        .with("key", key)
        .with("allowed", allowed)
    };
    for key in &keys {
        if !MODIFIER_SETTINGS.contains(&key.as_str()) {
            return Err(refuse(
                key,
                format!("setting '{key}' cannot be set per modifier"),
            ));
        }
    }
    let mut trial = modifier_settings(object, modifier);
    trial.apply_toml(text).map_err(|e| e.diagnostic())?;
    let values = trial.values();
    for key in &keys {
        if let Some(reason) = not_per_modifier(key, &trial) {
            return Err(refuse(key, reason));
        }
    }
    for key in keys {
        if let Some(value) = values.get(&key) {
            modifier.put(&key, value.clone());
        }
    }
    Ok(())
}

/// Layers settings by the names of Orca Slicer and Bambu Studio, as their
/// project files store them for a modifier of an object, over `modifier`;
/// `object` are the settings of the object. Only settings of
/// [`MODIFIER_SETTINGS`] are taken; the others are returned by their Orca
/// name with the reason, as by [`apply_object_orca`].
pub fn apply_modifier_orca(
    modifier: &mut Modifier,
    object: &Settings,
    values: &[(String, String)],
) -> Vec<(String, String)> {
    let mut trial = modifier_settings(object, modifier);
    let pairs = values
        .iter()
        .map(|(key, value)| (key.as_str(), value.as_str()));
    let import = slicer_profiles::import_orca_values(pairs, &mut trial.clone());
    let mut skipped = import.skipped;
    for (ours, value, orca) in import.taken {
        let mut next = trial.clone();
        if let Err(error) = next.set(&ours, &value) {
            skipped.push((orca, error.to_string()));
        } else if let Some(reason) = not_per_modifier(&ours, &next) {
            skipped.push((orca, reason));
        } else {
            trial = next;
            modifier.put(&ours, value);
        }
    }
    skipped
}

/// The settings of a group of objects: those of their whole height and
/// those of their height ranges.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Group {
    /// The settings outside the ranges.
    pub(crate) settings: Settings,
    /// Where a range starts and ends (see [`HeightRange`]) and the
    /// settings of its layers, which differ from `settings`. Where ranges
    /// overlap, the later one counts.
    pub(crate) ranges: Vec<(f64, f64, Settings)>,
}

impl Group {
    /// A group with `settings` over its whole height.
    pub(crate) fn plain(settings: Settings) -> Self {
        Self {
            settings,
            ranges: Vec::new(),
        }
    }

    /// The settings of the layer whose middle lies `z` above the bed.
    pub(crate) fn at(&self, z: f64) -> &Settings {
        self.ranges
            .iter()
            .rev()
            .find(|(from, to, _)| *from <= z && z < *to)
            .map_or(&self.settings, |(_, _, settings)| settings)
    }

    /// Whether `test` holds for the settings of some height of the group.
    pub(crate) fn any(&self, test: impl Fn(&Settings) -> bool) -> bool {
        test(&self.settings) || self.ranges.iter().any(|(_, _, s)| test(s))
    }
}

/// `settings` with the values an object may set for itself that only the
/// G-code writer uses taken from `values`: speeds, accelerations, fan,
/// flow ratio, retraction and the scarf joint seam. They change how the writer prints the
/// lines of an object (and whether its overhanging walls are slowed
/// down), not where the lines go.
fn with_writer_values(settings: &Settings, values: &Settings) -> Settings {
    Settings {
        outer_wall_speed: values.outer_wall_speed,
        inner_wall_speed: values.inner_wall_speed,
        infill_speed: values.infill_speed,
        bridge_speed: values.bridge_speed,
        top_surface_speed: values.top_surface_speed,
        gap_infill_speed: values.gap_infill_speed,
        small_perimeter_speed: values.small_perimeter_speed,
        small_perimeter_threshold: values.small_perimeter_threshold,
        overhang_speed: values.overhang_speed,
        overhang_speed_full: values.overhang_speed_full,
        overhang_1_4_speed: values.overhang_1_4_speed,
        overhang_2_4_speed: values.overhang_2_4_speed,
        overhang_3_4_speed: values.overhang_3_4_speed,
        overhang_4_4_speed: values.overhang_4_4_speed,
        ironing_speed: values.ironing_speed,
        outer_wall_acceleration: values.outer_wall_acceleration,
        inner_wall_acceleration: values.inner_wall_acceleration,
        top_surface_acceleration: values.top_surface_acceleration,
        infill_acceleration: values.infill_acceleration,
        bridge_acceleration: values.bridge_acceleration,
        fan_speed: values.fan_speed,
        bridge_fan_speed: values.bridge_fan_speed,
        overhang_fan_speed: values.overhang_fan_speed,
        fan_off_layers: values.fan_off_layers,
        full_fan_speed_layer: values.full_fan_speed_layer,
        fan_layer_time: values.fan_layer_time,
        fan_max_speed: values.fan_max_speed,
        flow_ratio: values.flow_ratio,
        retraction_length: values.retraction_length,
        retraction_speed: values.retraction_speed,
        deretraction_speed: values.deretraction_speed,
        retract_restart_extra: values.retract_restart_extra,
        z_hop: values.z_hop,
        wipe_distance: values.wipe_distance,
        seam_slope_type: values.seam_slope_type,
        seam_slope_start_height: values.seam_slope_start_height,
        seam_slope_min_length: values.seam_slope_min_length,
        seam_slope_steps: values.seam_slope_steps,
        seam_slope_inner_walls: values.seam_slope_inner_walls,
        seam_slope_entire_loop: values.seam_slope_entire_loop,
        scarf_joint_speed: values.scarf_joint_speed,
        scarf_joint_flow_ratio: values.scarf_joint_flow_ratio,
        seam_slope_conditional: values.seam_slope_conditional,
        scarf_angle_threshold: values.scarf_angle_threshold,
        scarf_overhang_threshold: values.scarf_overhang_threshold,
        ..settings.clone()
    }
}

/// The settings an object prints with: `plate` with the values of
/// [`OBJECT_SETTINGS`] taken from `own`.
pub fn object_settings(plate: &Settings, own: &Settings) -> Settings {
    let merged = Settings {
        wall_loops: own.wall_loops,
        only_one_wall_top: own.only_one_wall_top,
        min_width_top_surface: own.min_width_top_surface,
        wall_order: own.wall_order,
        seam_position: own.seam_position,
        top_layers: own.top_layers,
        bottom_layers: own.bottom_layers,
        infill_density: own.infill_density,
        infill_pattern: own.infill_pattern,
        infill_angle: own.infill_angle,
        infill_connect: own.infill_connect,
        infill_overlap: own.infill_overlap,
        infill_combination: own.infill_combination,
        infill_combination_max_layer_height: own.infill_combination_max_layer_height,
        flush_into_infill: own.flush_into_infill,
        flush_into_objects: own.flush_into_objects,
        outer_wall_line_width: own.outer_wall_line_width,
        inner_wall_line_width: own.inner_wall_line_width,
        sparse_infill_line_width: own.sparse_infill_line_width,
        solid_infill_line_width: own.solid_infill_line_width,
        top_surface_line_width: own.top_surface_line_width,
        thick_bridges: own.thick_bridges,
        supports: own.supports,
        brim_width: own.brim_width,
        brim_type: own.brim_type,
        brim_object_gap: own.brim_object_gap,
        support_threshold_angle: own.support_threshold_angle,
        xy_contour_compensation: own.xy_contour_compensation,
        xy_hole_compensation: own.xy_hole_compensation,
        layer_height: own.layer_height,
        adaptive_layers: own.adaptive_layers,
        adaptive_layer_quality: own.adaptive_layer_quality,
        layer_height_max_change: own.layer_height_max_change,
        ..plate.clone()
    };
    with_writer_values(&merged, own)
}

/// `range`, the settings of a height range of an object whose settings
/// are `object`, as the layout sees them: without the values only the
/// G-code writer uses and without the layer height, which the layers of
/// the whole plate follow (see [`layer_height_ranges`]).
fn layout_values(range: &Settings, object: &Settings) -> Settings {
    Settings {
        layer_height: object.layer_height,
        ..with_writer_values(range, object)
    }
}

/// The settings of every object (`own[i]` over `plate` for object `i`, the
/// plate's without) for [`crate::Toolpaths::object_settings`], and those
/// of the height ranges `ranges[i]` of the objects whose speeds,
/// accelerations, fan, flow or retraction differ from those of their
/// object, for [`crate::Toolpaths::range_settings`]. The table is empty if
/// every object prints with the plate's speeds, accelerations, fan, flow
/// and retraction, the list if no range changes them; both are empty in
/// vase mode, which leaves the settings of objects out.
pub(crate) fn speed_table(
    count: usize,
    own: &[Option<Settings>],
    ranges: &[Vec<HeightRange>],
    plate: &Settings,
) -> (Vec<Settings>, Vec<ObjectRange>) {
    if plate.spiral_vase {
        return (Vec::new(), Vec::new());
    }
    let table: Vec<Settings> = (0..count)
        .map(|index| match own.get(index) {
            Some(Some(own)) => object_settings(plate, own),
            _ => plate.clone(),
        })
        .collect();
    let mut found = Vec::new();
    for (index, object) in table.iter().enumerate() {
        for range in ranges.get(index).into_iter().flatten() {
            let settings = with_writer_values(object, &range_settings(object, range));
            if settings != *object {
                found.push(ObjectRange {
                    object: index as u32,
                    from: range.from,
                    to: range.to,
                    settings,
                });
            }
        }
    }
    if table.iter().all(|s| with_writer_values(s, plate) == *s) {
        return (Vec::new(), found);
    }
    (table, found)
}

/// The layer heights that the height ranges `ranges[i]` of the objects set
/// (with `layer_height`, over `plate`'s), as (from, to, height) in the
/// order of the objects and their ranges, so that later ones count where
/// they overlap; and whether the objects disagree, that is whether some
/// object gets a layer height of a range it does not have itself.
pub(crate) fn layer_height_ranges(
    count: usize,
    ranges: &[Vec<HeightRange>],
    plate: &Settings,
) -> (Vec<(f64, f64, f64)>, bool) {
    let of = |index: usize| -> Vec<(f64, f64, f64)> {
        ranges
            .get(index)
            .into_iter()
            .flatten()
            .filter_map(|range| {
                let (_, value) = range.values.iter().find(|(key, _)| key == "layer_height")?;
                let mut settings = plate.clone();
                settings.set("layer_height", value).ok()?;
                Some((range.from, range.to, settings.layer_height))
            })
            .collect()
    };
    let own: Vec<Vec<(f64, f64, f64)>> = (0..count).map(of).collect();
    let disagree = own.windows(2).any(|pair| pair[0] != pair[1]);
    if disagree {
        (own.into_iter().flatten().collect(), true)
    } else {
        (own.into_iter().next().unwrap_or_default(), false)
    }
}

/// `settings` with the settings that plan the layers (`layer_height`,
/// `adaptive_layers`, `adaptive_layer_quality`, `layer_height_max_change`)
/// taken from `layers`.
pub(crate) fn with_layers(settings: &Settings, layers: &Settings) -> Settings {
    Settings {
        layer_height: layers.layer_height,
        adaptive_layers: layers.adaptive_layers,
        adaptive_layer_quality: layers.adaptive_layer_quality,
        layer_height_max_change: layers.layer_height_max_change,
        ..settings.clone()
    }
}

/// A stack of layers: objects of a plate whose layers are planned alike.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Stack {
    /// The plate's settings with the settings that plan the layers of the
    /// objects of the stack (see [`with_layers`]).
    pub(crate) settings: Settings,
    /// The layer heights of the height ranges of these objects, as from
    /// [`layer_height_ranges`].
    pub(crate) ranges: Vec<(f64, f64, f64)>,
    /// The objects, in their order on the plate.
    pub(crate) objects: Vec<usize>,
}

/// The objects of a plate of `count` split into stacks by how their
/// layers are planned, in the order of their first objects: object `i`
/// with its settings `own[i]` (the plate's without) and the layer heights
/// of its height ranges `ranges[i]`. Settings that plan nothing count as
/// the plate's: the quality of adaptive layers without them, and the limit
/// on the change without adaptive layers or ranges with layer heights. A
/// plate without own layer settings or ranges with layer heights is one
/// stack whose settings are the plate's.
pub(crate) fn stacks(
    count: usize,
    own: &[Option<Settings>],
    ranges: &[Vec<HeightRange>],
    plate: &Settings,
) -> Vec<Stack> {
    let mut stacks: Vec<Stack> = Vec::new();
    for index in 0..count {
        let object = match own.get(index) {
            Some(Some(own)) => own,
            _ => plate,
        };
        let heights =
            layer_height_ranges(1, ranges.get(index..=index).unwrap_or_default(), plate).0;
        let adaptive = object.adaptive_layers;
        let settings = Settings {
            layer_height: object.layer_height,
            adaptive_layers: adaptive,
            adaptive_layer_quality: if adaptive {
                object.adaptive_layer_quality
            } else {
                plate.adaptive_layer_quality
            },
            layer_height_max_change: if adaptive || !heights.is_empty() {
                object.layer_height_max_change
            } else {
                plate.layer_height_max_change
            },
            ..plate.clone()
        };
        match stacks
            .iter_mut()
            .find(|s| s.settings == settings && s.ranges == heights)
        {
            Some(stack) => stack.objects.push(index),
            None => stacks.push(Stack {
                settings,
                ranges: heights,
                objects: vec![index],
            }),
        }
    }
    stacks
}

/// Layers a settings file in TOML form over `own`, the settings of one
/// object, as the command line and the server do. Fails, changing nothing,
/// if the file names a setting outside [`OBJECT_SETTINGS`] or holds a value
/// that is not valid.
pub fn apply_object_toml(own: &mut Settings, text: &str) -> Result<(), Diagnostic> {
    for key in Settings::toml_keys(text).map_err(|e| e.diagnostic())? {
        if !OBJECT_SETTINGS.contains(&key.as_str()) {
            let allowed = OBJECT_SETTINGS.join(", ");
            return Err(Diagnostic::error(
                "settings.not_per_object",
                format!("setting '{key}' cannot be set per object (allowed: {allowed})"),
            )
            .with("key", key)
            .with("allowed", allowed));
        }
    }
    own.apply_toml(text).map_err(|e| e.diagnostic())
}

/// Layers settings by the names of Orca Slicer and Bambu Studio, as their
/// project files store them for a single object, over `own`, the settings
/// of that object. Only settings of [`OBJECT_SETTINGS`] are taken; those
/// without a counterpart, with values that are not valid and those that
/// cannot be set per object are returned by their Orca name with the
/// reason.
pub fn apply_object_orca(own: &mut Settings, values: &[(String, String)]) -> Vec<(String, String)> {
    let mut trial = own.clone();
    let pairs = values
        .iter()
        .map(|(key, value)| (key.as_str(), value.as_str()));
    let import = slicer_profiles::import_orca_values(pairs, &mut trial);
    let mut skipped = import.skipped;
    for (ours, value, orca) in import.taken {
        if !OBJECT_SETTINGS.contains(&ours.as_str()) {
            skipped.push((orca, format!("'{ours}' cannot be set per object")));
        } else if let Err(error) = own.set(&ours, &value) {
            skipped.push((orca, error.to_string()));
        }
    }
    skipped
}

/// The different settings among `count` objects, the first of them those
/// of the first object, and for every object the index of its settings.
/// Object `i` has `own[i]` if given, otherwise the plate's, and the height
/// ranges `ranges[i]` (none if the slice is shorter); ranges that change
/// nothing are left out. Speeds, accelerations, fan, flow and retraction
/// do not count: every group and range has the plate's, and the G-code
/// writer takes those of every object and range from [`speed_table`], so
/// objects and ranges that differ only in them are laid out exactly as if
/// they did not. Nor does the layer height of a range, which the layers
/// of the whole plate follow ([`layer_height_ranges`]).
pub(crate) fn groups(
    count: usize,
    own: &[Option<Settings>],
    ranges: &[Vec<HeightRange>],
    plate: &Settings,
) -> (Vec<Group>, Vec<usize>) {
    let mut groups: Vec<Group> = Vec::new();
    let mut membership = Vec::with_capacity(count);
    for index in 0..count {
        let settings = match own.get(index) {
            Some(Some(own)) => with_writer_values(&object_settings(plate, own), plate),
            _ => plate.clone(),
        };
        let ranges = ranges
            .get(index)
            .into_iter()
            .flatten()
            .filter_map(|range| {
                let own = layout_values(&range_settings(&settings, range), &settings);
                (own != settings).then_some((range.from, range.to, own))
            })
            .collect();
        let settings = Group { settings, ranges };
        let group = match groups.iter().position(|g| *g == settings) {
            Some(group) => group,
            None => {
                groups.push(settings);
                groups.len() - 1
            }
        };
        membership.push(group);
    }
    if groups.is_empty() {
        groups.push(Group::plain(plate.clone()));
    }
    (groups, membership)
}

/// For every group of objects, the part of every layer it takes, cut at
/// `cut_heights` after the objects were put on the bed as for the whole
/// plate and moved by `shift`. Where objects of different groups overlap,
/// the later group takes the overlap.
// ponytail: every group is repaired and cut once more on its own, so the
// work of preparing and cutting grows with the number of groups. Keeping
// track of which object every triangle comes from through the repair is
// the upgrade.
pub(crate) fn regions(
    objects: &[Mesh],
    placement: Placement,
    membership: &[usize],
    groups: usize,
    shift: Option<[f64; 3]>,
    cut_heights: &[f64],
) -> Vec<Vec<Shapes>> {
    let own: Vec<Vec<Shapes>> = (0..groups)
        .map(|group| {
            let members: Vec<Mesh> = objects
                .iter()
                .zip(membership)
                .filter(|&(_, &m)| m == group)
                .map(|(object, _)| object.clone())
                .collect();
            // Repaired as the whole plate was, which reported it.
            let mut mesh = plate::merge(&members, placement);
            mesh.repair(DEGENERATE_HEIGHT);
            if let Some(shift) = shift {
                mesh.translate(shift);
            }
            slice_mesh(&mesh, cut_heights)
        })
        .collect();
    (0..groups)
        .map(|group| {
            parallel_map(cut_heights.len(), |index| {
                own[group + 1..]
                    .iter()
                    .fold(own[group][index].clone(), |region, later| {
                        polygon::difference(&region, &later[index])
                    })
            })
        })
        .collect()
}

/// On every layer (cut at `cut_heights`), everything that groups whose
/// supports are `on` on that layer take, with the parts of their objects
/// inside `modifiers` that say otherwise taken out or added.
pub(crate) fn with_supports(
    regions: &[Vec<Shapes>],
    groups: &[Group],
    modifiers: &[ModifierArea],
    cut_heights: &[f64],
    on: bool,
) -> Vec<Shapes> {
    let layers = regions.first().map_or(0, Vec::len);
    parallel_map(layers, |index| {
        let z = cut_heights.get(index).copied().unwrap_or(0.0);
        let mut area = Vec::new();
        for (number, (region, group)) in regions.iter().zip(groups).enumerate() {
            let region = &region[index];
            let mut own = if group.at(z).supports == on {
                Some(std::borrow::Cow::Borrowed(region))
            } else {
                None
            };
            // Later modifiers count over earlier ones.
            for modifier in modifiers.iter().filter(|m| m.group == number) {
                let inside = &modifier.area[index];
                if inside.is_empty() {
                    continue;
                }
                let none = Vec::new();
                let current = own.as_deref().unwrap_or(&none);
                let next = if modifier.settings.at(z).supports == on {
                    polygon::union(current, &polygon::intersection(region, inside))
                } else {
                    polygon::difference(current, inside)
                };
                own = Some(std::borrow::Cow::Owned(next));
            }
            if let Some(own) = own {
                area = polygon::union(&area, &own);
            }
        }
        area
    })
}

/// A modifier of an object (see [`Modifier`]) as the layers see it: the
/// group of its object, the settings inside it on every height (those of
/// the group with the modifier's values over them) and the part of its
/// object inside it on every layer.
#[derive(Debug, Clone)]
pub(crate) struct ModifierArea {
    /// Index of the group of its object.
    pub(crate) group: usize,
    /// The settings inside it by height.
    pub(crate) settings: Group,
    /// The part of its object inside it on every layer; empty until
    /// [`modifier_areas`] cuts it.
    pub(crate) area: Vec<Shapes>,
    /// Index of its object.
    object: usize,
    /// Index of the modifier among those of its object.
    number: usize,
}

/// Whether `test` holds for the settings of some height of a group or
/// inside one of `modifiers`.
pub(crate) fn any_setting(
    groups: &[Group],
    modifiers: &[ModifierArea],
    test: impl Fn(&Settings) -> bool,
) -> bool {
    groups.iter().any(|g| g.any(&test)) || modifiers.iter().any(|m| m.settings.any(&test))
}

/// The modifiers of every object (`modifiers[i]` those of object `i`,
/// whose group is `membership[i]`) that change anything, with the settings
/// inside them, in the order of the objects and their modifiers; not yet
/// cut (see [`modifier_areas`]).
pub(crate) fn modifier_groups(
    modifiers: &[Vec<Modifier>],
    groups: &[Group],
    membership: &[usize],
) -> Vec<ModifierArea> {
    let mut found = Vec::new();
    for (object, list) in modifiers.iter().enumerate() {
        let Some(group_index) = membership.get(object).copied() else {
            continue;
        };
        let Some(group) = groups.get(group_index) else {
            continue;
        };
        for (number, modifier) in list.iter().enumerate().take(MAX_MODIFIERS) {
            let settings = Group {
                settings: modifier_settings(&group.settings, modifier),
                ranges: group
                    .ranges
                    .iter()
                    .map(|(from, to, s)| (*from, *to, modifier_settings(s, modifier)))
                    .collect(),
            };
            if settings != *group {
                found.push(ModifierArea {
                    group: group_index,
                    settings,
                    area: Vec::new(),
                    object,
                    number,
                });
            }
        }
    }
    found
}

/// Cuts the modifiers found by [`modifier_groups`] at `cut_heights`, after
/// they were put on the bed with their objects as for the whole plate and
/// moved by `shift`: on every layer the part of its object inside it.
pub(crate) fn modifier_areas(
    found: &mut [ModifierArea],
    objects: &[Mesh],
    modifiers: &[Vec<Modifier>],
    placement: Placement,
    shift: Option<[f64; 3]>,
    cut_heights: &[f64],
) {
    let pairs: Vec<(usize, usize)> = found.iter().map(|m| (m.object, m.number)).collect();
    let areas = inside_modifiers(&pairs, objects, modifiers, placement, shift, cut_heights);
    for (modifier, area) in found.iter_mut().zip(areas) {
        modifier.area = area;
    }
}

/// The part of its object inside every modifier of `pairs` (the index of
/// the object and of the modifier among those of the object) on every
/// layer, cut at `cut_heights` after the objects were put on the bed as
/// for the whole plate and moved by `shift`; empty for a modifier that
/// does not exist.
pub(crate) fn inside_modifiers(
    pairs: &[(usize, usize)],
    objects: &[Mesh],
    modifiers: &[Vec<Modifier>],
    placement: Placement,
    shift: Option<[f64; 3]>,
    cut_heights: &[f64],
) -> Vec<Vec<Shapes>> {
    // Repaired, put on the bed with the object and cut, as the plate is.
    let cut = |mut mesh: Mesh, lift: f64| {
        mesh.repair(DEGENERATE_HEIGHT);
        let [x, y, z] = shift.unwrap_or([0.0; 3]);
        mesh.translate([x, y, z - lift]);
        slice_mesh(&mesh, cut_heights)
    };
    let mut current: Option<(usize, Vec<Shapes>)> = None;
    let mut areas = Vec::with_capacity(pairs.len());
    for &(object_index, number) in pairs {
        let (Some(object), Some(volume)) = (
            objects.get(object_index),
            modifiers
                .get(object_index)
                .and_then(|list| list.get(number)),
        ) else {
            areas.push(Vec::new());
            continue;
        };
        // An object placed as given stands on the bed on its own; its
        // modifiers go down with it.
        let lift = match (placement, object.bounds()) {
            (Placement::AsGiven, Some((min, _))) => min[2],
            _ => 0.0,
        };
        if current.as_ref().is_none_or(|(o, _)| *o != object_index) {
            current = Some((object_index, cut(object.clone(), lift)));
        }
        let Some((_, own)) = &current else {
            areas.push(Vec::new());
            continue;
        };
        let inside = cut(volume.mesh.clone(), lift);
        areas.push(parallel_map(cut_heights.len(), |index| {
            match (own.get(index), inside.get(index)) {
                (Some(own), Some(inside)) if !own.is_empty() && !inside.is_empty() => {
                    polygon::intersection(own, inside)
                }
                _ => Vec::new(),
            }
        }));
    }
    areas
}

/// The modifiers of every object (`modifiers[i]` those of object `i`)
/// that give the part of their object inside them an extruder of their
/// own (see [`Modifier::extruder`]): the index of the object, of the
/// modifier and the extruder, in the order of the objects and their
/// modifiers.
pub(crate) fn extruder_modifiers(modifiers: &[Vec<Modifier>]) -> Vec<(usize, usize, u32)> {
    let mut found = Vec::new();
    for (object, list) in modifiers.iter().enumerate() {
        for (number, modifier) in list.iter().enumerate().take(MAX_MODIFIERS) {
            if let Some(extruder) = modifier.extruder() {
                found.push((object, number, extruder));
            }
        }
    }
    found
}

/// The modifiers of the objects of group `group` on layer `index`, whose
/// middle lies `z` above the bed: the part of the layer that each one
/// takes, with later ones taking where they overlap earlier ones, and the
/// settings there. Modifiers that change nothing on this layer are left
/// out.
pub(crate) fn modifiers_at(
    modifiers: &[ModifierArea],
    group: usize,
    index: usize,
    z: f64,
    settings: &Settings,
) -> Vec<(Shapes, Settings)> {
    let mut found: Vec<(Shapes, Settings)> = Vec::new();
    for modifier in modifiers.iter().filter(|m| m.group == group) {
        let Some(area) = modifier.area.get(index).filter(|a| !a.is_empty()) else {
            continue;
        };
        // A later modifier takes its part from earlier ones, even if it
        // gives it the object's own settings again.
        for (earlier, _) in &mut found {
            *earlier = polygon::difference(earlier, area);
        }
        let inside = modifier.settings.at(z);
        if inside != settings {
            found.push((area.clone(), inside.clone()));
        }
    }
    found.retain(|(area, _)| !area.is_empty());
    found
}

/// The regions to print with their extruder, the index of their group and
/// its settings: the regions of the extruders (`extruders`, empty if one
/// extruder prints everything) split by the regions of the groups of
/// objects (`objects`, empty if all objects have the same settings, which
/// are `single`, group 0). Without either, empty.
pub(crate) fn split<'a>(
    extruders: Vec<(u32, Vec<Shapes>)>,
    objects: Vec<Vec<Shapes>>,
    groups: &'a [Group],
    extruder: u32,
    single: &'a Group,
) -> Vec<(u32, usize, &'a Group, Vec<Shapes>)> {
    if objects.is_empty() {
        return extruders
            .into_iter()
            .map(|(e, region)| (e, 0, single, region))
            .collect();
    }
    if extruders.is_empty() {
        return objects
            .into_iter()
            .zip(groups)
            .enumerate()
            .map(|(number, (region, group))| (extruder, number, group, region))
            .collect();
    }
    let mut regions = Vec::new();
    for (e, region) in &extruders {
        for (number, (area, group)) in objects.iter().zip(groups).enumerate() {
            let part = parallel_map(region.len(), |index| {
                polygon::intersection(&region[index], &area[index])
            });
            regions.push((*e, number, group, part));
        }
    }
    regions
}

/// Where a setting may be set: for the whole plate, for an object, for a
/// height range of an object, inside a modifier (the one kind of volume
/// with settings, see [`crate::project::VolumeKind::settings`]).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Scopes {
    /// In the settings of the plate (every setting).
    pub plate: bool,
    /// In the settings of an object ([`OBJECT_SETTINGS`]).
    pub object: bool,
    /// In a height range ([`RANGE_SETTINGS`]).
    pub range: bool,
    /// In a modifier ([`MODIFIER_SETTINGS`]).
    pub modifier: bool,
}

/// Where setting `key` may be set; nowhere for an unknown key.
pub fn scopes(key: &str) -> Scopes {
    Scopes {
        plate: slicer_profiles::setting_info(key).is_some(),
        object: OBJECT_SETTINGS.contains(&key),
        range: RANGE_SETTINGS.contains(&key),
        modifier: MODIFIER_SETTINGS.contains(&key),
    }
}

/// One setting as a settings list shows it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SettingEntry {
    /// What it is: key, group, kind, choices, unit and description.
    pub info: &'static slicer_profiles::SettingInfo,
    /// Where it may be set.
    pub scopes: Scopes,
    /// The smallest and largest value allowed, for numbers; some depend on
    /// other settings, so they are those of the settings asked with.
    pub limits: Option<(f64, f64)>,
}

/// Every setting in the order of [`Settings`], with where it may be set
/// and its limits under `settings`: one table for the settings lists of
/// plate, object, height range and modifier.
pub fn setting_entries(settings: &Settings) -> Vec<SettingEntry> {
    let limits = settings.limits();
    (slicer_profiles::SETTINGS_INFO.iter())
        .map(|info| SettingEntry {
            info,
            scopes: scopes(info.key),
            limits: (limits.iter())
                .find(|(key, ..)| *key == info.key)
                .map(|&(_, _, low, high)| (low, high)),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use std::sync::atomic::AtomicBool;

    use slicer_core::Diagnostics;
    use slicer_profiles::{InfillPattern, SeamPosition, SeamSlopeType, WallOrder};

    #[test]
    fn every_setting_has_its_scopes_and_limits() {
        let base = Settings::default();
        let values = base.values();
        let entries = setting_entries(&base);
        assert_eq!(entries.len(), values.len());
        for entry in &entries {
            let key = entry.info.key;
            assert!(entry.scopes.plate, "{key}");
            assert_eq!(entry.scopes, scopes(key));
            // Numbers have limits that hold their default.
            if let Some((low, high)) = entry.limits {
                let value: f64 = values[key].parse().unwrap();
                assert!(low <= value && value <= high, "{key}");
            }
        }
        // A setting of an object, height range or modifier is a setting,
        // and set there it is taken.
        for key in OBJECT_SETTINGS
            .iter()
            .chain(RANGE_SETTINGS)
            .chain(MODIFIER_SETTINGS)
        {
            assert!(scopes(key).plate, "{key}");
            assert!(values.contains_key(*key), "{key}");
        }
        for &key in RANGE_SETTINGS {
            let range = HeightRange {
                from: 0.0,
                to: 1.0,
                values: vec![(key.to_string(), values[key].clone())],
            };
            assert_eq!(
                range_settings(&base, &range).values()[key],
                values[key],
                "{key}"
            );
        }
        assert_eq!(scopes("no_such_setting"), Scopes::default());
        assert!(scopes("wall_loops").object && !scopes("first_layer_height").object);
    }

    use super::*;
    use crate::{
        Layer, OwnSettings, Path, PathKind, Progress, Toolpaths,
        generate_plate_with_object_settings, generate_plate_with_own_settings,
    };

    /// Slices `objects` where they are, object `i` with `own[i]`.
    fn slice(
        objects: &[Mesh],
        own: &[Option<Settings>],
        settings: &Settings,
    ) -> (Toolpaths, Diagnostics) {
        let mut diagnostics = Diagnostics::new();
        let toolpaths = generate_plate_with_object_settings(
            objects,
            own,
            Placement::AsGiven,
            settings,
            &mut diagnostics,
            &AtomicBool::new(false),
            &Progress::new(),
        )
        .unwrap();
        (toolpaths, diagnostics)
    }

    /// A 20 mm cube with its smallest corner at `x`, 50 mm.
    fn cube(x: f64) -> Mesh {
        let mut mesh = Mesh::cuboid(20.0, 20.0, 20.0);
        mesh.translate([x, 50.0, 0.0]);
        mesh
    }

    /// A column with a plate on top that reaches out on both sides, its
    /// smallest corner at `x`, 50 mm.
    fn tee(x: f64) -> Mesh {
        let mut mesh = Mesh::cuboid(10.0, 10.0, 12.0);
        mesh.translate([x + 10.0, 50.0, 0.0]);
        let mut plate = Mesh::cuboid(30.0, 10.0, 2.0);
        plate.translate([x, 50.0, 10.0]);
        mesh.merge(&plate);
        mesh
    }

    /// The kinds of the paths of `layer` that lie left of X = 100 (the
    /// first object) or right of it (the second).
    fn kinds(layer: &Layer, left: bool) -> Vec<PathKind> {
        let mut kinds: Vec<PathKind> = layer
            .paths
            .iter()
            .filter(|p| (p.points[0][0] < 100.0) == left)
            .map(|p| p.kind)
            .collect();
        kinds.sort_by_key(|k| *k as u8);
        kinds.dedup();
        kinds
    }

    #[test]
    fn objects_print_with_their_own_walls_and_infill() {
        let settings = Settings {
            skirt_loops: 0,
            ..Settings::default()
        };
        let objects = [cube(20.0), cube(140.0)];
        let solid = Settings {
            infill_density: 100.0,
            wall_loops: 3,
            ..Settings::default()
        };
        let empty = Settings {
            infill_density: 0.0,
            ..Settings::default()
        };
        let (plain, _) = slice(&objects, &[], &settings);
        let (toolpaths, diagnostics) = slice(&objects, &[Some(solid), Some(empty)], &settings);
        assert!(diagnostics.is_empty(), "{:?}", diagnostics.codes());
        assert_eq!(toolpaths.layers.len(), plain.layers.len());
        use PathKind::*;
        let middle = &toolpaths.layers[50];
        assert_eq!(
            kinds(&plain.layers[50], true),
            [OuterWall, InnerWall, SparseInfill]
        );
        assert_eq!(kinds(middle, true), [OuterWall, InnerWall, SolidInfill]);
        assert_eq!(kinds(middle, false), [OuterWall, InnerWall]);
        let loops = |kind: PathKind, left: bool| {
            middle
                .paths
                .iter()
                .filter(|p| p.kind == kind && (p.points[0][0] < 100.0) == left)
                .count()
        };
        assert_eq!((loops(InnerWall, true), loops(InnerWall, false)), (2, 1));
        // Top and bottom stay solid on the empty one.
        assert_eq!(
            kinds(&toolpaths.layers[1], false),
            [OuterWall, InnerWall, SolidInfill]
        );
    }

    #[test]
    fn objects_print_with_their_own_line_widths() {
        let settings = Settings {
            skirt_loops: 0,
            label_objects: true,
            ..Settings::default()
        };
        let objects = [cube(20.0), cube(140.0)];
        let wide = Settings {
            outer_wall_line_width: 0.6,
            sparse_infill_line_width: 0.7,
            ..Settings::default()
        };
        let (toolpaths, _) = slice(&objects, &[None, Some(wide)], &settings);
        let widths = |object: u32, kind: PathKind| {
            let mut found: Vec<Option<f64>> = toolpaths.layers[50]
                .paths
                .iter()
                .filter(|p| p.object == object && p.kind == kind)
                .map(|p| p.width)
                .collect();
            found.dedup();
            found
        };
        assert_eq!(widths(0, PathKind::OuterWall), [None]);
        assert_eq!(widths(0, PathKind::SparseInfill), [None]);
        assert_eq!(widths(1, PathKind::OuterWall), [Some(0.6)]);
        assert_eq!(widths(1, PathKind::SparseInfill), [Some(0.7)]);
        assert_eq!(widths(1, PathKind::InnerWall), [None]);
        // The wider outer wall pushes the inner one further in.
        let lowest_x = |object: u32| {
            toolpaths.layers[50]
                .paths
                .iter()
                .filter(|p| p.object == object && p.kind == PathKind::InnerWall)
                .flat_map(|p| p.points.iter())
                .map(|p| p[0])
                .fold(f64::INFINITY, f64::min)
        };
        let shift = (lowest_x(1) - 140.0) - (lowest_x(0) - 20.0);
        assert!((shift - 0.15).abs() < 0.01, "{shift}");
    }

    #[test]
    fn objects_without_own_values_print_as_before() {
        let settings = Settings::default();
        let objects = [cube(20.0), tee(140.0)];
        let (plain, warnings) = slice(&objects, &[], &settings);
        // Own settings that equal the plate's, or differ only in keys an
        // object cannot change, are no settings of its own.
        let same = Settings {
            skirt_loops: 7,
            ..settings.clone()
        };
        let (own, own_warnings) = slice(&objects, &[Some(same), Some(settings.clone())], &settings);
        assert_eq!(own, plain);
        assert_eq!(own_warnings.codes(), warnings.codes());
        // Equal own settings on all objects are the plate's.
        let dense = Settings {
            infill_density: 40.0,
            ..settings.clone()
        };
        let (both, _) = slice(
            &objects,
            &[Some(dense.clone()), Some(dense.clone())],
            &settings,
        );
        assert_eq!(both, slice(&objects, &[], &dense).0);
    }

    #[test]
    fn objects_with_own_settings_are_repaired_as_the_plate() {
        let settings = Settings {
            skirt_loops: 0,
            ..Settings::default()
        };
        let solid = Settings {
            infill_density: 100.0,
            ..Settings::default()
        };
        // The second cube inside out, without its left side and with every
        // other triangle twice: only removing the repeated triangles shows
        // the hole that is to be closed.
        let mut broken = cube(140.0);
        let vertices = broken.vertices.clone();
        broken
            .triangles
            .retain(|t| !t.iter().all(|&v| vertices[v as usize][0] == 140.0));
        assert_eq!(broken.triangles.len(), 10);
        for t in &mut broken.triangles {
            t.swap(1, 2);
        }
        broken.triangles.extend(broken.triangles.clone());
        let objects = [cube(20.0), broken];
        let (plain, warnings) = slice(&objects, &[], &settings);
        assert_eq!(warnings.codes(), ["mesh.repaired"]);
        let (own, own_warnings) = slice(&objects, &[None, Some(solid)], &settings);
        assert_eq!(own_warnings.codes(), warnings.codes());
        // The object has the walls of the plate's repair (up to where they
        // start and rounding: its region is cut out of the layer), and its
        // settings on all of it.
        let walls = |toolpaths: &Toolpaths| -> Vec<f64> {
            toolpaths
                .layers
                .iter()
                .map(|layer| {
                    layer
                        .paths
                        .iter()
                        .filter(|p| {
                            p.points[0][0] > 100.0
                                && matches!(p.kind, PathKind::OuterWall | PathKind::InnerWall)
                        })
                        .map(|p| {
                            let mut length: f64 = p
                                .points
                                .windows(2)
                                .map(|w| polygon::distance(w[0], w[1]))
                                .sum();
                            if p.closed {
                                length +=
                                    polygon::distance(p.points[0], p.points[p.points.len() - 1]);
                            }
                            length
                        })
                        .sum()
                })
                .collect()
        };
        let (own_walls, plain_walls) = (walls(&own), walls(&plain));
        assert_eq!(own_walls.len(), plain_walls.len());
        for (layer, (a, b)) in own_walls.iter().zip(&plain_walls).enumerate() {
            assert!(*b > 0.0 && (a - b).abs() < 1e-3, "layer {layer}: {a} {b}");
        }
        use PathKind::*;
        assert!(kinds(&plain.layers[50], false).contains(&SparseInfill));
        assert_eq!(
            kinds(&own.layers[50], false),
            [OuterWall, InnerWall, SolidInfill]
        );
    }

    #[test]
    fn supports_go_only_under_objects_that_ask_for_them() {
        let objects = [tee(20.0), tee(140.0)];
        let with = Settings {
            supports: true,
            ..Settings::default()
        };
        let without = Settings::default();
        let supported = |toolpaths: &Toolpaths, left: bool| {
            toolpaths
                .layers
                .iter()
                .any(|layer| kinds(layer, left).contains(&PathKind::Support))
        };
        // The plate has none, the first object asks for them; then the
        // other way round.
        for (plate, own) in [(&without, &with), (&with, &without)] {
            let (toolpaths, warnings) = slice(&objects, &[Some(own.clone()), None], plate);
            assert_eq!(supported(&toolpaths, true), own.supports);
            assert_eq!(supported(&toolpaths, false), plate.supports);
            assert_eq!(warnings.codes(), ["slicing.unsupported_overhangs"]);
        }
    }

    #[test]
    fn the_brim_can_be_set_for_one_object() {
        let objects = [cube(20.0), cube(140.0)];
        let plate = |width: f64| Settings {
            brim_width: width,
            skirt_loops: 0,
            ..Settings::default()
        };
        // Where the brim lines are: on the first (left) and second object.
        let brims = |toolpaths: &Toolpaths| {
            let mut sides = [false; 2];
            for path in toolpaths
                .layers
                .iter()
                .flat_map(|layer| &layer.paths)
                .filter(|path| path.kind == PathKind::Brim)
            {
                for point in &path.points {
                    sides[usize::from(point[0] > 100.0)] = true;
                }
            }
            sides
        };
        let (none, _) = slice(&objects, &[], &plate(0.0));
        assert_eq!(brims(&none), [false, false]);
        let (both, _) = slice(&objects, &[], &plate(3.0));
        assert_eq!(brims(&both), [true, true]);
        // A brim for the second object alone, and none for it.
        let (second, _) = slice(&objects, &[None, Some(plate(3.0))], &plate(0.0));
        assert_eq!(brims(&second), [false, true]);
        let (first, _) = slice(&objects, &[None, Some(plate(0.0))], &plate(3.0));
        assert_eq!(brims(&first), [true, false]);
        // Different widths: the wider brim reaches further out.
        let reach = |toolpaths: &Toolpaths| {
            toolpaths
                .layers
                .iter()
                .flat_map(|layer| &layer.paths)
                .filter(|path| path.kind == PathKind::Brim)
                .flat_map(|path| &path.points)
                .map(|point| point[0])
                .fold(f64::INFINITY, f64::min)
        };
        let (wide, _) = slice(&objects, &[Some(plate(6.0)), None], &plate(3.0));
        let (narrow, _) = slice(&objects, &[], &plate(3.0));
        assert!(reach(&wide) < reach(&narrow) - 2.0);
    }

    #[test]
    fn the_support_angle_can_be_set_for_one_object() {
        // A box leaning 30 degrees from the vertical, its underside rising
        // at 30 degrees from the horizontal: supported at 70, not at 20.
        let leaning = |x: f64| {
            let mut mesh = Mesh::cuboid(10.0, 10.0, 20.0);
            mesh.rotate_x(30f64.to_radians());
            let (low, _) = mesh.bounds().unwrap();
            mesh.translate([x, 60.0, -low[2]]);
            mesh
        };
        let objects = [leaning(40.0), leaning(140.0)];
        let plate = |angle: f64| Settings {
            supports: true,
            support_threshold_angle: angle,
            ..Settings::default()
        };
        // Where the supports of the first (left) and second object stand.
        let supported = |toolpaths: &Toolpaths| {
            let mut sides = [false; 2];
            for path in toolpaths
                .layers
                .iter()
                .flat_map(|layer| &layer.paths)
                .filter(|path| path.kind == PathKind::Support)
            {
                sides[usize::from(path.points[0][0] > 100.0)] = true;
            }
            sides
        };
        let (flat, _) = slice(&objects, &[None, None], &plate(20.0));
        assert_eq!(supported(&flat), [false, false]);
        let (steep, _) = slice(&objects, &[None, None], &plate(70.0));
        assert_eq!(supported(&steep), [true, true]);
        // The angle of the second object alone.
        let (second, _) = slice(&objects, &[None, Some(plate(70.0))], &plate(20.0));
        assert_eq!(supported(&second), [false, true]);
        let (first, _) = slice(&objects, &[Some(plate(70.0)), None], &plate(20.0));
        assert_eq!(supported(&first), [true, false]);
        // The same for the layers of a height range of the second object.
        let ranges = [
            Vec::new(),
            vec![range(
                0.0,
                100.0,
                &plate(20.0),
                "support_threshold_angle = 70",
            )],
        ];
        let (ranged, _) = slice_ranges(&objects, &ranges, &plate(20.0));
        assert_eq!(supported(&ranged), [false, true]);
    }

    #[test]
    fn only_objects_with_an_overhang_speed_get_overhang_walls() {
        let objects = [tee(20.0), tee(140.0)];
        let slow = Settings {
            overhang_speed: 15.0,
            ..Settings::default()
        };
        let plain = Settings::default();
        let overhangs = |toolpaths: &Toolpaths, left: bool| {
            toolpaths
                .layers
                .iter()
                .any(|layer| kinds(layer, left).contains(&PathKind::OverhangWall))
        };
        // The plate has none, the first object asks for them; then the
        // other way round.
        for (plate, own) in [(&plain, &slow), (&slow, &plain)] {
            let (toolpaths, _) = slice(&objects, &[Some(own.clone()), None], plate);
            assert_eq!(toolpaths.object_settings.len(), 2);
            assert_eq!(overhangs(&toolpaths, true), own.overhang_speed > 0.0);
            assert_eq!(overhangs(&toolpaths, false), plate.overhang_speed > 0.0);
            // Speeds alone leave the layout as it was: the groups are the
            // same, only the overhangs are split.
            let (alone, _) = slice(&objects, &[], plate);
            assert_eq!(toolpaths.layers.len(), alone.layers.len());
        }
    }

    #[test]
    fn own_settings_and_several_extruders() {
        let settings = Settings {
            skirt_loops: 0,
            extruder_count: 2,
            ..Settings::default()
        };
        let mut second = cube(140.0);
        second.extruders = vec![1; second.triangles.len()];
        let objects = [cube(20.0), second];
        let solid = Settings {
            infill_density: 100.0,
            ..Settings::default()
        };
        let (toolpaths, _) = slice(&objects, &[Some(solid)], &settings);
        let middle = &toolpaths.layers[50];
        use PathKind::*;
        assert_eq!(kinds(middle, true), [OuterWall, InnerWall, SolidInfill]);
        assert_eq!(
            kinds(middle, false),
            [OuterWall, InnerWall, SparseInfill, PrimeTower]
        );
        for path in middle.paths.iter().filter(|p| p.kind != PrimeTower) {
            let left = path.points[0][0] < 100.0;
            assert_eq!(path.extruder, if left { 0 } else { 1 });
        }
    }

    #[test]
    fn objects_take_only_their_own_keys() {
        let plate = Settings::default();
        let own = Settings {
            wall_loops: 4,
            only_one_wall_top: true,
            min_width_top_surface: 2.0,
            wall_order: WallOrder::OuterInner,
            seam_position: SeamPosition::Corner,
            seam_slope_type: SeamSlopeType::All,
            seam_slope_start_height: 0.05,
            seam_slope_min_length: 10.0,
            seam_slope_steps: 5,
            seam_slope_inner_walls: true,
            seam_slope_entire_loop: true,
            scarf_joint_speed: 30.0,
            scarf_joint_flow_ratio: 0.9,
            seam_slope_conditional: true,
            scarf_angle_threshold: 120.0,
            scarf_overhang_threshold: 30.0,
            top_layers: 2,
            bottom_layers: 7,
            infill_density: 100.0,
            infill_pattern: InfillPattern::Gyroid,
            infill_angle: 10.0,
            infill_connect: false,
            infill_overlap: 30.0,
            infill_combination: true,
            infill_combination_max_layer_height: 0.3,
            outer_wall_line_width: 0.42,
            inner_wall_line_width: 0.5,
            sparse_infill_line_width: 0.6,
            solid_infill_line_width: 0.55,
            top_surface_line_width: 0.4,
            thick_bridges: true,
            supports: true,
            support_threshold_angle: 45.0,
            outer_wall_speed: 21.0,
            inner_wall_speed: 22.0,
            top_surface_speed: 26.0,
            gap_infill_speed: 27.0,
            small_perimeter_speed: 12.0,
            small_perimeter_threshold: 3.0,
            infill_speed: 23.0,
            bridge_speed: 24.0,
            overhang_speed: 25.0,
            overhang_speed_full: 26.0,
            overhang_1_4_speed: 31.0,
            overhang_2_4_speed: 32.0,
            overhang_3_4_speed: 33.0,
            overhang_4_4_speed: 34.0,
            ironing_speed: 27.0,
            outer_wall_acceleration: 500.0,
            inner_wall_acceleration: 1000.0,
            top_surface_acceleration: 800.0,
            infill_acceleration: 3000.0,
            bridge_acceleration: 600.0,
            fan_speed: 30.0,
            bridge_fan_speed: 40.0,
            overhang_fan_speed: 50.0,
            fan_off_layers: 3,
            full_fan_speed_layer: 6,
            fan_layer_time: 12.0,
            fan_max_speed: 60.0,
            flow_ratio: 0.9,
            retraction_length: 2.0,
            retraction_speed: 25.0,
            deretraction_speed: 20.0,
            retract_restart_extra: 0.1,
            z_hop: 0.4,
            wipe_distance: 1.5,
            xy_contour_compensation: -0.1,
            xy_hole_compensation: 0.15,
            layer_height: 0.1,
            adaptive_layers: true,
            adaptive_layer_quality: 50.0,
            layer_height_max_change: 20.0,
            flush_into_infill: true,
            flush_into_objects: true,
            brim_width: 5.0,
            brim_type: slicer_profiles::BrimType::Inner,
            brim_object_gap: 0.5,
            first_layer_speed: 10.0,
            travel_speed: 100.0,
            travel_acceleration: 5000.0,
            first_layer_acceleration: 300.0,
            ..Settings::default()
        };
        let mixed = object_settings(&plate, &own).values();
        let (plate, own) = (plate.values(), own.values());
        for (key, value) in &mixed {
            if OBJECT_SETTINGS.contains(&key.as_str()) {
                assert_ne!(own[key], plate[key], "{key} unchanged in the test");
                assert_eq!(*value, own[key], "{key}");
            } else {
                assert_eq!(*value, plate[key], "{key}");
            }
        }
        for key in OBJECT_SETTINGS {
            assert!(mixed.contains_key(*key), "{key}");
        }
    }

    #[test]
    fn project_values_of_an_object_are_restricted_to_its_keys() {
        let mut own = Settings::default();
        let values: Vec<(String, String)> = [
            ("sparse_infill_density", "35%"),
            ("wall_loops", "5"),
            ("layer_height", "0.1"),
            ("brim_width", "3"),
            ("skirt_loops", "4"),
            ("support_type", "tree(auto)"),
            ("top_shell_layers", "-3"),
            ("fan_max_speed", "40"),
            ("filament_flow_ratio", "0.95"),
            ("filament_retraction_length", "1.5"),
        ]
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
        let skipped = apply_object_orca(&mut own, &values);
        assert_eq!(own.infill_density, 35.0);
        assert_eq!(own.wall_loops, 5);
        // Fan, flow and retraction of the filament are taken per object too.
        assert_eq!(own.fan_speed, 40.0);
        assert_eq!(own.flow_ratio, 0.95);
        assert_eq!(own.retraction_length, 1.5);
        // The layer height and the brim of an object are taken too, the
        // skirt is not.
        assert_eq!(own.layer_height, 0.1);
        assert_eq!(own.brim_width, 3.0);
        assert_eq!(own.skirt_loops, Settings::default().skirt_loops);
        let mut keys: Vec<&str> = skipped.iter().map(|(key, _)| key.as_str()).collect();
        keys.sort_unstable();
        assert_eq!(keys, ["skirt_loops", "support_type", "top_shell_layers"]);
        assert!(
            skipped
                .iter()
                .any(|(key, reason)| key == "skirt_loops" && reason.contains("per object"))
        );
    }

    #[test]
    fn objects_with_equal_settings_share_a_group() {
        let plate = Settings::default();
        let dense = Settings {
            infill_density: 100.0,
            ..Settings::default()
        };
        // Only the keys of an object count: another skirt is the plate's
        // settings again.
        let thin = Settings {
            skirt_loops: 5,
            ..Settings::default()
        };
        let own = [None, Some(dense.clone()), Some(thin), Some(dense)];
        let (groups, membership) = groups(5, &own, &[], &plate);
        assert_eq!(membership, [0, 1, 0, 1, 0]);
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0], Group::plain(plate.clone()));
        assert_eq!(groups[1].settings.infill_density, 100.0);
        assert_eq!(
            super::groups(0, &[], &[], &plate).0,
            [Group::plain(plate.clone())]
        );
        // Ranges that change nothing are none; others make a group of
        // their own.
        let mut same = HeightRange::new(5.0, 10.0);
        same.put("infill_density", plate.infill_density.to_string());
        let mut walls = HeightRange::new(5.0, 10.0);
        walls.put("wall_loops", "5".into());
        let ranges = [vec![], vec![], vec![same], vec![walls]];
        let (groups, membership) = super::groups(4, &own, &ranges, &plate);
        assert_eq!(membership, [0, 1, 0, 2]);
        assert_eq!(groups[2].settings, groups[1].settings);
        assert_eq!(groups[2].at(4.9).wall_loops, plate.wall_loops);
        assert_eq!(groups[2].at(5.0).wall_loops, 5);
        assert_eq!(groups[2].at(9.9).infill_density, 100.0);
        assert_eq!(groups[2].at(10.0).wall_loops, plate.wall_loops);
    }

    /// Slices `objects` where they are, object `i` with the height ranges
    /// `ranges[i]`.
    fn slice_ranges(
        objects: &[Mesh],
        ranges: &[Vec<HeightRange>],
        settings: &Settings,
    ) -> (Toolpaths, Diagnostics) {
        let mut diagnostics = Diagnostics::new();
        let own = OwnSettings {
            ranges,
            ..OwnSettings::default()
        };
        let toolpaths = generate_plate_with_own_settings(
            objects,
            own,
            Placement::AsGiven,
            settings,
            &mut diagnostics,
            &AtomicBool::new(false),
            &Progress::new(),
        )
        .unwrap();
        (toolpaths, diagnostics)
    }

    /// A range from `from` to `to` millimetres with the settings `text`
    /// over `settings`.
    fn range(from: f64, to: f64, settings: &Settings, text: &str) -> HeightRange {
        let mut range = HeightRange::new(from, to);
        apply_range_toml(&mut range, settings, text).unwrap();
        range
    }

    /// Height of the middle of `layer` above the bed.
    fn middle(layer: &Layer) -> f64 {
        layer.z - layer.height / 2.0
    }

    #[test]
    fn layers_in_a_height_range_print_with_its_settings() {
        let settings = Settings {
            skirt_loops: 0,
            ..Settings::default()
        };
        let objects = [cube(20.0)];
        let (plain, plain_warnings) = slice(&objects, &[], &settings);
        let dense = range(
            10.0,
            20.0,
            &settings,
            "infill_density = 100.0\nwall_loops = 4",
        );
        let (toolpaths, warnings) = slice_ranges(&objects, &[vec![dense]], &settings);
        assert_eq!(warnings.codes(), plain_warnings.codes());
        assert_eq!(toolpaths.layers.len(), plain.layers.len());
        use PathKind::*;
        let inner = |layer: &Layer| layer.paths.iter().filter(|p| p.kind == InnerWall).count();
        let below: Vec<usize> = (0..plain.layers.len())
            .filter(|&i| middle(&plain.layers[i]) < 10.0)
            .collect();
        let border = below.len();
        // Below the range everything is as without it, up to the last layer
        // under the border, which stays sparse: no top surface there.
        assert_eq!(toolpaths.layers[..border], plain.layers[..border]);
        assert_eq!(
            kinds(&toolpaths.layers[border - 1], true),
            [OuterWall, InnerWall, SparseInfill]
        );
        // From the first layer whose middle lies above 10 mm, the range's.
        for layer in &toolpaths.layers[border..toolpaths.layers.len() - 6] {
            assert!(middle(layer) >= 10.0);
            assert_eq!(kinds(layer, true), [OuterWall, InnerWall, SolidInfill]);
            assert_eq!(inner(layer), 3);
        }
        assert_eq!(inner(&plain.layers[border]), 1);

        // Without infill above the border, the first layer of the range is
        // no bottom surface either.
        let empty = range(10.0, 20.0, &settings, "infill_density = 0.0");
        let (toolpaths, _) = slice_ranges(&objects, &[vec![empty]], &settings);
        assert_eq!(toolpaths.layers[..border], plain.layers[..border]);
        assert_eq!(
            kinds(&toolpaths.layers[border], true),
            [OuterWall, InnerWall]
        );
        assert_eq!(
            kinds(&toolpaths.layers[border + 5], true),
            [OuterWall, InnerWall]
        );
        // The top stays solid.
        let top = toolpaths.layers.last().unwrap();
        assert_eq!(kinds(top, true), [OuterWall, InnerWall, TopSurface]);
    }

    #[test]
    fn ranges_that_change_nothing_print_as_before() {
        let settings = Settings::default();
        let objects = [cube(20.0), tee(140.0)];
        let (plain, warnings) = slice(&objects, &[], &settings);
        // The plate's own values, and no ranges at all.
        let text = settings.to_toml_keys(&["wall_loops", "infill_density", "supports"]);
        let same = range(5.0, 15.0, &settings, &text);
        assert_eq!(same.values.len(), 3);
        for ranges in [vec![vec![same.clone()], vec![same]], vec![vec![], vec![]]] {
            let (own, own_warnings) = slice_ranges(&objects, &ranges, &settings);
            assert_eq!(own, plain);
            assert_eq!(own_warnings.codes(), warnings.codes());
        }
        // A range above the object makes it a group of its own, which
        // prints the same kinds of paths.
        let outside = range(30.0, 40.0, &settings, "wall_loops = 5");
        let (own, _) = slice_ranges(&objects, &[vec![], vec![outside]], &settings);
        assert_eq!(own.layers.len(), plain.layers.len());
        for (layer, before) in own.layers.iter().zip(&plain.layers) {
            for left in [true, false] {
                assert_eq!(kinds(layer, left), kinds(before, left));
            }
        }
    }

    #[test]
    fn supports_follow_the_height_ranges() {
        let objects = [tee(20.0)];
        let plate = Settings::default();
        let supported = |toolpaths: &Toolpaths| {
            toolpaths
                .layers
                .iter()
                .any(|layer| kinds(layer, true).contains(&PathKind::Support))
        };
        // The overhang is at 10 mm: a range around it brings supports, one
        // below it does not.
        let around = range(9.0, 20.0, &plate, "supports = true");
        let (toolpaths, warnings) = slice_ranges(&objects, &[vec![around]], &plate);
        assert!(supported(&toolpaths));
        assert!(warnings.is_empty(), "{:?}", warnings.codes());
        let low = range(0.0, 5.0, &plate, "supports = true");
        let (toolpaths, warnings) = slice_ranges(&objects, &[vec![low]], &plate);
        assert!(!supported(&toolpaths));
        assert_eq!(warnings.codes(), ["slicing.unsupported_overhangs"]);
        // And the other way round.
        let with = Settings {
            supports: true,
            ..plate.clone()
        };
        let around = range(9.0, 20.0, &with, "supports = false");
        let (toolpaths, _) = slice_ranges(&objects, &[vec![around]], &with);
        assert!(!supported(&toolpaths));
    }

    #[test]
    fn speeds_of_a_range_reach_only_the_writer() {
        let settings = Settings {
            skirt_loops: 0,
            ..Settings::default()
        };
        let objects = [cube(20.0)];
        let (plain, _) = slice(&objects, &[], &settings);
        let fast = range(
            10.0,
            20.0,
            &settings,
            "outer_wall_speed = 15.0\nfan_speed = 30.0",
        );
        let (toolpaths, _) = slice_ranges(&objects, &[vec![fast.clone()]], &settings);
        // The layers are the same; only the writer sees the range.
        assert_eq!(toolpaths.layers, plain.layers);
        assert!(toolpaths.object_settings.is_empty());
        let [own] = toolpaths.range_settings.as_slice() else {
            panic!("{:?}", toolpaths.range_settings);
        };
        assert_eq!((own.object, own.from, own.to), (0, 10.0, 20.0));
        assert_eq!(
            (own.settings.outer_wall_speed, own.settings.fan_speed),
            (15.0, 30.0)
        );
        assert_eq!(own.settings.inner_wall_speed, settings.inner_wall_speed);
        for layer in &toolpaths.layers {
            let wall = layer.paths.iter().find(|p| p.kind == PathKind::OuterWall);
            let wall = wall.unwrap();
            assert_eq!(wall.object, 0);
            let speed = toolpaths
                .settings_on(wall, layer, &settings)
                .outer_wall_speed;
            let wanted = if middle(layer) >= 10.0 {
                15.0
            } else {
                settings.outer_wall_speed
            };
            assert_eq!(speed, wanted, "{}", layer.z);
            assert_eq!(toolpaths.settings_of(wall, &settings), &settings);
        }

        // Over the speeds of an object, on a plate of two: the other object
        // keeps the plate's, the range starts from those of its object.
        let objects = [cube(20.0), cube(140.0)];
        let own = Settings {
            inner_wall_speed: 20.0,
            ..settings.clone()
        };
        let labelled = Settings {
            label_objects: true,
            ..settings.clone()
        };
        let (plain, _) = slice(&objects, &[], &labelled);
        let mut diagnostics = Diagnostics::new();
        let toolpaths = generate_plate_with_own_settings(
            &objects,
            OwnSettings {
                objects: &[None, Some(own)],
                ranges: &[vec![], vec![fast]],
                ..OwnSettings::default()
            },
            Placement::AsGiven,
            &settings,
            &mut diagnostics,
            &AtomicBool::new(false),
            &Progress::new(),
        )
        .unwrap();
        assert_eq!(toolpaths.layers, plain.layers);
        assert_eq!(toolpaths.object_settings.len(), 2);
        assert_eq!(toolpaths.range_settings.len(), 1);
        let ranged = &toolpaths.range_settings[0];
        assert_eq!(ranged.object, 1);
        assert_eq!(
            (
                ranged.settings.outer_wall_speed,
                ranged.settings.inner_wall_speed
            ),
            (15.0, 20.0)
        );
        let top = toolpaths.layers.last().unwrap();
        for path in top.paths.iter().filter(|p| p.kind == PathKind::OuterWall) {
            let speed = toolpaths.settings_on(path, top, &settings).outer_wall_speed;
            let wanted = if path.object == 1 {
                15.0
            } else {
                settings.outer_wall_speed
            };
            assert_eq!(speed, wanted);
        }
    }

    #[test]
    fn layer_heights_of_ranges_reach_the_whole_plate() {
        let settings = Settings {
            skirt_loops: 0,
            ..Settings::default()
        };
        let objects = [cube(20.0)];
        let (plain, plain_warnings) = slice(&objects, &[], &settings);
        let thin = range(10.0, 20.0, &settings, "layer_height = 0.1");
        let (toolpaths, warnings) = slice_ranges(&objects, &[vec![thin.clone()]], &settings);
        assert_eq!(warnings.codes(), plain_warnings.codes());
        let layers = &toolpaths.layers;
        assert_eq!(layers.len(), 1 + 49 + 100);
        for layer in &layers[1..] {
            let wanted = if middle(layer) >= 10.0 { 0.1 } else { 0.2 };
            assert!((layer.height - wanted).abs() < 1e-9, "{}", layer.z);
        }
        assert!((layers.last().unwrap().z - 20.0).abs() < 1e-9);
        // Below the range the layers are as without it.
        assert_eq!(layers[..50], plain.layers[..50]);
        // The top shell keeps its thickness: five layers of 0.2 mm are ten
        // of 0.1 mm.
        let solid = |layer: &Layer| {
            let kinds = kinds(layer, true);
            kinds.contains(&PathKind::SolidInfill) || kinds.contains(&PathKind::TopSurface)
        };
        let count = layers.len();
        assert!(layers[count - 10..].iter().all(solid));
        assert!(kinds(&layers[count - 11], true).contains(&PathKind::SparseInfill));

        // On a plate of two the range of one object sets only its own
        // layers: both print together on the layers of either, every object
        // only on its own, with lines as thick as its own layers.
        let objects = [cube(20.0), cube(140.0)];
        let (two, warnings) = slice_ranges(&objects, &[vec![], vec![thin.clone()]], &settings);
        assert!(warnings.is_empty(), "{:?}", warnings.codes());
        assert_eq!(two.layers.len(), layers.len());
        let mut left_layers = 0;
        for (layer, alone) in two.layers.iter().zip(layers) {
            assert!((layer.z - alone.z).abs() < 1e-9);
            assert!((layer.height - alone.height).abs() < 1e-9);
            let left = layer.paths.iter().filter(|p| p.points[0][0] < 100.0);
            let right = layer.paths.iter().filter(|p| p.points[0][0] > 100.0);
            assert!(right.clone().all(|p| p.height.is_none()));
            assert!(right.count() > 0);
            let mut left = left.peekable();
            if left.peek().is_some() {
                left_layers += 1;
                // Every 0.2 mm, on the thin layers 0.2 mm thick.
                assert!((layer.z / 0.2 - (layer.z / 0.2).round()).abs() < 1e-6);
                for path in left {
                    let wanted = (layer.height < 0.15).then_some(0.2);
                    assert_eq!(path.height.map(|h| (h * 1e6).round() / 1e6), wanted);
                }
            }
        }
        assert_eq!(left_layers, plain.layers.len());
        // On a raft they keep their layers: one raft goes under both, with
        // the skirt around it, and both stand on it.
        let raft = Settings {
            raft_layers: 2,
            skirt_loops: 1,
            ..settings.clone()
        };
        let (rafted, warnings) = slice_ranges(&objects, &[vec![], vec![thin.clone()]], &raft);
        assert!(warnings.is_empty(), "{:?}", warnings.codes());
        let lift = crate::raft::lift(&raft);
        assert_eq!(rafted.layers.len(), two.layers.len() + 2);
        for layer in &rafted.layers[..2] {
            let kinds = |left: bool| {
                layer
                    .paths
                    .iter()
                    .filter(move |p| (p.points[0][0] < 100.0) == left)
                    .filter(|p| matches!(p.kind, PathKind::Support | PathKind::SupportInterface))
                    .count()
            };
            assert!(kinds(true) > 0 && kinds(false) > 0);
        }
        let skirts = |layer: &Layer| {
            layer
                .paths
                .iter()
                .filter(|p| p.kind == PathKind::Skirt)
                .count()
        };
        assert!(skirts(&rafted.layers[0]) > 0);
        assert!(rafted.layers[2..].iter().all(|l| skirts(l) == 0));
        for (layer, alone) in rafted.layers[2..].iter().zip(&two.layers) {
            assert!((layer.z - alone.z - lift).abs() < 1e-9);
            assert!((layer.height - alone.height).abs() < 1e-9);
        }
        // The same range on both is one stack of layers.
        let both = [vec![thin.clone()], vec![thin.clone()]];
        let (_, warnings) = slice_ranges(&objects, &both, &settings);
        assert!(
            !warnings
                .codes()
                .contains(&"slicing.range_layer_height_plate")
        );
        // Printed one after the other, every object has its own layers.
        let sequential = Settings {
            sequential_print: true,
            ..settings.clone()
        };
        let (apart, warnings) = slice_ranges(&objects, &[vec![], vec![thin.clone()]], &sequential);
        assert!(warnings.is_empty(), "{:?}", warnings.codes());
        assert_eq!(apart.layers.len(), plain.layers.len() + layers.len());
        let (first, second) = apart.layers.split_at(plain.layers.len());
        assert!(first.iter().all(|l| (l.height - 0.2).abs() < 1e-9));
        assert!(second.iter().any(|l| (l.height - 0.1).abs() < 1e-9));

        // With adaptive layers the range keeps its height and the layers
        // below it stay adaptive (on vertical walls as thick as allowed).
        let adaptive = Settings {
            adaptive_layers: true,
            ..settings.clone()
        };
        let (plain, plain_warnings) = slice(&[cube(20.0)], &[], &adaptive);
        let (own, warnings) = slice_ranges(&[cube(20.0)], &[vec![thin]], &adaptive);
        assert_eq!(warnings.codes(), plain_warnings.codes());
        let layers = &own.layers;
        assert!((layers.last().unwrap().z - 20.0).abs() < 1e-9);
        assert!(layers.iter().any(|l| (l.z - 10.0).abs() < 1e-9));
        for layer in &layers[1..] {
            if middle(layer) >= 10.0 {
                assert!((layer.height - 0.1).abs() < 1e-9, "{}", layer.z);
            } else {
                assert!(layer.height > 0.29, "{}", layer.z);
            }
        }
        assert!(layers.len() < plain.layers.len() + 100);
    }

    /// The smallest and largest X of the outer walls of `layer` left of
    /// X = 100 (the first object) or right of it (the second).
    fn outer_x(layer: &Layer, left: bool) -> (f64, f64) {
        layer
            .paths
            .iter()
            .filter(|p| p.kind == PathKind::OuterWall && (p.points[0][0] < 100.0) == left)
            .flat_map(|p| p.points.iter())
            .fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), p| {
                (a.min(p[0]), b.max(p[0]))
            })
    }

    #[test]
    fn objects_and_ranges_take_their_own_xy_compensation() {
        let settings = Settings {
            skirt_loops: 0,
            ..Settings::default()
        };
        let objects = [cube(20.0), cube(140.0)];
        let (plain, _) = slice(&objects, &[], &settings);
        let shrunk = Settings {
            xy_contour_compensation: -0.2,
            ..settings.clone()
        };
        let (own, _) = slice(&objects, &[None, Some(shrunk.clone())], &settings);
        assert_eq!(own.layers.len(), plain.layers.len());
        for index in [5, 50, 90] {
            let (before, after) = (&plain.layers[index], &own.layers[index]);
            assert_eq!(outer_x(before, true), outer_x(after, true));
            let (a, b) = outer_x(before, false);
            let (c, d) = outer_x(after, false);
            assert!(
                (c - a - 0.2).abs() < 1e-3 && (b - d - 0.2).abs() < 1e-3,
                "{a} {b} {c} {d}"
            );
        }
        // The same on both is the plate's.
        let (both, _) = slice(
            &objects,
            &[Some(shrunk.clone()), Some(shrunk.clone())],
            &settings,
        );
        let (plate, _) = slice(&objects, &[], &shrunk);
        assert_eq!(both, plate);
        // A range grows the layers whose middle lies in it.
        let grown = range(10.0, 15.0, &settings, "xy_contour_compensation = 0.3");
        let (ranged, _) = slice_ranges(&objects[..1], &[vec![grown]], &settings);
        let (alone, _) = slice(&objects[..1], &[], &settings);
        for (layer, before) in ranged.layers.iter().zip(&alone.layers).skip(1) {
            let (a, b) = outer_x(before, true);
            let (c, d) = outer_x(layer, true);
            let wanted = if (10.0..15.0).contains(&middle(layer)) {
                0.3
            } else {
                0.0
            };
            assert!(
                (a - c - wanted).abs() < 1e-3 && (d - b - wanted).abs() < 1e-3,
                "{}",
                layer.z
            );
        }
    }

    #[test]
    fn brims_of_other_stacks_keep_off_an_object() {
        // Two cubes 4 mm apart, each with an 8 mm brim; the second has
        // layers of its own.
        let settings = Settings {
            brim_width: 8.0,
            ..Settings::default()
        };
        let objects = [cube(20.0), cube(44.0)];
        let thin = Settings {
            layer_height: 0.1,
            ..settings.clone()
        };
        let (two, warnings) = slice(&objects, &[None, Some(thin)], &settings);
        assert!(warnings.is_empty(), "{:?}", warnings.codes());
        // Points every 0.1 mm along the brim lines.
        let mut brim: Vec<slicer_core::Point> = Vec::new();
        for path in two.layers[0]
            .paths
            .iter()
            .filter(|p| p.kind == PathKind::Brim)
        {
            let mut points = path.points.clone();
            if path.closed {
                points.push(points[0]);
            }
            for w in points.windows(2) {
                let n = (slicer_core::polygon::distance(w[0], w[1]) / 0.1)
                    .ceil()
                    .max(1.0);
                for k in 0..=n as usize {
                    let t = k as f64 / n;
                    brim.push([
                        w[0][0] + (w[1][0] - w[0][0]) * t,
                        w[0][1] + (w[1][1] - w[0][1]) * t,
                    ]);
                }
            }
        }
        assert!(!brim.is_empty());
        // No brim line runs through either cube.
        let inside = |p: &slicer_core::Point, x: f64| {
            p[0] > x + 0.01 && p[0] < x + 19.99 && p[1] > 50.01 && p[1] < 69.99
        };
        let bad: Vec<_> = brim
            .iter()
            .filter(|p| inside(p, 20.0) || inside(p, 44.0))
            .take(5)
            .collect();
        assert!(bad.is_empty(), "{bad:?}");
        // Between them both brims still reach in.
        assert!(brim.iter().any(|p| p[0] > 40.0 && p[0] < 44.0));
    }

    #[test]
    fn objects_with_their_own_layer_height_print_next_to_others() {
        let settings = Settings {
            skirt_loops: 1,
            ..Settings::default()
        };
        let objects = [cube(20.0), cube(140.0)];
        let thin = Settings {
            layer_height: 0.1,
            ..settings.clone()
        };
        let (plain, _) = slice(&objects[..1], &[], &settings);
        let (two, warnings) = slice(&objects, &[None, Some(thin.clone())], &settings);
        assert!(warnings.is_empty(), "{:?}", warnings.codes());
        // The second sets the printed layers: 0.2 mm, then every 0.1 mm.
        assert_eq!(two.layers.len(), 1 + 198);
        let mut left: f64 = 0.0;
        let mut left_layers = Vec::new();
        for layer in &two.layers {
            let paths: Vec<&Path> = layer
                .paths
                .iter()
                .filter(|p| p.kind != PathKind::Skirt && p.points[0][0] < 100.0)
                .collect();
            if let Some(first) = paths.first() {
                // Every object prints on its own layers, with lines as thick
                // as they are.
                let thick = first.height.unwrap_or(layer.height);
                assert!(
                    paths
                        .iter()
                        .all(|p| p.height.unwrap_or(layer.height) == thick)
                );
                left += thick;
                left_layers.push(layer.z);
            }
            assert!(layer.paths.iter().any(|p| p.points[0][0] > 100.0));
        }
        assert!((left - 20.0).abs() < 1e-6, "{left}");
        let alone: Vec<f64> = plain.layers.iter().map(|l| l.z).collect();
        assert_eq!(left_layers.len(), alone.len());
        for (a, b) in left_layers.iter().zip(&alone) {
            assert!((a - b).abs() < 1e-6);
        }
        // The skirt goes once around both.
        let skirt: Vec<&Path> = two.layers[0]
            .paths
            .iter()
            .filter(|p| p.kind == PathKind::Skirt)
            .collect();
        assert_eq!(skirt.len(), 1);
        let xs = skirt[0].points.iter().map(|p| p[0]);
        let (low, high) = xs.fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), x| {
            (a.min(x), b.max(x))
        });
        assert!(low < 20.0 && high > 160.0, "{low} {high}");
        // With several extruders, the second object printed by the second
        // one, they keep their layers and share one prime tower, which the
        // skirt goes around too; every layer changes tools once at most.
        let several = Settings {
            extruder_count: 2,
            ..settings.clone()
        };
        let mut coloured = objects.clone();
        coloured[1].extruders = vec![1; coloured[1].triangles.len()];
        let (shared, warnings) = slice(&coloured, &[None, Some(thin.clone())], &several);
        assert!(warnings.is_empty(), "{:?}", warnings.codes());
        assert_eq!(shared.layers.len(), two.layers.len());
        let mut changes = 0;
        for layer in &shared.layers {
            let mut runs: Vec<u32> = layer.paths.iter().map(|p| p.extruder).collect();
            runs.dedup();
            assert!(runs.len() <= 2, "{runs:?}");
            changes += runs.len() - 1;
            let tower = layer
                .paths
                .iter()
                .filter(|p| p.kind == PathKind::PrimeTower);
            assert!(
                tower
                    .flat_map(|p| &p.points)
                    .all(|p| p[0] > 180.0 && p[1] > 180.0)
            );
        }
        assert_eq!(changes, 100);
        assert!(
            shared.layers[1]
                .paths
                .iter()
                .any(|p| p.kind == PathKind::PrimeTower)
        );
        let skirt = shared.layers[0]
            .paths
            .iter()
            .filter(|p| p.kind == PathKind::Skirt);
        // The skirt goes around the objects, not around the tower.
        let reach = skirt.flat_map(|p| &p.points).map(|p| p[1]);
        assert!(reach.fold(f64::MIN, f64::max) < 180.0);
        // Printed one after the other, the second has its own layers.
        let sequential = Settings {
            sequential_print: true,
            ..settings.clone()
        };
        let (apart, _) = slice(&objects, &[None, Some(thin)], &sequential);
        assert_eq!(apart.layers.len(), plain.layers.len() + 1 + 198);
    }

    #[test]
    fn ranges_take_only_their_own_keys() {
        let object = Settings {
            wall_loops: 3,
            ..Settings::default()
        };
        let mut range = HeightRange::new(10.0, 20.0);
        apply_range_toml(
            &mut range,
            &object,
            "infill_density = 100.0\ntop_layers = 2",
        )
        .unwrap();
        apply_range_toml(&mut range, &object, "infill_density = 50.0").unwrap();
        assert_eq!(range.values.len(), 2);
        let layers = range_settings(&object, &range);
        assert_eq!(layers.infill_density, 50.0);
        assert_eq!(layers.top_layers, 2);
        assert_eq!(layers.wall_loops, 3);
        // Travel and line width stay those of the plate.
        for text in ["travel_speed = 200.0", "line_width = 0.5"] {
            let error = apply_range_toml(&mut range, &object, text).unwrap_err();
            assert_eq!(error.code, "settings.not_per_range");
        }
        assert!(apply_range_toml(&mut range, &object, "wall_loops = -1").is_err());
        assert_eq!(range.values.len(), 2);
        // Speeds, fan, flow, retraction and the layer height may be set.
        let text = "infill_speed = 20.0
fan_speed = 30.0
flow_ratio = 0.9
layer_height = 0.1";
        apply_range_toml(&mut range, &object, text).unwrap();
        let layers = range_settings(&object, &range);
        assert_eq!(
            (layers.infill_speed, layers.fan_speed, layers.flow_ratio),
            (20.0, 30.0, 0.9)
        );
        assert_eq!(layers.layer_height, 0.1);
        // Values set by hand outside the keys are ignored.
        range.put("travel_speed", "99".into());
        assert_eq!(
            range_settings(&object, &range).travel_speed,
            object.travel_speed
        );
        // Every key of an object may be set per range but adaptive layers
        // and their limits, what soaks up changes of filament, and the
        // brim, which is only on the first layer.
        let adaptive = [
            "brim_width",
            "brim_type",
            "brim_object_gap",
            "flush_into_infill",
            "flush_into_objects",
            "adaptive_layers",
            "adaptive_layer_quality",
            "layer_height_max_change",
        ];
        for key in RANGE_SETTINGS {
            assert!(OBJECT_SETTINGS.contains(key), "{key}");
        }
        for key in OBJECT_SETTINGS {
            assert!(
                RANGE_SETTINGS.contains(key) != adaptive.contains(key),
                "{key}"
            );
        }
        assert!(range.contains(10.0) && range.contains(19.99) && !range.contains(20.0));
    }

    #[test]
    fn project_values_of_a_range_are_restricted_to_its_keys() {
        let object = Settings::default();
        let mut range = HeightRange::new(0.0, 5.0);
        let values: Vec<(String, String)> = [
            ("sparse_infill_density", "100%"),
            ("wall_loops", "4"),
            ("layer_height", "0.1"),
            ("outer_wall_speed", "30"),
            ("travel_speed", "300"),
            ("line_width", "0.5"),
        ]
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
        let skipped = apply_range_orca(&mut range, &object, &values);
        let layers = range_settings(&object, &range);
        assert_eq!((layers.infill_density, layers.wall_loops), (100.0, 4));
        assert_eq!((layers.layer_height, layers.outer_wall_speed), (0.1, 30.0));
        let mut keys: Vec<&str> = skipped.iter().map(|(key, _)| key.as_str()).collect();
        keys.sort_unstable();
        assert_eq!(keys, ["line_width", "travel_speed"]);
        assert!(
            skipped
                .iter()
                .all(|(_, reason)| reason.contains("height range"))
        );
    }

    /// Slices `objects` placed as `placement`, object `i` with the
    /// modifiers `modifiers[i]`.
    fn slice_modifiers(
        objects: &[Mesh],
        modifiers: &[Vec<Modifier>],
        placement: Placement,
        settings: &Settings,
    ) -> (Toolpaths, Diagnostics) {
        let mut diagnostics = Diagnostics::new();
        let own = OwnSettings {
            modifiers,
            ..OwnSettings::default()
        };
        let toolpaths = generate_plate_with_own_settings(
            objects,
            own,
            placement,
            settings,
            &mut diagnostics,
            &AtomicBool::new(false),
            &Progress::new(),
        )
        .unwrap();
        (toolpaths, diagnostics)
    }

    /// A cube of `size` mm with its smallest corner at `corner`, as a
    /// modifier with the settings `text` over `settings`.
    fn modifier(corner: [f64; 3], size: f64, settings: &Settings, text: &str) -> Modifier {
        let mut mesh = Mesh::cuboid(size, size, size);
        mesh.translate(corner);
        let mut modifier = Modifier::new(mesh);
        apply_modifier_toml(&mut modifier, settings, text).unwrap();
        modifier
    }

    /// Whether every point of `path` lies within `margin` of the square
    /// from `lo` to `hi` (X and Y).
    fn within(path: &crate::Path, lo: [f64; 2], hi: [f64; 2], margin: f64) -> bool {
        path.points
            .iter()
            .all(|p| (0..2).all(|a| p[a] >= lo[a] - margin && p[a] <= hi[a] + margin))
    }

    #[test]
    fn modifiers_with_an_extruder_print_the_inside_with_it() {
        let mut settings = Settings {
            skirt_loops: 0,
            ..Settings::default()
        };
        settings.extruder_count = 2;
        settings.prime_tower_width = 0.0;
        let objects = [cube(20.0)];
        // A 10 mm cube in the middle of the 20 mm cube, from 5 to 15 mm,
        // printed with extruder 2.
        let (lo, hi) = ([25.0, 55.0], [35.0, 65.0]);
        let mut volume = Mesh::cuboid(10.0, 10.0, 10.0);
        volume.translate([25.0, 55.0, 5.0]);
        let mut inside = Modifier::new(volume);
        inside.values.push((MODIFIER_EXTRUDER.into(), "2".into()));
        assert_eq!(inside.extruder(), Some(1));
        let (toolpaths, warnings) = slice_modifiers(
            &objects,
            &[vec![inside.clone()]],
            Placement::AsGiven,
            &settings,
        );
        assert!(warnings.is_empty(), "{:?}", warnings.codes());
        let width = settings.line_width;
        let mut seen = [false; 2];
        for layer in &toolpaths.layers {
            let z = middle(layer);
            for path in &layer.paths {
                if path.extruder == 1 {
                    assert!((5.0..15.0).contains(&z), "{z}");
                    assert!(within(path, lo, hi, width), "{path:?}");
                    seen[1] = true;
                } else {
                    assert_eq!(path.extruder, 0);
                    // Nothing of the first extruder well inside the
                    // modifier.
                    let deep =
                        |p: &[f64; 2]| (0..2).all(|a| p[a] > lo[a] + width && p[a] < hi[a] - width);
                    assert!(!path.points.iter().any(|p| deep(&[p[0], p[1]])), "{z}");
                    seen[0] = true;
                }
            }
        }
        assert_eq!(seen, [true, true]);

        // A missing extruder prints with the first, as objects do.
        let mut far = inside.clone();
        far.values[0].1 = "5".into();
        let (toolpaths, warnings) =
            slice_modifiers(&objects, &[vec![far]], Placement::AsGiven, &settings);
        assert_eq!(warnings.codes(), ["slicing.missing_extruder"]);
        let plain = slice_modifiers(&objects, &[], Placement::AsGiven, &settings).0;
        assert_eq!(toolpaths.layers, plain.layers);

        // With one extruder it prints everything with the lowest one asked
        // for.
        settings.extruder_count = 1;
        let (toolpaths, warnings) =
            slice_modifiers(&objects, &[vec![inside]], Placement::AsGiven, &settings);
        assert_eq!(warnings.codes(), ["slicing.multiple_extruders"]);
        let plain = slice_modifiers(&objects, &[], Placement::AsGiven, &settings).0;
        assert_eq!(toolpaths.layers, plain.layers);
    }

    #[test]
    fn a_sliver_too_small_to_print_changes_no_tool() {
        let settings = Settings {
            extruder_count: 2,
            prime_tower_width: 15.0,
            ..Settings::default()
        };
        let objects = [cube(20.0)];
        let (min, _) = objects[0].bounds().unwrap();
        // The upper half goes to extruder 2, all but a strip of 0.05 mm
        // along one side, which no line of extruder 1 fits into.
        let mut volume = Mesh::cuboid(30.0, 30.0, 15.0);
        volume.translate([min[0] + 0.05, min[1] - 5.0, 10.0]);
        let mut upper = Modifier::new(volume);
        upper.values.push((MODIFIER_EXTRUDER.into(), "2".into()));
        let (toolpaths, _) =
            slice_modifiers(&objects, &[vec![upper]], Placement::AsGiven, &settings);
        let extruders: Vec<u32> = (toolpaths.layers.iter())
            .flat_map(|layer| layer.paths.iter().map(|path| path.extruder))
            .collect();
        let changes = extruders.windows(2).filter(|w| w[0] != w[1]).count();
        assert_eq!(changes, 1);
    }

    #[test]
    fn modifiers_change_the_infill_inside_them_only() {
        let settings = Settings {
            skirt_loops: 0,
            ..Settings::default()
        };
        let objects = [cube(20.0)];
        let (plain, plain_warnings) = slice(&objects, &[], &settings);
        // A 10 mm cube in the middle of the 20 mm cube, from 5 to 15 mm.
        let (lo, hi) = ([25.0, 55.0], [35.0, 65.0]);
        let width = settings.line_width;
        use PathKind::*;
        for text in ["infill_density = 100.0", "infill_pattern = \"gyroid\""] {
            let inside = modifier([25.0, 55.0, 5.0], 10.0, &settings, text);
            let (toolpaths, warnings) =
                slice_modifiers(&objects, &[vec![inside]], Placement::AsGiven, &settings);
            assert_eq!(warnings.codes(), plain_warnings.codes(), "{text}");
            assert_eq!(toolpaths.layers.len(), plain.layers.len());
            for (layer, before) in toolpaths.layers.iter().zip(&plain.layers) {
                let z = middle(layer);
                if !(5.0..15.0).contains(&z) {
                    // Outside the modifier nothing changes: no shells
                    // above or below it.
                    assert_eq!(layer, before, "{text} at {z}");
                    continue;
                }
                // The modifier is not printed: the walls stay those of the
                // cube.
                let walls = |l: &Layer| -> Vec<crate::Path> {
                    l.paths
                        .iter()
                        .filter(|p| matches!(p.kind, OuterWall | InnerWall))
                        .cloned()
                        .collect()
                };
                assert_eq!(walls(layer), walls(before), "{text} at {z}");
                assert_ne!(layer, before, "{text} at {z}");
                // Sparse infill is left outside the modifier; inside it is
                // solid or gyroid.
                let sparse: Vec<&crate::Path> = layer
                    .paths
                    .iter()
                    .filter(|p| p.kind == SparseInfill)
                    .collect();
                assert!(!sparse.is_empty());
                if text.contains("100") {
                    assert!(kinds(before, true).iter().all(|k| *k != SolidInfill));
                    let solid: Vec<_> = layer
                        .paths
                        .iter()
                        .filter(|p| p.kind == SolidInfill)
                        .collect();
                    assert!(!solid.is_empty());
                    assert!(solid.iter().all(|p| within(p, lo, hi, width)));
                    // Rectilinear lines outside keep their places: the
                    // sparse infill of the cube without the modifier's
                    // square.
                    assert!(sparse.iter().all(|p| !within(p, lo, hi, -width)));
                } else {
                    let polylines = sparse.iter().filter(|p| p.points.len() > 2).count();
                    assert!(polylines > 0, "gyroid curves at {z}");
                }
            }
        }
    }

    #[test]
    fn modifiers_with_walls_of_their_own_split_their_object() {
        let settings = Settings {
            skirt_loops: 0,
            ..Settings::default()
        };
        let objects = [cube(20.0)];
        let (plain, _) = slice(&objects, &[], &settings);
        // The right half of the 20 mm cube, from 5 mm up, with four walls.
        let inside = modifier([30.0, 45.0, 5.0], 30.0, &settings, "wall_loops = 4");
        let (toolpaths, warnings) =
            slice_modifiers(&objects, &[vec![inside]], Placement::AsGiven, &settings);
        assert!(warnings.is_empty(), "{:?}", warnings.codes());
        assert_eq!(toolpaths.layers.len(), plain.layers.len());
        let width = settings.line_width;
        for (layer, before) in toolpaths.layers.iter().zip(&plain.layers) {
            let z = middle(layer);
            if z < 5.0 {
                assert_eq!(layer, before, "at {z}");
                continue;
            }
            let loops = |lo: f64, hi: f64| {
                let walls = layer.paths.iter().filter(|p| {
                    matches!(p.kind, PathKind::OuterWall | PathKind::InnerWall) && p.closed
                });
                walls
                    .filter(|p| within(p, [lo, 50.0], [hi, 70.0], width))
                    .count()
            };
            // Each half gets its walls, along the border between them too.
            assert_eq!(loops(30.0, 40.0), 4, "at {z}");
            assert_eq!(loops(20.0, 30.0), settings.wall_loops as usize, "at {z}");
        }
    }

    #[test]
    fn modifier_infill_on_a_wider_first_layer_is_laid_for_its_width() {
        // Without bottom layers the first layer has sparse infill; inside a
        // modifier around the whole cube it has the modifier's density and
        // is laid for the wider line, exactly as if the cube had it.
        let settings = Settings {
            skirt_loops: 0,
            bottom_layers: 0,
            first_layer_line_width: 0.8,
            ..Settings::default()
        };
        let objects = [cube(20.0)];
        let around = modifier([5.0, 35.0, -1.0], 40.0, &settings, "infill_density = 40.0");
        let (toolpaths, _) =
            slice_modifiers(&objects, &[vec![around]], Placement::AsGiven, &settings);
        let dense = Settings {
            infill_density: 40.0,
            ..settings.clone()
        };
        let (plain, _) = slice(&objects, &[], &dense);
        let sparse = |toolpaths: &Toolpaths| -> Vec<crate::Path> {
            toolpaths.layers[0]
                .paths
                .iter()
                .filter(|p| p.kind == PathKind::SparseInfill)
                .cloned()
                .collect()
        };
        assert!(!sparse(&plain).is_empty());
        assert_eq!(sparse(&toolpaths), sparse(&plain));
        assert!(sparse(&toolpaths).iter().all(|p| p.width == Some(0.8)));
    }

    #[test]
    fn modifiers_follow_their_object_when_it_is_centred() {
        let settings = Settings {
            skirt_loops: 0,
            ..Settings::default()
        };
        let objects = [cube(20.0)];
        let inside = modifier([25.0, 55.0, 5.0], 10.0, &settings, "infill_density = 100.0");
        let (toolpaths, _) =
            slice_modifiers(&objects, &[vec![inside]], Placement::Centre, &settings);
        let centre = [settings.bed_size_x / 2.0, settings.bed_size_y / 2.0];
        let lo = [centre[0] - 5.0, centre[1] - 5.0];
        let hi = [centre[0] + 5.0, centre[1] + 5.0];
        let layer = &toolpaths.layers[50];
        let solid: Vec<_> = layer
            .paths
            .iter()
            .filter(|p| p.kind == PathKind::SolidInfill)
            .collect();
        assert!(!solid.is_empty());
        assert!(solid.iter().all(|p| within(p, lo, hi, settings.line_width)));
    }

    #[test]
    fn objects_without_modifiers_print_as_before() {
        let settings = Settings::default();
        let objects = [cube(20.0), tee(140.0)];
        let (plain, warnings) = slice(&objects, &[], &settings);
        // No modifiers, and modifiers that change nothing or lie outside
        // their object, or overlap another object.
        let text = settings.to_toml_keys(&["infill_density", "supports"]);
        let same = modifier([25.0, 55.0, 5.0], 10.0, &settings, &text);
        let outside = modifier([60.0, 55.0, 5.0], 10.0, &settings, "infill_density = 100.0");
        let other = modifier(
            [140.0, 50.0, 0.0],
            30.0,
            &settings,
            "infill_density = 100.0",
        );
        let lists = [
            vec![],
            vec![vec![], vec![]],
            vec![vec![same], vec![]],
            vec![vec![outside, other], vec![]],
        ];
        for modifiers in lists {
            let (own, own_warnings) =
                slice_modifiers(&objects, &modifiers, Placement::AsGiven, &settings);
            assert_eq!(own, plain);
            assert_eq!(own_warnings.codes(), warnings.codes());
        }
    }

    #[test]
    fn supports_and_shells_follow_the_modifiers() {
        let objects = [tee(20.0)];
        let plate = Settings::default();
        let supported = |toolpaths: &Toolpaths| {
            toolpaths
                .layers
                .iter()
                .any(|layer| kinds(layer, true).contains(&PathKind::Support))
        };
        // A modifier around the overhangs at 10 mm brings supports; the
        // object itself has none.
        let around = modifier([15.0, 45.0, 8.0], 40.0, &plate, "supports = true");
        let (toolpaths, warnings) =
            slice_modifiers(&objects, &[vec![around]], Placement::AsGiven, &plate);
        assert!(supported(&toolpaths));
        assert!(warnings.is_empty(), "{:?}", warnings.codes());
        // And the other way round.
        let with = Settings {
            supports: true,
            ..plate.clone()
        };
        let around = modifier([15.0, 45.0, 8.0], 40.0, &with, "supports = false");
        let (toolpaths, _) = slice_modifiers(&objects, &[vec![around]], Placement::AsGiven, &with);
        assert!(!supported(&toolpaths));

        // Thicker top shells inside a modifier around the whole cube.
        let settings = Settings {
            skirt_loops: 0,
            ..Settings::default()
        };
        let cubes = [cube(20.0)];
        let solid_layers = |toolpaths: &Toolpaths| {
            toolpaths
                .layers
                .iter()
                .filter(|layer| kinds(layer, true).contains(&PathKind::SolidInfill))
                .count()
        };
        let (plain, _) = slice(&cubes, &[], &settings);
        let thick = modifier([10.0, 40.0, -1.0], 40.0, &settings, "top_layers = 10");
        let (toolpaths, _) = slice_modifiers(&cubes, &[vec![thick]], Placement::AsGiven, &settings);
        assert_eq!(solid_layers(&toolpaths), solid_layers(&plain) + 5);
    }

    #[test]
    fn modifiers_take_only_their_own_keys() {
        let object = Settings::default();
        let mut inside = Modifier::default();
        apply_modifier_toml(
            &mut inside,
            &object,
            "infill_density = 40.0\nsupports = true",
        )
        .unwrap();
        apply_modifier_toml(&mut inside, &object, "infill_density = 50.0").unwrap();
        assert_eq!(inside.values.len(), 2);
        let settings = modifier_settings(&object, &inside);
        assert_eq!((settings.infill_density, settings.supports), (50.0, true));
        for text in [
            "outer_wall_speed = 40.0",
            "infill_speed = 20.0",
            "infill_pattern = \"lightning\"",
        ] {
            let error = apply_modifier_toml(&mut inside, &object, text).unwrap_err();
            assert_eq!(error.code, "settings.not_per_modifier", "{text}");
        }
        assert!(apply_modifier_toml(&mut inside, &object, "infill_density = -5.0").is_err());
        assert_eq!(inside.values.len(), 2);
        for key in MODIFIER_SETTINGS {
            assert!(RANGE_SETTINGS.contains(key), "{key}");
        }
        // From a project: keys a modifier cannot have are returned.
        let values: Vec<(String, String)> = [
            ("sparse_infill_density", "100%"),
            ("sparse_infill_pattern", "lightning"),
            ("outer_wall_speed", "40"),
            ("top_shell_layers", "6"),
        ]
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
        let mut stored = Modifier::default();
        let skipped = apply_modifier_orca(&mut stored, &object, &values);
        let settings = modifier_settings(&object, &stored);
        assert_eq!((settings.infill_density, settings.top_layers), (100.0, 6));
        assert_eq!(settings.infill_pattern, object.infill_pattern);
        let mut keys: Vec<&str> = skipped.iter().map(|(key, _)| key.as_str()).collect();
        keys.sort_unstable();
        assert_eq!(keys, ["outer_wall_speed", "sparse_infill_pattern"]);
    }

    /// For every layer with sparse infill combined over several layers,
    /// its index and the height of the combination.
    fn combined_heights(toolpaths: &Toolpaths) -> Vec<(usize, f64)> {
        let mut found = Vec::new();
        for (index, layer) in toolpaths.layers.iter().enumerate() {
            let tall = layer
                .paths
                .iter()
                .filter(|p| p.kind == PathKind::SparseInfill)
                .find_map(|p| p.height);
            if let Some(height) = tall {
                found.push((index, height));
            }
        }
        found
    }

    #[test]
    fn combined_infill_stops_where_a_range_changes_the_infill() {
        let settings = Settings {
            skirt_loops: 0,
            infill_combination: true,
            ..Settings::default()
        };
        let objects = [cube(20.0)];
        let (plain, _) = slice(&objects, &[], &settings);
        let layers = |toolpaths: &Toolpaths, (index, height): (usize, f64)| {
            let count = (height / settings.layer_height).round() as usize;
            (index + 1 - count..=index)
                .map(|i| middle(&toolpaths.layers[i]))
                .collect::<Vec<f64>>()
        };
        // Pairs of layers from the second one up: one pair reaches from
        // 9.9 to 10.1 mm.
        let across = |toolpaths: &Toolpaths| {
            combined_heights(toolpaths)
                .into_iter()
                .filter(|&found| {
                    let middles = layers(toolpaths, found);
                    middles.iter().any(|&z| z < 10.0) && middles.iter().any(|&z| z > 10.0)
                })
                .count()
        };
        assert_eq!(across(&plain), 1);
        // A range with infill of its own: no group reaches over its start,
        // and the layers on both sides still combine.
        let dense = range(10.0, 30.0, &settings, "infill_density = 40.0");
        let (toolpaths, _) = slice_ranges(&objects, &[vec![dense]], &settings);
        assert_eq!(across(&toolpaths), 0);
        let combined = combined_heights(&toolpaths);
        assert!(
            combined
                .iter()
                .any(|&(i, _)| middle(&toolpaths.layers[i]) < 10.0)
        );
        assert!(
            combined
                .iter()
                .any(|&(i, _)| middle(&toolpaths.layers[i]) > 10.0)
        );
        // Every layer that combines nothing prints sparse infill of its own.
        let own = |layer: &Layer| {
            layer
                .paths
                .iter()
                .any(|p| p.kind == PathKind::SparseInfill && p.height.is_none())
        };
        let below = (0..toolpaths.layers.len())
            .rev()
            .find(|&i| middle(&toolpaths.layers[i]) < 10.0)
            .unwrap();
        assert!(own(&toolpaths.layers[below]));
        // A range that leaves the sparse infill as it is (more walls) does
        // not stop a group.
        let walls = range(10.0, 30.0, &settings, "wall_loops = 3");
        let (toolpaths, _) = slice_ranges(&objects, &[vec![walls]], &settings);
        assert_eq!(across(&toolpaths), 1);
        assert_eq!(combined_heights(&toolpaths), combined_heights(&plain));
    }

    #[test]
    fn modifiers_combine_infill_with_their_own_settings() {
        let settings = Settings {
            skirt_loops: 0,
            ..Settings::default()
        };
        let combining = Settings {
            infill_combination: true,
            ..settings.clone()
        };
        let objects = [cube(20.0)];
        // A 10 mm cube in the middle of the 20 mm cube, from 5 to 15 mm.
        let (lo, hi) = ([25.0, 55.0], [35.0, 65.0]);
        let width = settings.line_width;
        let inside = |text: &str, settings: &Settings| {
            let modifier = modifier([25.0, 55.0, 5.0], 10.0, settings, text);
            slice_modifiers(&objects, &[vec![modifier]], Placement::AsGiven, settings).0
        };
        // Volume of sparse infill inside and outside the modifier's
        // square, in mmÂ³ over the middle layers, and the layers there
        // that print sparse infill combined inside and outside it.
        let measure = |toolpaths: &Toolpaths| {
            let (mut volume, mut tall) = ([0.0; 2], [0usize; 2]);
            for layer in &toolpaths.layers {
                if !(6.0..14.0).contains(&middle(layer)) {
                    continue;
                }
                let mut seen = [false; 2];
                for p in layer
                    .paths
                    .iter()
                    .filter(|p| p.kind == PathKind::SparseInfill)
                {
                    let side = usize::from(!within(p, lo, hi, width));
                    let height = p.height.unwrap_or(layer.height);
                    volume[side] += p.length() * height * width;
                    seen[side] |= p.height.is_some();
                }
                for side in 0..2 {
                    tall[side] += usize::from(seen[side]);
                }
            }
            (volume, tall)
        };
        // Before, layers with modifiers combined nothing; now about half
        // the middle layers print it combined, inside a modifier that
        // changes the infill with its density, outside with the object's.
        // A modifier that leaves the infill as it is changes nothing.
        for (text, sides) in [("infill_density = 40.0", 0..2), ("top_layers = 6", 1..2)] {
            let (separate, _) = measure(&inside(text, &settings));
            let (volume, tall) = measure(&inside(text, &combining));
            for side in sides {
                assert!(tall[side] >= 15, "{text}: {tall:?}");
                let ratio = volume[side] / separate[side];
                assert!((ratio - 1.0).abs() < 0.15, "{text}: {side} {ratio}");
            }
        }
        // Inside the denser modifier, more of it.
        let (volume, _) = measure(&inside("infill_density = 40.0", &combining));
        let (plain, _) = measure(&slice(&objects, &[], &combining).0);
        assert!(volume[0] > 2.0 * plain[0], "{volume:?} {plain:?}");
    }
}
