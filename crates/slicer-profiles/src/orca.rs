//! Import of profiles exported or saved by Orca Slicer (JSON), and of the
//! settings stored in project files of Orca Slicer and Bambu Studio, which
//! use the same names.
//!
//! The key names and value formats were taken from profiles and project
//! files a user saved, read as data files; no source code or shipped
//! profile of Orca Slicer was used. Only settings with a clear counterpart
//! here are taken, everything else is reported.

use serde_json::{Map, Value};

use crate::{Settings, SettingsError};

/// Orca's patterns of top and bottom surfaces with a counterpart. Our
/// monotonic lines all run the same way one after the other, as Orca's
/// "monotonic line" (Bambu Studio's default for top surfaces) does; Orca's
/// "monotonic" joins them into a zig-zag.
// ponytail: aligned rectilinear surfaces turn like rectilinear ones.
const SURFACE_PATTERNS: &[(&str, &str)] = &[
    ("monotonic", "monotonic"),
    ("monotonicline", "monotonic"),
    ("rectilinear", "rectilinear"),
    ("zig-zag", "rectilinear"),
    ("alignedrectilinear", "rectilinear"),
    ("concentric", "concentric"),
    ("hilbertcurve", "hilbertcurve"),
];

/// How the value of an Orca setting becomes one of ours.
#[derive(Clone, Copy)]
enum Kind {
    /// A plain number; relative values ("50%") have no counterpart.
    Number,
    /// A percentage, written with or without "%".
    Percent,
    /// "0" or "1".
    Flag,
    /// Corners of the bed as "XxY" texts.
    BedArea,
    /// An angle, folded into 0 to 180 degrees.
    Angle,
    /// Text values with a counterpart each; others are not supported.
    Choice(&'static [(&'static str, &'static str)]),
    /// The kind of brim: "no_brim" means a brim width of 0, the kinds that
    /// go around the outside keep the width, the others are not supported.
    BrimType,
    /// A square table as a list of numbers, row by row.
    Table,
    /// One text per filament, joined by commas.
    List,
    /// One colour per filament (`#RRGGBB`, or `#RRGGBBAA` with opacity),
    /// joined by commas.
    Colours,
    /// The highest volumetric speed of every filament: the first one as our
    /// setting (`max_volumetric_speed`), all of them as that setting with
    /// `filament_` before it if there are several.
    Volumetric,
    /// A filament under an old name, where "1" meant no choice: 0 for us.
    OldFilament,
    /// Like [`Kind::OldFilament`], for the outer and the inner walls.
    WallFilament,
    /// Orca's kind of ironing: whether to iron (`ironing`) and which top
    /// surfaces (`ironing_type`). "top" irons every top surface, our `all`;
    /// "topmost" only the highest, our `top`; "solid" has no counterpart.
    Ironing,
}

/// Orca setting, our setting, and how to convert.
const MAPPING: &[(&str, &str, Kind)] = &[
    // Printer
    ("printable_area", "bed_size_x", Kind::BedArea),
    ("printable_height", "max_print_height", Kind::Number),
    ("bed_exclude_area", "bed_exclude_area", Kind::List),
    ("nozzle_diameter", "nozzle_diameter", Kind::Number),
    ("retraction_length", "retraction_length", Kind::Number),
    ("use_firmware_retraction", "firmware_retraction", Kind::Flag),
    (
        "retract_length_toolchange",
        "retraction_length_toolchange",
        Kind::Number,
    ),
    ("retraction_speed", "retraction_speed", Kind::Number),
    ("z_hop", "z_hop", Kind::Number),
    ("retract_lift_above", "z_hop_above", Kind::Number),
    ("retract_lift_below", "z_hop_below", Kind::Number),
    (
        "z_hop_types",
        "z_hop_type",
        // Orca's automatic lift goes up in a spiral over the print.
        Kind::Choice(&[
            ("Auto Lift", "spiral"),
            ("Normal Lift", "normal"),
            ("Slope Lift", "slope"),
            ("Spiral Lift", "spiral"),
        ]),
    ),
    ("travel_slope", "travel_slope", Kind::Number),
    (
        "retract_when_changing_layer",
        "retract_on_layer_change",
        Kind::Flag,
    ),
    // ponytail: Orca's default "80%" of the travel speed has no
    // counterpart and is reported; speeds in mm/s are taken.
    ("wipe_speed", "wipe_speed", Kind::Number),
    ("retract_before_wipe", "retract_before_wipe", Kind::Percent),
    ("wipe_on_loops", "wipe_on_loops", Kind::Flag),
    (
        "wipe_before_external_loop",
        "wipe_before_external_loop",
        Kind::Flag,
    ),
    // Machine limits, by the names in Orca's user documentation (motion
    // ability) and the user's own project files; of the lists for normal
    // and silent mode the first, normal one is taken.
    ("machine_max_speed_x", "max_speed_x", Kind::Number),
    ("machine_max_speed_y", "max_speed_y", Kind::Number),
    ("machine_max_speed_z", "max_speed_z", Kind::Number),
    ("machine_max_speed_e", "max_speed_e", Kind::Number),
    ("machine_max_acceleration_x", "max_accel_x", Kind::Number),
    ("machine_max_acceleration_y", "max_accel_y", Kind::Number),
    ("machine_max_acceleration_z", "max_accel_z", Kind::Number),
    ("machine_max_acceleration_e", "max_accel_e", Kind::Number),
    (
        "machine_max_acceleration_extruding",
        "max_accel_extruding",
        Kind::Number,
    ),
    (
        "machine_max_acceleration_travel",
        "max_accel_travel",
        Kind::Number,
    ),
    (
        "machine_max_acceleration_retracting",
        "max_accel_retracting",
        Kind::Number,
    ),
    ("machine_max_jerk_x", "max_jerk_x", Kind::Number),
    ("machine_max_jerk_y", "max_jerk_y", Kind::Number),
    ("machine_max_jerk_z", "max_jerk_z", Kind::Number),
    ("machine_max_jerk_e", "max_jerk_e", Kind::Number),
    (
        "machine_max_junction_deviation",
        "junction_deviation",
        Kind::Number,
    ),
    // Material
    ("filament_diameter", "filament_diameter", Kind::Number),
    ("filament_density", "filament_density", Kind::Number),
    ("filament_flow_ratio", "flow_ratio", Kind::Number),
    (
        "filament_max_volumetric_speed",
        "max_volumetric_speed",
        Kind::Volumetric,
    ),
    // From Orca's user documentation (material volumetric speed
    // limitation).
    (
        "filament_max_external_volumetric_speed",
        "max_external_volumetric_speed",
        Kind::Volumetric,
    ),
    ("nozzle_temperature", "nozzle_temp", Kind::Number),
    (
        "nozzle_temperature_initial_layer",
        "nozzle_temp_first_layer",
        Kind::Number,
    ),
    // The bed temperatures of the plate in use; see `PLATES`.
    (
        "curr_bed_type",
        "bed_type",
        Kind::Choice(&[
            ("Cool Plate", "cool_plate"),
            ("Engineering Plate", "eng_plate"),
            ("High Temp Plate", "hot_plate"),
            ("Textured PEI Plate", "textured_plate"),
        ]),
    ),
    ("fan_max_speed", "fan_speed", Kind::Number),
    (
        "support_material_interface_fan_speed",
        "support_interface_fan_speed",
        Kind::Number,
    ),
    (
        "close_fan_the_first_x_layers",
        "fan_off_layers",
        Kind::Number,
    ),
    ("full_fan_speed_layer", "full_fan_speed_layer", Kind::Number),
    (
        "filament_retraction_length",
        "retraction_length",
        Kind::Number,
    ),
    (
        "filament_retraction_speed",
        "retraction_speed",
        Kind::Number,
    ),
    ("deretraction_speed", "deretraction_speed", Kind::Number),
    (
        "filament_deretraction_speed",
        "deretraction_speed",
        Kind::Number,
    ),
    (
        "retract_restart_extra",
        "retract_restart_extra",
        Kind::Number,
    ),
    (
        "filament_retract_restart_extra",
        "retract_restart_extra",
        Kind::Number,
    ),
    ("filament_z_hop", "z_hop", Kind::Number),
    // Process
    ("layer_height", "layer_height", Kind::Number),
    (
        "initial_layer_print_height",
        "first_layer_height",
        Kind::Number,
    ),
    ("line_width", "line_width", Kind::Number),
    (
        "initial_layer_line_width",
        "first_layer_line_width",
        Kind::Number,
    ),
    (
        "outer_wall_line_width",
        "outer_wall_line_width",
        Kind::Number,
    ),
    (
        "inner_wall_line_width",
        "inner_wall_line_width",
        Kind::Number,
    ),
    (
        "sparse_infill_line_width",
        "sparse_infill_line_width",
        Kind::Number,
    ),
    (
        "internal_solid_infill_line_width",
        "solid_infill_line_width",
        Kind::Number,
    ),
    (
        "top_surface_line_width",
        "top_surface_line_width",
        Kind::Number,
    ),
    ("support_line_width", "support_line_width", Kind::Number),
    ("wall_loops", "wall_loops", Kind::Number),
    ("only_one_wall_top", "only_one_wall_top", Kind::Flag),
    ("alternate_extra_wall", "alternate_extra_wall", Kind::Flag),
    (
        "extra_perimeters_on_overhangs",
        "extra_perimeters_on_overhangs",
        Kind::Flag,
    ),
    (
        "ensure_vertical_shell_thickness",
        "ensure_vertical_shell_thickness",
        // Bambu Studio's flag, and Orca's choices: moderate and all add
        // solid infill at slopes.
        Kind::Choice(&[
            ("1", "true"),
            ("0", "false"),
            // Bambu Studio 2 writes words.
            ("enabled", "true"),
            ("disabled", "false"),
            ("none", "false"),
            ("ensure_critical_only", "false"),
            ("ensure_moderate", "true"),
            ("ensure_all", "true"),
        ]),
    ),
    (
        "min_width_top_surface",
        "min_width_top_surface",
        Kind::Number,
    ),
    ("top_shell_layers", "top_layers", Kind::Number),
    ("bottom_shell_layers", "bottom_layers", Kind::Number),
    ("top_shell_thickness", "top_shell_thickness", Kind::Number),
    (
        "bottom_shell_thickness",
        "bottom_shell_thickness",
        Kind::Number,
    ),
    ("sparse_infill_density", "infill_density", Kind::Percent),
    (
        "sparse_infill_pattern",
        "infill_pattern",
        Kind::Choice(&[
            // Bambu Studio writes "zig-zag" for its rectilinear pattern.
            // ponytail: Orca's unconnected "line" and its adaptive cubic
            // (denser near the walls) are taken as their plain kinds.
            ("zig-zag", "rectilinear"),
            ("rectilinear", "rectilinear"),
            ("line", "rectilinear"),
            ("alignedrectilinear", "alignedrectilinear"),
            ("crosshatch", "crosshatch"),
            ("grid", "grid"),
            ("triangles", "triangles"),
            ("tri-hexagon", "trihexagon"),
            ("hilbertcurve", "hilbertcurve"),
            ("3dhoneycomb", "3dhoneycomb"),
            ("gyroid", "gyroid"),
            ("honeycomb", "honeycomb"),
            ("cubic", "cubic"),
            ("adaptivecubic", "cubic"),
            ("concentric", "concentric"),
            ("lightning", "lightning"),
        ]),
    ),
    (
        "top_surface_pattern",
        "top_surface_pattern",
        Kind::Choice(SURFACE_PATTERNS),
    ),
    (
        "bottom_surface_pattern",
        "bottom_surface_pattern",
        Kind::Choice(SURFACE_PATTERNS),
    ),
    (
        "internal_solid_infill_pattern",
        "internal_solid_pattern",
        Kind::Choice(SURFACE_PATTERNS),
    ),
    ("infill_direction", "infill_angle", Kind::Angle),
    ("infill_wall_overlap", "infill_overlap", Kind::Percent),
    ("infill_combination", "infill_combination", Kind::Flag),
    (
        "infill_combination_max_layer_height",
        "infill_combination_max_layer_height",
        Kind::Number,
    ),
    (
        "minimum_sparse_infill_area",
        "min_sparse_infill_area",
        Kind::Number,
    ),
    ("seam_gap", "seam_gap", Kind::Number),
    ("staggered_inner_seams", "staggered_inner_seams", Kind::Flag),
    (
        "seam_position",
        "seam_position",
        Kind::Choice(&[
            ("back", "rear"),
            ("nearest", "nearest"),
            ("random", "random"),
            ("aligned", "aligned"),
        ]),
    ),
    (
        "seam_slope_type",
        "seam_slope_type",
        Kind::Choice(&[("none", "none"), ("external", "external"), ("all", "all")]),
    ),
    (
        "seam_slope_start_height",
        "seam_slope_start_height",
        Kind::Number,
    ),
    (
        "seam_slope_min_length",
        "seam_slope_min_length",
        Kind::Number,
    ),
    ("seam_slope_steps", "seam_slope_steps", Kind::Number),
    (
        "seam_slope_inner_walls",
        "seam_slope_inner_walls",
        Kind::Flag,
    ),
    ("scarf_joint_speed", "scarf_joint_speed", Kind::Number),
    (
        "scarf_joint_flow_ratio",
        "scarf_joint_flow_ratio",
        Kind::Number,
    ),
    (
        "seam_slope_entire_loop",
        "seam_slope_entire_loop",
        Kind::Flag,
    ),
    (
        "seam_slope_conditional",
        "seam_slope_conditional",
        Kind::Flag,
    ),
    (
        "scarf_angle_threshold",
        "scarf_angle_threshold",
        Kind::Number,
    ),
    (
        "scarf_overhang_threshold",
        "scarf_overhang_threshold",
        Kind::Percent,
    ),
    ("skirt_loops", "skirt_loops", Kind::Number),
    ("skirt_distance", "skirt_distance", Kind::Number),
    ("skirt_height", "skirt_height", Kind::Number),
    (
        "draft_shield",
        "draft_shield",
        Kind::Choice(&[("disabled", "false"), ("enabled", "true")]),
    ),
    ("brim_width", "brim_width", Kind::Number),
    ("brim_type", "brim_type", Kind::BrimType),
    // Features the engine has under the same meaning; Bambu Studio writes
    // them into every project.
    ("bridge_flow", "bridge_flow", Kind::Number),
    (
        "elefant_foot_compensation",
        "elephant_foot_compensation",
        Kind::Number,
    ),
    ("enable_arc_fitting", "arc_fitting", Kind::Flag),
    (
        "wall_sequence",
        "wall_order",
        // "inner-outer-inner wall" has no counterpart.
        Kind::Choice(&[
            ("inner wall/outer wall", "inner_outer"),
            ("outer wall/inner wall", "outer_inner"),
        ]),
    ),
    ("spiral_mode", "spiral_vase", Kind::Flag),
    (
        "fuzzy_skin",
        "fuzzy_skin",
        // Ours roughens the outer wall only, Orca's "all" and "allwalls"
        // the inner walls too.
        Kind::Choice(&[("none", "false"), ("external", "true")]),
    ),
    ("fuzzy_skin_thickness", "fuzzy_skin_thickness", Kind::Number),
    (
        "fuzzy_skin_point_distance",
        "fuzzy_skin_point_distance",
        Kind::Number,
    ),
    ("ironing_type", "ironing", Kind::Ironing),
    ("ironing_flow", "ironing_flow", Kind::Percent),
    ("ironing_spacing", "ironing_spacing", Kind::Number),
    ("ironing_speed", "ironing_speed", Kind::Number),
    (
        "small_perimeter_threshold",
        "small_perimeter_threshold",
        Kind::Number,
    ),
    ("overhang_fan_speed", "overhang_fan_speed", Kind::Number),
    ("brim_ears_max_angle", "brim_ears_max_angle", Kind::Number),
    (
        "brim_ears_detection_length",
        "brim_ears_detection_length",
        Kind::Number,
    ),
    ("brim_object_gap", "brim_object_gap", Kind::Number),
    (
        "xy_contour_compensation",
        "xy_contour_compensation",
        Kind::Number,
    ),
    ("xy_hole_compensation", "xy_hole_compensation", Kind::Number),
    ("raft_layers", "raft_layers", Kind::Number),
    ("raft_expansion", "raft_expansion", Kind::Number),
    (
        "raft_contact_distance",
        "raft_contact_distance",
        Kind::Number,
    ),
    // ponytail: Arachne's wall_transition_filter_deviation is not taken.
    (
        "wall_transition_angle",
        "wall_transition_angle",
        Kind::Number,
    ),
    (
        "wall_distribution_count",
        "wall_distribution_count",
        Kind::Number,
    ),
    ("min_feature_size", "min_feature_size", Kind::Percent),
    ("min_bead_width", "min_bead_width", Kind::Percent),
    (
        "wall_transition_length",
        "wall_transition_length",
        Kind::Percent,
    ),
    (
        "wall_generator",
        "wall_generator",
        Kind::Choice(&[("classic", "classic"), ("arachne", "arachne")]),
    ),
    ("enable_support", "supports", Kind::Flag),
    // Manual supports stand only on what is painted (see below).
    (
        "support_type",
        "support_style",
        Kind::Choice(&[
            ("normal(auto)", "normal"),
            ("tree(auto)", "tree"),
            ("normal(manual)", "normal"),
            ("tree(manual)", "tree"),
        ]),
    ),
    (
        "support_base_pattern_spacing",
        "support_spacing",
        Kind::Number,
    ),
    ("support_angle", "support_angle", Kind::Number),
    // ponytail: support_ironing_flow and _spacing are not taken; the
    // interface is ironed with the flow and spacing of the top surfaces.
    ("support_ironing", "support_ironing", Kind::Flag),
    (
        "independent_support_layer_height",
        "independent_support_layer_height",
        Kind::Flag,
    ),
    (
        "support_remove_small_overhang",
        "support_remove_small_overhangs",
        Kind::Flag,
    ),
    // ponytail: Orca's honeycomb and lightning bodies have no counterpart;
    // its "default" is taken as lines.
    (
        "support_base_pattern",
        "support_pattern",
        Kind::Choice(&[
            ("default", "lines"),
            ("rectilinear", "lines"),
            ("rectilinear-grid", "grid"),
            ("hollow", "hollow"),
        ]),
    ),
    ("support_expansion", "support_expansion", Kind::Number),
    (
        "support_threshold_angle",
        "support_threshold_angle",
        Kind::Number,
    ),
    (
        "support_on_build_plate_only",
        "support_on_build_plate_only",
        Kind::Flag,
    ),
    // ponytail: Orca's 0 (no gap, for soluble supports) becomes one layer
    // here unless `support_soluble` is set, which has no Orca key of its
    // own (Orca marks the filament as soluble instead).
    (
        "support_top_z_distance",
        "support_top_z_distance",
        Kind::Number,
    ),
    (
        "support_bottom_z_distance",
        "support_bottom_z_distance",
        Kind::Number,
    ),
    (
        "support_object_xy_distance",
        "support_xy_distance",
        Kind::Number,
    ),
    // Tree supports, by the names in Orca's user documentation. Orca's
    // branch distance is the distance between neighbouring branches where
    // they start.
    // The organic style has keys of its own for branch distance, diameter
    // and angle (`..._organic`), taken instead with that style (see below).
    (
        "tree_support_branch_angle",
        "tree_branch_angle",
        Kind::Number,
    ),
    (
        "tree_support_branch_diameter",
        "tree_branch_diameter",
        Kind::Number,
    ),
    (
        "tree_support_tip_diameter",
        "tree_tip_diameter",
        Kind::Number,
    ),
    (
        "tree_support_branch_distance",
        "tree_contact_spacing",
        Kind::Number,
    ),
    // Filaments counted from 1, 0 for the default, as our extruders.
    ("support_filament", "support_extruder", Kind::Number),
    (
        "support_interface_filament",
        "support_interface_extruder",
        Kind::Number,
    ),
    (
        "outer_wall_filament_id",
        "outer_wall_extruder",
        Kind::Number,
    ),
    (
        "inner_wall_filament_id",
        "inner_wall_extruder",
        Kind::Number,
    ),
    (
        "sparse_infill_filament_id",
        "sparse_infill_extruder",
        Kind::Number,
    ),
    (
        "internal_solid_filament_id",
        "solid_infill_extruder",
        Kind::Number,
    ),
    (
        "top_surface_filament_id",
        "top_surface_extruder",
        Kind::Number,
    ),
    (
        "bottom_surface_filament_id",
        "bottom_surface_extruder",
        Kind::Number,
    ),
    ("brim_filament_id", "brim_extruder", Kind::Number),
    // The names before those: there "1" was the value that meant no choice
    // of its own.
    ("wall_filament", "outer_wall_extruder", Kind::WallFilament),
    (
        "sparse_infill_filament",
        "sparse_infill_extruder",
        Kind::OldFilament,
    ),
    (
        "solid_infill_filament",
        "solid_infill_extruder",
        Kind::OldFilament,
    ),
    ("outer_wall_speed", "outer_wall_speed", Kind::Number),
    ("inner_wall_speed", "inner_wall_speed", Kind::Number),
    ("sparse_infill_speed", "infill_speed", Kind::Number),
    ("bridge_speed", "bridge_speed", Kind::Number),
    ("overhang_1_4_speed", "overhang_1_4_speed", Kind::Number),
    ("overhang_2_4_speed", "overhang_2_4_speed", Kind::Number),
    ("overhang_3_4_speed", "overhang_3_4_speed", Kind::Number),
    ("overhang_4_4_speed", "overhang_4_4_speed", Kind::Number),
    ("thick_bridges", "thick_bridges", Kind::Flag),
    (
        "emit_machine_limits_to_gcode",
        "emit_machine_limits",
        Kind::Flag,
    ),
    (
        "max_volumetric_extrusion_rate_slope",
        "max_volumetric_extrusion_rate_slope",
        Kind::Number,
    ),
    (
        "max_volumetric_extrusion_rate_slope_segment_length",
        "max_volumetric_extrusion_rate_slope_segment_length",
        Kind::Number,
    ),
    (
        "extrusion_rate_smoothing_external_perimeter_only",
        "extrusion_rate_smoothing_external_perimeter_only",
        Kind::Flag,
    ),
    ("top_surface_speed", "top_surface_speed", Kind::Number),
    ("gap_infill_speed", "gap_infill_speed", Kind::Number),
    ("support_speed", "support_speed", Kind::Number),
    (
        "support_interface_speed",
        "support_interface_speed",
        Kind::Number,
    ),
    ("initial_layer_speed", "first_layer_speed", Kind::Number),
    ("travel_speed", "travel_speed", Kind::Number),
    ("default_acceleration", "acceleration", Kind::Number),
    (
        "outer_wall_acceleration",
        "outer_wall_acceleration",
        Kind::Number,
    ),
    (
        "inner_wall_acceleration",
        "inner_wall_acceleration",
        Kind::Number,
    ),
    (
        "top_surface_acceleration",
        "top_surface_acceleration",
        Kind::Number,
    ),
    (
        "sparse_infill_acceleration",
        "infill_acceleration",
        Kind::Number,
    ),
    ("bridge_acceleration", "bridge_acceleration", Kind::Number),
    ("travel_acceleration", "travel_acceleration", Kind::Number),
    (
        "initial_layer_acceleration",
        "first_layer_acceleration",
        Kind::Number,
    ),
    ("default_jerk", "jerk", Kind::Number),
    // Multiple filaments
    ("flush_volumes_matrix", "flush_volumes", Kind::Table),
    ("flush_multiplier", "flush_multiplier", Kind::Number),
    ("filament_colour", "filament_colours", Kind::Colours),
    ("filament_type", "filament_type", Kind::List),
    (
        "single_extruder_multi_material",
        "single_extruder_multi_material",
        Kind::Flag,
    ),
    ("ooze_prevention", "ooze_prevention", Kind::Flag),
    ("flush_into_infill", "flush_into_infill", Kind::Flag),
    ("flush_into_objects", "flush_into_objects", Kind::Flag),
    (
        "standby_temperature_delta",
        "standby_temperature_delta",
        Kind::Number,
    ),
    (
        "mmu_segmented_region_max_width",
        "mmu_segmented_region_max_width",
        Kind::Number,
    ),
    (
        "mmu_segmented_region_interlocking_depth",
        "mmu_segmented_region_interlocking_depth",
        Kind::Number,
    ),
    ("interlocking_beam", "interlocking_beam", Kind::Flag),
    (
        "interlocking_beam_width",
        "interlocking_beam_width",
        Kind::Number,
    ),
    (
        "interlocking_orientation",
        "interlocking_orientation",
        Kind::Number,
    ),
    (
        "interlocking_beam_layer_count",
        "interlocking_beam_layer_count",
        Kind::Number,
    ),
    ("interlocking_depth", "interlocking_depth", Kind::Number),
    (
        "interlocking_boundary_avoidance",
        "interlocking_boundary_avoidance",
        Kind::Number,
    ),
];

/// The speeds of the overhang bands, which apply only with Orca's
/// `enable_overhang_speed`.
const OVERHANG_BANDS: &[&str] = &[
    "overhang_1_4_speed",
    "overhang_2_4_speed",
    "overhang_3_4_speed",
    "overhang_4_4_speed",
];

/// The plates of Orca and Bambu Studio (`curr_bed_type`) and the settings
/// that hold the bed temperature for each, after the first layer; with
/// `_initial_layer` after it, on the first layer. Only those of the plate
/// in use become `bed_temp` and `bed_temp_first_layer`; without a plate
/// (a filament profile on its own) those of the High Temp Plate, the
/// plate Bambu Lab printers come with.
const PLATES: &[(&str, &str)] = &[
    ("Cool Plate", "cool_plate_temp"),
    ("Engineering Plate", "eng_plate_temp"),
    ("High Temp Plate", "hot_plate_temp"),
    ("Textured PEI Plate", "textured_plate_temp"),
    ("Textured Cool Plate", "textured_cool_plate_temp"),
    ("Supertack Plate", "supertack_plate_temp"),
];

/// Keys that describe the profile itself, not the print.
const METADATA: &[&str] = &[
    "name",
    "from",
    "inherits",
    "version",
    "setting_id",
    "instantiation",
    "print_settings_id",
    "printer_settings_id",
    "filament_settings_id",
    "compatible_printers",
    "compatible_printers_condition",
    "compatible_prints",
    "compatible_prints_condition",
    "filament_vendor",
    "filament_cost",
    "default_filament_colour",
    // Project files
    "different_settings_to_system",
    "inherits_group",
    "printer_model",
    "printer_variant",
    "print_compatible_printers",
    "upward_compatible_machine",
];

/// What was found in one Orca profile.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct OrcaImport {
    /// Name of the profile.
    pub name: Option<String>,
    /// The Orca preset this profile builds on. Its values are not part of
    /// the file and therefore not imported.
    pub inherits: Option<String>,
    /// Our setting, its value as text, and the Orca setting it came from.
    pub taken: Vec<(String, String, String)>,
    /// Orca settings that were not taken, with the reason.
    pub skipped: Vec<(String, String)>,
}

/// The first entry of a per-extruder list, or the value itself. `None` for
/// values Orca uses for "not set".
fn text(value: &Value) -> Option<String> {
    let value = match value {
        Value::Array(items) => items.first()?,
        other => other,
    };
    let text = match value {
        Value::String(text) => text.trim().to_string(),
        Value::Number(number) => number.to_string(),
        Value::Bool(flag) => flag.to_string(),
        _ => return None,
    };
    (!text.is_empty() && text != "nil").then_some(text)
}

/// Converts one value; `Err` says why it has no counterpart.
fn convert(kind: Kind, value: &str) -> Result<String, String> {
    let number = |text: &str| {
        text.parse::<f64>()
            .map_err(|_| format!("'{value}' is not a number"))
    };
    match kind {
        Kind::Number if value.ends_with('%') => {
            Err(format!("relative value '{value}' has no counterpart"))
        }
        Kind::Number => Ok(value.to_string()),
        // Gives two settings; see `import_entries`.
        Kind::Ironing => Err(format!("'{value}' is not a kind of ironing")),
        Kind::OldFilament | Kind::WallFilament => {
            Ok(if value == "1" { "0" } else { value }.to_string())
        }
        Kind::Percent => Ok(number(value.trim_end_matches('%'))?.to_string()),
        Kind::Flag => match value {
            "1" | "true" => Ok("true".into()),
            "0" | "false" => Ok("false".into()),
            _ => Err(format!("'{value}' is not 0 or 1")),
        },
        Kind::Angle => Ok(number(value)?.rem_euclid(180.0).to_string()),
        Kind::Choice(choices) => choices
            .iter()
            .find(|(orca, _)| *orca == value)
            .map(|(_, ours)| (*ours).to_string())
            .ok_or_else(|| format!("'{value}' is not available")),
        // Needs the whole list; see `bed_size`.
        Kind::BedArea => Err(format!("'{value}' is not a list of corners")),
        // Need the whole list; see `table` and `list`.
        Kind::Table => Err(format!("'{value}' is not a list of numbers")),
        Kind::List | Kind::Colours | Kind::Volumetric => Err(format!("'{value}' is not a list")),
        Kind::BrimType => match value {
            "outer_only" | "auto_brim" => Ok("outer".into()),
            "inner_only" => Ok("inner".into()),
            "outer_and_inner" => Ok("outer_and_inner".into()),
            "brim_ears" => Ok("ears".into()),
            _ => Err(format!("'{value}' is not available")),
        },
    }
}

/// Width and depth of the bed from its corners ("0x0", "256x0", ...).
fn bed_size(value: &Value) -> Option<(f64, f64)> {
    let corners: Vec<(f64, f64)> = value
        .as_array()?
        .iter()
        .map(|corner| {
            let (x, y) = corner.as_str()?.split_once('x')?;
            Some((x.trim().parse().ok()?, y.trim().parse().ok()?))
        })
        .collect::<Option<_>>()?;
    let span = |pick: fn(&(f64, f64)) -> f64| {
        let values = corners.iter().map(pick);
        values.clone().fold(f64::MIN, f64::max) - values.fold(f64::MAX, f64::min)
    };
    (corners.len() >= 3).then(|| (span(|c| c.0), span(|c| c.1)))
}

/// A list of n × n numbers (as texts or numbers) as rows separated by `;`,
/// such as `0,280;230,0`.
fn table(value: &Value) -> Option<String> {
    let numbers: Vec<String> = value
        .as_array()?
        .iter()
        .map(|item| match item {
            Value::String(text) => text.trim().parse::<f64>().ok(),
            Value::Number(number) => number.as_f64(),
            _ => None,
        })
        .map(|number| number.map(|n| n.to_string()))
        .collect::<Option<_>>()?;
    let side = (1..=numbers.len()).find(|n| n * n >= numbers.len())?;
    (side * side == numbers.len()).then(|| {
        let rows: Vec<String> = numbers.chunks(side).map(|row| row.join(",")).collect();
        rows.join(";")
    })
}

/// The texts of a list with one per filament (or a single text) joined by
/// commas; `None` if an entry is not a text. Colours lose their opacity.
fn list(value: &Value, colours: bool) -> Option<String> {
    let items = match value {
        Value::Array(items) => items.as_slice(),
        single => std::slice::from_ref(single),
    };
    let entries: Vec<&str> = items
        .iter()
        .map(|item| {
            let text = item.as_str()?.trim();
            // ponytail: the opacity of `#RRGGBBAA` is dropped; filaments
            // are opaque here.
            Some(match text.get(..7) {
                Some(rgb) if colours && text.len() == 9 && text.starts_with('#') => rgb,
                _ => text,
            })
        })
        .collect::<Option<_>>()?;
    Some(entries.join(","))
}

/// The settings for the highest volumetric speeds of the filaments in
/// `text`, joined by commas: the first as `ours` (such as
/// `max_volumetric_speed`), all of them as `filament_` and `ours` if there
/// are several.
fn volumetric(ours: &str, text: &str) -> Result<Vec<(String, String)>, String> {
    let speeds = text
        .split(',')
        .map(|entry| convert(Kind::Number, entry))
        .collect::<Result<Vec<_>, _>>()?;
    let mut out = vec![(ours.to_string(), speeds[0].clone())];
    if speeds.len() > 1 {
        out.push((format!("filament_{ours}"), speeds.join(",")));
    }
    Ok(out)
}

/// The settings of Orca and Bambu Studio that have one of ours as their
/// counterpart, as pairs of their name and ours.
pub fn orca_names() -> impl Iterator<Item = (&'static str, &'static str)> {
    (MAPPING.iter())
        .filter(|(.., kind)| {
            !matches!(
                kind,
                Kind::BedArea | Kind::Table | Kind::Choice(_) | Kind::BrimType | Kind::Ironing
            )
        })
        .map(|&(orca, ours, _)| (orca, ours))
}

/// Reads one Orca profile (printer, material or process) and checks every
/// taken value against `settings`, which receives them. Values that our
/// settings reject are reported as skipped. The settings of a project file
/// (`Metadata/project_settings.config`) are read the same way; of lists
/// with one value per filament or extruder the first is taken.
pub fn import_orca(json: &str, settings: &mut Settings) -> Result<OrcaImport, SettingsError> {
    let profile: Value =
        serde_json::from_str(json).map_err(|e| SettingsError::Parse(e.to_string()))?;
    let Some(entries) = profile.as_object() else {
        return Err(SettingsError::Parse(
            "an Orca profile is a JSON object".into(),
        ));
    };
    Ok(import_entries(entries, settings))
}

/// Like [`import_orca`], for settings given as pairs of Orca name and
/// value text, as a project file stores those of a single object.
pub fn import_orca_values<'a>(
    values: impl IntoIterator<Item = (&'a str, &'a str)>,
    settings: &mut Settings,
) -> OrcaImport {
    let entries: Map<String, Value> = values
        .into_iter()
        .map(|(key, value)| (key.to_string(), Value::String(value.to_string())))
        .collect();
    import_entries(&entries, settings)
}

/// The settings of an Orca or Bambu Studio project for its plate with
/// index `plate` (from 0): the width of the prime tower and where it stands.
/// Only projects give them; the towers of printer profiles are left out, as
/// ours is square and purges everything, unlike theirs. Orca stores the lower
/// left corner of the tower, we its centre, half a width further. `settings`
/// are those of the project as imported.
pub fn orca_plate_values(
    json: &str,
    plate: usize,
    settings: &Settings,
) -> Vec<(&'static str, String)> {
    let Ok(Value::Object(entries)) = serde_json::from_str(json) else {
        return Vec::new();
    };
    // The entry of the plate; a plate the list does not reach takes the
    // first one.
    let number = |key: &str| -> Option<f64> {
        let value = match entries.get(key)? {
            Value::Array(list) => list.get(plate).or_else(|| list.first())?,
            single => single,
        };
        text(value)?.trim().parse().ok()
    };
    let mut own = Vec::new();
    let off = entries.get("enable_prime_tower").and_then(text).as_deref() == Some("0");
    let width = if off {
        Some(0.0)
    } else {
        number("prime_tower_width")
    };
    let mut checked = settings.clone();
    if let Some(width) = width
        && checked.set("prime_tower_width", &width.to_string()).is_ok()
    {
        own.push(("prime_tower_width", width.to_string()));
    }
    if let Some(volume) = number("prime_volume")
        && checked.set("prime_volume", &volume.to_string()).is_ok()
    {
        own.push(("prime_volume", volume.to_string()));
    }
    // A negative width stands for one the slicer chooses, which we do not.
    if let Some(brim) = number("prime_tower_brim_width")
        && checked
            .set("prime_tower_brim_width", &brim.to_string())
            .is_ok()
    {
        own.push(("prime_tower_brim_width", brim.to_string()));
    }
    // Bambu Studio names the keys of the wall `prime_tower_…`, Orca Slicer
    // `wipe_tower_…`.
    let word = |keys: [&str; 2]| keys.iter().find_map(|&key| entries.get(key).and_then(text));
    let wall = match word(["prime_tower_rib_wall"; 2]).as_deref() {
        Some("1") => Some("rib".to_owned()),
        Some("0") => Some("rectangle".to_owned()),
        _ => word(["wipe_tower_wall_type"; 2]),
    };
    let flag = |value: String| match value.as_str() {
        "1" => "true".to_owned(),
        "0" => "false".to_owned(),
        _ => value,
    };
    for (ours, value) in [
        ("prime_tower_wall", wall),
        (
            "prime_tower_rib_width",
            word(["prime_tower_rib_width", "wipe_tower_rib_width"]),
        ),
        (
            "prime_tower_extra_rib_length",
            word([
                "prime_tower_extra_rib_length",
                "wipe_tower_extra_rib_length",
            ]),
        ),
        (
            "prime_tower_fillet_wall",
            word(["prime_tower_fillet_wall", "wipe_tower_fillet_wall"]).map(flag),
        ),
        ("prime_tower_cone_angle", word(["wipe_tower_cone_angle"; 2])),
        (
            "prime_tower_rotation_angle",
            word(["wipe_tower_rotation_angle"; 2]),
        ),
    ] {
        if let Some(value) = value
            && checked.set(ours, &value).is_ok()
        {
            own.push((ours, value));
        }
    }
    // The order of the tool changes. A list of numbers is a single 0 where
    // none is set.
    let sequence = |key: &str| {
        let numbers: Vec<String> = match entries.get(key)? {
            Value::Array(list) => list.iter().filter_map(text).collect(),
            single => text(single)?.split(',').map(str::to_owned).collect(),
        };
        let numbers: Vec<String> = (numbers.iter())
            .map(|n| n.trim().to_owned())
            .filter(|n| !n.is_empty() && n != "0")
            .collect();
        (!numbers.is_empty()).then(|| numbers.join(","))
    };
    for (ours, value) in [
        (
            "prime_tower_extruder",
            word(["wipe_tower_filament"; 2]).filter(|v| v != "0"),
        ),
        ("toolchange_ordering", word(["toolchange_ordering"; 2])),
        (
            "toolchange_cyclic_order",
            sequence("toolchange_cyclic_order"),
        ),
        (
            "toolchange_cyclic_first_layer",
            word(["toolchange_cyclic_first_layer"; 2]).map(flag),
        ),
        (
            "first_layer_print_sequence",
            sequence("first_layer_print_sequence"),
        ),
    ] {
        if let Some(value) = value
            && checked.set(ours, &value).is_ok()
        {
            own.push((ours, value));
        }
    }
    // Theirs is the front left corner, about which the tower is turned.
    let half = checked.prime_tower_width / 2.0;
    let (sin, cos) = checked.prime_tower_rotation_angle.to_radians().sin_cos();
    for (theirs, ours, out) in [
        ("wipe_tower_x", "prime_tower_x", (cos - sin) * half),
        ("wipe_tower_y", "prime_tower_y", (sin + cos) * half),
    ] {
        if let Some(corner) = number(theirs) {
            let centre = ((corner + out) * 1000.0).round() / 1000.0;
            own.push((ours, centre.to_string()));
        }
    }
    own
}

/// The printer preset an Orca or Bambu Studio project was saved for, as
/// its `printer_settings_id` names it.
pub fn orca_printer_name(json: &str) -> Option<String> {
    let entries: Value = serde_json::from_str(json).ok()?;
    text(entries.get("printer_settings_id")?).filter(|name| !name.is_empty())
}

/// Whether a plate of an Orca or Bambu Studio project prints object by
/// object, as our settings; `plate` is the plate's own `print_sequence`,
/// which goes before the project's. The clearances of the print head come
/// with it. Empty if neither says anything, and `None` where the plate
/// prints by object but the project does not say how much room the head
/// needs: then it stays layer by layer, as ours could be too small.
pub fn orca_sequence_values(
    json: &str,
    plate: Option<&str>,
) -> Option<Vec<(&'static str, String)>> {
    let entries = match serde_json::from_str(json) {
        Ok(Value::Object(entries)) => entries,
        _ => Map::new(),
    };
    let project = entries.get("print_sequence").and_then(text);
    let by_object = match plate.or(project.as_deref()) {
        Some("by object") => true,
        _ if plate.is_some() && project.as_deref() == Some("by object") => false,
        _ => return Some(Vec::new()),
    };
    if !by_object {
        return Some(vec![("sequential_print", "false".to_string())]);
    }
    let number = |key: &str| convert(Kind::Number, &text(entries.get(key)?)?).ok();
    // Bambu Studio gives the widest radius of its head by a name of its own.
    let radius =
        number("extruder_clearance_max_radius").or_else(|| number("extruder_clearance_radius"))?;
    let gantry = number("extruder_clearance_height_to_rod")?;
    let mut values = vec![
        ("sequential_print", "true".to_string()),
        ("extruder_clearance_radius", radius),
        ("gantry_height", gantry),
    ];
    // The height of the lid is not needed: without it only the rod counts.
    if let Some(lid) = number("extruder_clearance_height_to_lid") {
        values.push(("lid_height", lid));
    }
    Some(values)
}

/// The temperatures and flow ratios of the filaments of an Orca or Bambu
/// Studio project, as our lists `filament_…`, in the order of the slots.
/// Only those in which the filaments differ: the others have their single
/// value from [`import_orca`], which takes that of the first filament.
pub fn orca_filament_values(json: &str) -> Vec<(&'static str, String)> {
    let Ok(Value::Object(entries)) = serde_json::from_str(json) else {
        return Vec::new();
    };
    let entries = one_per_filament(&entries).unwrap_or(entries);
    let Some(Value::Array(colours)) = entries.get("filament_colour") else {
        return Vec::new();
    };
    let plate = entries.get("curr_bed_type").and_then(text);
    let bed = (PLATES.iter())
        .find(|(name, _)| Some(*name) == plate.as_deref())
        .map_or("hot_plate_temp", |&(_, temp)| temp);
    let bed_first = format!("{bed}_initial_layer");
    let mut own: Vec<(&'static str, String)> = [
        ("nozzle_temperature", "filament_nozzle_temp"),
        (
            "nozzle_temperature_initial_layer",
            "filament_nozzle_temp_first_layer",
        ),
        (bed, "filament_bed_temp"),
        (bed_first.as_str(), "filament_bed_temp_first_layer"),
        ("filament_flow_ratio", "filament_flow_ratio"),
        ("fan_max_speed", "filament_fan_speed"),
        ("close_fan_the_first_x_layers", "filament_fan_off_layers"),
        ("filament_density", "filament_densities"),
    ]
    .into_iter()
    .filter_map(|(theirs, ours)| {
        let values = filament_numbers(&entries, theirs, colours.len())?;
        let differ = values.iter().any(|value| *value != values[0]);
        differ.then(|| (ours, values.join(",")))
    })
    .collect();
    // Not read from printer and filament profiles, so even values that all
    // filaments share are taken from a project.
    let off = |key: &str, filament: usize| match entries.get(key) {
        Some(Value::Array(values)) => values.get(filament).and_then(text).as_deref() == Some("0"),
        _ => false,
    };
    // Without its switch a filament has no fan speed of its own for
    // overhangs, and no shortest layer time.
    let overhang = filament_numbers(&entries, "overhang_fan_speed", colours.len()).map(|values| {
        let usual = filament_numbers(&entries, "fan_max_speed", colours.len());
        (values.into_iter().enumerate())
            .map(|(filament, value)| match &usual {
                Some(usual) if off("enable_overhang_bridge_fan", filament) => {
                    usual[filament].clone()
                }
                _ => value,
            })
            .collect::<Vec<_>>()
    });
    let layer_time =
        filament_numbers(&entries, "slow_down_layer_time", colours.len()).map(|values| {
            (values.into_iter().enumerate())
                .map(|(filament, value)| {
                    if off("slow_down_for_layer_cooling", filament) {
                        "0".to_string()
                    } else {
                        value
                    }
                })
                .collect::<Vec<_>>()
        });
    // The slowest speed that layer time slows down to goes with it.
    if layer_time.is_some()
        && let Some(Value::Array(speeds)) = entries.get("slow_down_min_speed")
        && let Some(speed) = speeds.first().and_then(text)
        && let Ok(speed) = convert(Kind::Number, &speed)
    {
        own.push(("min_print_speed", speed));
    }
    for (values, single, list) in [
        (
            overhang,
            "overhang_fan_speed",
            "filament_overhang_fan_speed",
        ),
        (layer_time, "min_layer_time", "filament_min_layer_time"),
    ] {
        if let Some(values) = values {
            if values.iter().any(|value| *value != values[0]) {
                own.push((list, values.join(",")));
            } else if let Some(value) = values.into_iter().next() {
                own.push((single, value));
            }
        }
    }
    // A filament without its own retraction (`nil`) takes that of the
    // printer, one with pressure advance switched off none.
    let printer = match entries.get("retraction_length") {
        Some(Value::Array(values)) => values.first().and_then(text),
        value => value.and_then(text),
    };
    let retraction = match (entries.get("filament_retraction_length"), printer) {
        (Some(Value::Array(values)), Some(printer)) if values.len() == colours.len() => values
            .iter()
            .map(|value| {
                let value = text(value).filter(|v| v != "nil");
                convert(Kind::Number, value.as_ref().unwrap_or(&printer)).ok()
            })
            .collect::<Option<Vec<_>>>(),
        _ => None,
    };
    let advance = filament_numbers(&entries, "pressure_advance", colours.len()).map(|values| {
        (values.into_iter().enumerate())
            .map(|(filament, value)| {
                if off("enable_pressure_advance", filament) {
                    "0".to_string()
                } else {
                    value
                }
            })
            .collect::<Vec<_>>()
    });
    for (values, list) in [
        (retraction, "filament_retraction_length"),
        (advance, "filament_pressure_advance"),
    ] {
        if let Some(values) = values
            && values.iter().any(|value| *value != values[0])
        {
            own.push((list, values.join(",")));
        }
    }
    // The limits of the layer height, which variable layers keep to.
    for key in ["min_layer_height", "max_layer_height"] {
        let value = match entries.get(key) {
            Some(Value::Array(values)) => values.first().and_then(text),
            value => value.and_then(text),
        };
        if let Some(value) = value.and_then(|value| convert(Kind::Number, &value).ok())
            && value.parse::<f64>().is_ok_and(|x| x > 0.0)
        {
            own.push((key, value));
        }
    }
    own
}

/// The numbers of the list `key`, if it has one for each of `count`
/// filaments.
fn filament_numbers(entries: &Map<String, Value>, key: &str, count: usize) -> Option<Vec<String>> {
    let Some(Value::Array(values)) = entries.get(key) else {
        return None;
    };
    if values.len() != count {
        return None;
    }
    (values.iter())
        .map(|value| convert(Kind::Number, &text(value)?).ok())
        .collect()
}

/// Filament settings of which a Bambu Studio project stores one column for
/// every nozzle variant of a filament, not one for every filament
/// (`filament_options_with_variant` in Orca's `PrintConfig.cpp`).
const PER_VARIANT: &[&str] = &[
    "nozzle_temperature",
    "nozzle_temperature_initial_layer",
    "filament_flow_ratio",
    "filament_max_volumetric_speed",
    "filament_max_external_volumetric_speed",
    "filament_retraction_length",
    "filament_z_hop",
    "filament_z_hop_types",
    "filament_retract_lift_above",
    "filament_retract_lift_below",
    "filament_retract_lift_enforce",
    "filament_retract_restart_extra",
    "filament_retract_length_toolchange",
    "filament_retract_restart_extra_toolchange",
    "filament_retraction_speed",
    "filament_deretraction_speed",
    "filament_retraction_minimum_travel",
    "filament_retract_when_changing_layer",
    "filament_wipe",
    "filament_wipe_distance",
    "filament_retract_before_wipe",
    "enable_pressure_advance",
    "pressure_advance",
    "fan_min_speed",
    "fan_max_speed",
    // Not in Orca's list, but stored like this by Bambu Studio.
    "slow_down_min_speed",
];

/// Cuts the lists of [`PER_VARIANT`] down to one column for every filament:
/// that for the nozzle in use (`extruder_type` and `nozzle_volume_type`
/// against `filament_extruder_variant`), else its first one;
/// `filament_self_index` names the filament of each column. `None` where
/// there is nothing to cut.
fn one_per_filament(entries: &Map<String, Value>) -> Option<Map<String, Value>> {
    let Value::Array(index) = entries.get("filament_self_index")? else {
        return None;
    };
    let first = |key| match entries.get(key) {
        Some(Value::Array(values)) => values.first().and_then(text),
        value => value.and_then(text),
    };
    let in_use = first("extruder_type")
        .zip(first("nozzle_volume_type"))
        .map(|(extruder, nozzle)| format!("{extruder} {nozzle}"));
    let fits = |column: usize| match entries.get("filament_extruder_variant") {
        Some(Value::Array(variants)) => variants.get(column).and_then(text) == in_use,
        _ => false,
    };
    let mut seen: Vec<&Value> = Vec::new();
    let mut columns: Vec<usize> = Vec::new();
    for (column, filament) in index.iter().enumerate() {
        match seen.iter().position(|&known| known == filament) {
            None => {
                seen.push(filament);
                columns.push(column);
            }
            Some(at) if fits(column) && !fits(columns[at]) => columns[at] = column,
            Some(_) => {}
        }
    }
    if columns.len() == index.len() {
        return None;
    }
    let mut entries = entries.clone();
    for (key, value) in &mut entries {
        if PER_VARIANT.contains(&key.as_str())
            && let Value::Array(values) = value
            && values.len() == index.len()
        {
            *values = columns.iter().map(|&c| values[c].clone()).collect();
        }
    }
    Some(entries)
}

/// Takes the settings of `entries` into `settings`; see [`import_orca`].
fn import_entries(entries: &Map<String, Value>, settings: &mut Settings) -> OrcaImport {
    let cut = one_per_filament(entries);
    let entries = cut.as_ref().unwrap_or(entries);
    let mut import = OrcaImport {
        name: entries.get("name").and_then(text),
        inherits: entries.get("inherits").and_then(text),
        ..OrcaImport::default()
    };
    // A project lists a colour for every filament: that many slots the
    // plate has. Set first, as the purge volumes are checked against it. A
    // filament profile lists one colour and leaves the count alone.
    if let Some(Value::Array(colours)) = entries.get("filament_colour")
        && colours.len() > 1
    {
        let count = colours.len().to_string();
        if settings.set("extruder_count", &count).is_ok() {
            import.taken.push((
                "extruder_count".to_string(),
                count,
                "filament_colour".to_string(),
            ));
        }
    }
    // Keys in a fixed order, so the report does not depend on the file.
    let mut keys: Vec<&String> = entries.keys().collect();
    keys.sort();
    for key in keys {
        let value = &entries[key];
        // Read together with the overhang speeds, see below.
        if METADATA.contains(&key.as_str()) || key == "enable_overhang_speed" {
            continue;
        }
        // Orca writes no machine limits for Klipper; here they would
        // become `SET_VELOCITY_LIMIT`, so a Klipper profile leaves them off.
        let klipper = entries.get("gcode_flavor").and_then(text).as_deref() == Some("klipper");
        if key == "emit_machine_limits_to_gcode" && klipper {
            import
                .skipped
                .push((key.clone(), "ignored for Klipper, as in Orca".into()));
            continue;
        }
        // Bed temperatures: those of the plate in use, see `PLATES`.
        let plate = entries.get("curr_bed_type").and_then(text);
        let in_use = (PLATES.iter())
            .find(|(name, _)| Some(*name) == plate.as_deref())
            .map_or("hot_plate_temp", |&(_, temp)| temp);
        let plate_temp = PLATES.iter().find_map(|&(_, temp)| {
            let first = key.strip_suffix("_initial_layer").unwrap_or(key);
            (first == temp).then_some((temp, first.len() < key.len()))
        });
        let plate_mapping;
        let mapping = match plate_temp {
            Some((temp, _)) if temp != in_use => {
                if text(value).is_some() {
                    let reason = format!("for another plate than the one in use ({in_use})");
                    import.skipped.push((key.clone(), reason));
                }
                continue;
            }
            Some((_, first_layer)) => {
                let ours = if first_layer {
                    "bed_temp_first_layer"
                } else {
                    "bed_temp"
                };
                plate_mapping = (key.as_str(), ours, Kind::Number);
                Some(&plate_mapping)
            }
            None => {
                // Values of organic tree supports count only with that
                // style; then they take the place of the plain ones, which
                // sort before them.
                let organic =
                    entries.get("support_style").and_then(text).as_deref() == Some("organic");
                let name = match key.strip_suffix("_organic") {
                    Some(plain) if organic => plain,
                    Some(_) if text(value).is_some() => {
                        let reason = "only for organic tree supports".to_string();
                        import.skipped.push((key.clone(), reason));
                        continue;
                    }
                    _ => key.as_str(),
                };
                MAPPING.iter().find(|(orca, ..)| *orca == name)
            }
        };
        let Some((_, ours, kind)) = mapping else {
            if text(value).is_some() {
                // Bambu Studio writes it for every object, so the reason
                // is worth more than the bare "no matching setting".
                let reason = if key == "flush_into_support" {
                    "not taken over: flushing into support is untested on a printer"
                } else {
                    "no matching setting"
                };
                import.skipped.push((key.clone(), reason.into()));
            }
            continue;
        };
        let converted = if let Kind::BedArea = kind {
            match bed_size(value) {
                Some((x, y)) => Ok(vec![
                    ("bed_size_x".to_string(), x.to_string()),
                    ("bed_size_y".to_string(), y.to_string()),
                ]),
                None => Err("not a list of corners".to_string()),
            }
        } else if let Kind::Ironing = kind {
            match text(value).as_deref() {
                Some("no ironing") => Ok(vec![("ironing".to_string(), "false".to_string())]),
                Some(kind @ ("top" | "topmost")) => Ok(vec![
                    ("ironing".to_string(), "true".to_string()),
                    (
                        "ironing_type".to_string(),
                        if kind == "top" { "all" } else { "top" }.to_string(),
                    ),
                ]),
                Some(other) => Err(format!("'{other}' is not available")),
                None => continue,
            }
        } else if let Kind::WallFilament = kind {
            match text(value) {
                Some(value) => convert(*kind, &value).map(|own| {
                    vec![
                        ((*ours).to_string(), own.clone()),
                        ("inner_wall_extruder".to_string(), own),
                    ]
                }),
                None => Err("not a number".to_string()),
            }
        } else if let Kind::Table = kind {
            match table(value) {
                Some(text) => Ok(vec![((*ours).to_string(), text)]),
                None => Err("not a square table of numbers".to_string()),
            }
        } else if let Kind::Volumetric = kind {
            match list(value, false) {
                Some(text) => volumetric(ours, &text),
                None => Err("not a list of numbers".to_string()),
            }
        } else if let Kind::List | Kind::Colours = kind {
            match list(value, matches!(kind, Kind::Colours)) {
                Some(text) => Ok(vec![((*ours).to_string(), text)]),
                None => Err("not a list of texts".to_string()),
            }
        } else {
            let Some(value) = text(value) else { continue };
            let no_brim = entries.get("brim_type").and_then(text).as_deref() == Some("no_brim");
            let overhang_off = matches!(
                entries
                    .get("enable_overhang_speed")
                    .and_then(text)
                    .as_deref(),
                Some("0" | "false")
            );
            match kind {
                // The width of a brim that is not printed does not matter.
                Kind::Number if *ours == "brim_width" && no_brim => continue,
                _ => {}
            }
            match kind {
                // Overhang speeds that are switched off do not slow down.
                Kind::Number if OVERHANG_BANDS.contains(ours) && overhang_off => {
                    Ok(vec![((*ours).to_string(), "0".into())])
                }
                // A share of the nozzle diameter, which comes first.
                Kind::Number if *ours == "seam_gap" && value.ends_with('%') => {
                    convert(Kind::Percent, &value).map(|share| {
                        let share: f64 = share.parse().unwrap_or(0.0);
                        let gap = share / 100.0 * settings.nozzle_diameter;
                        vec![("seam_gap".to_string(), gap.to_string())]
                    })
                }
                // No brim is a width of 0.
                Kind::BrimType if value == "no_brim" => Ok(vec![("brim_width".into(), "0".into())]),
                // Manual supports: only under painted support enforcers,
                // which get supports even with `supports` off.
                // Tree supports of Orca's organic style bend smoothly.
                Kind::Choice(_) if key == "support_type" => convert(*kind, &value).map(|style| {
                    let organic =
                        entries.get("support_style").and_then(text).as_deref() == Some("organic");
                    let style = if style == "tree" && organic {
                        "organic".to_string()
                    } else {
                        style
                    };
                    let mut pairs = vec![("support_style".to_string(), style)];
                    if value.ends_with("(manual)") {
                        pairs.push(("supports".to_string(), "false".to_string()));
                    }
                    pairs
                }),
                _ => convert(*kind, &value).map(|value| vec![((*ours).to_string(), value)]),
            }
        };
        let converted = converted.and_then(|pairs| {
            let mut trial = settings.clone();
            for (name, value) in &pairs {
                trial.set(name, value).map_err(|e| e.to_string())?;
            }
            *settings = trial;
            Ok(pairs)
        });
        match converted {
            Ok(pairs) => {
                for (name, value) in pairs {
                    import.taken.push((name, value, key.clone()));
                }
            }
            Err(reason) => import.skipped.push((key.clone(), reason)),
        }
    }
    import
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use crate::{InfillPattern, SeamPosition, SurfacePattern};

    #[test]
    fn machine_limits_are_emitted_except_for_klipper() {
        let mut settings = Settings::default();
        import_orca(r#"{"emit_machine_limits_to_gcode": "1"}"#, &mut settings).unwrap();
        assert!(settings.emit_machine_limits);
        let mut klipper = Settings::default();
        let json = r#"{"emit_machine_limits_to_gcode": "1", "gcode_flavor": "klipper"}"#;
        let import = import_orca(json, &mut klipper).unwrap();
        assert!(!klipper.emit_machine_limits);
        assert!(
            import
                .skipped
                .iter()
                .any(|(key, _)| key == "emit_machine_limits_to_gcode")
        );
    }

    #[test]
    fn seam_gap_as_a_share_of_the_nozzle() {
        let mut settings = Settings::default();
        let json = r#"{"nozzle_diameter": ["0.6"], "seam_gap": "15%"}"#;
        let import = import_orca(json, &mut settings).unwrap();
        assert!(import.skipped.is_empty(), "{:?}", import.skipped);
        assert!(
            (settings.seam_gap - 0.09).abs() < 1e-9,
            "{}",
            settings.seam_gap
        );
        import_orca(r#"{"seam_gap": "0.2"}"#, &mut settings).unwrap();
        assert_eq!(settings.seam_gap, 0.2);
    }

    #[test]
    fn manual_supports_stand_only_on_enforcers() {
        let mut settings = Settings::default();
        let json = r#"{"enable_support": "1", "support_type": "tree(manual)"}"#;
        let import = import_orca(json, &mut settings).unwrap();
        assert!(import.skipped.is_empty(), "{:?}", import.skipped);
        assert_eq!(settings.support_style, crate::SupportStyle::Tree);
        assert!(!settings.supports);
        let json = r#"{"support_type": "tree(auto)", "support_style": "organic"}"#;
        let import = import_orca(json, &mut settings).unwrap();
        assert_eq!(settings.support_style, crate::SupportStyle::Organic);
        assert_eq!(
            import.skipped,
            [("support_style".into(), "no matching setting".into())]
        );
        // Organic trees take the values of their own.
        let json = r#"{"support_type": "tree(auto)", "support_style": "organic",
            "tree_support_branch_angle": "45", "tree_support_branch_angle_organic": "40",
            "tree_support_branch_diameter_organic": "2"}"#;
        import_orca(json, &mut settings).unwrap();
        assert_eq!(settings.tree_branch_angle, 40.0);
        assert_eq!(settings.tree_branch_diameter, 2.0);
        let json = r#"{"support_type": "tree(auto)", "support_style": "tree_hybrid",
            "tree_support_branch_angle": "45", "tree_support_branch_angle_organic": "40"}"#;
        let import = import_orca(json, &mut settings).unwrap();
        assert_eq!(settings.tree_branch_angle, 45.0);
        assert!(
            import
                .skipped
                .iter()
                .any(|(key, reason)| key == "tree_support_branch_angle_organic"
                    && reason == "only for organic tree supports")
        );
        let json = r#"{"enable_support": "1", "support_type": "normal(auto)"}"#;
        import_orca(json, &mut settings).unwrap();
        assert_eq!(settings.support_style, crate::SupportStyle::Normal);
        assert!(settings.supports);
    }

    #[test]
    fn bambu_pattern_names_are_taken() {
        let mut settings = Settings::default();
        let json = r#"{"sparse_infill_pattern": "zig-zag", "top_surface_pattern": "monotonicline",
            "bottom_surface_pattern": "monotonic"}"#;
        let import = import_orca(json, &mut settings).unwrap();
        assert!(import.skipped.is_empty(), "{:?}", import.skipped);
        assert_eq!(settings.infill_pattern, InfillPattern::Rectilinear);
        assert_eq!(settings.top_surface_pattern, SurfacePattern::Monotonic);
        import_orca(r#"{"sparse_infill_pattern": "crosshatch"}"#, &mut settings).unwrap();
        assert_eq!(settings.infill_pattern, InfillPattern::CrossHatch);
    }

    #[test]
    fn features_bambu_studio_writes_into_every_project_are_taken() {
        // As in a project of Bambu Studio 2.07 for the X1 Carbon.
        let json = r#"{ "bridge_flow": "0.9", "elefant_foot_compensation": "0.15",
            "enable_arc_fitting": "1", "wall_sequence": "outer wall/inner wall",
            "spiral_mode": "0", "fuzzy_skin": "external", "fuzzy_skin_thickness": "0.2",
            "fuzzy_skin_point_distance": "0.6", "ironing_type": "topmost",
            "ironing_flow": "12%", "ironing_spacing": "0.15", "ironing_speed": "30",
            "ensure_vertical_shell_thickness": "enabled",
            "small_perimeter_threshold": ["0", "0"], "overhang_fan_speed": ["90", "100"] }"#;
        let mut settings = Settings::default();
        let import = import_orca(json, &mut settings).unwrap();
        assert!(import.skipped.is_empty(), "{:?}", import.skipped);
        assert_eq!(settings.bridge_flow, 0.9);
        assert_eq!(settings.elephant_foot_compensation, 0.15);
        assert!(settings.arc_fitting);
        assert_eq!(settings.wall_order, crate::WallOrder::OuterInner);
        assert!(!settings.spiral_vase);
        assert!(settings.fuzzy_skin);
        assert_eq!(settings.fuzzy_skin_thickness, 0.2);
        assert_eq!(settings.fuzzy_skin_point_distance, 0.6);
        assert!(settings.ironing);
        assert_eq!(settings.ironing_type, crate::IroningType::Top);
        assert_eq!(settings.ironing_flow, 12.0);
        assert_eq!(settings.ironing_spacing, 0.15);
        assert_eq!(settings.ironing_speed, 30.0);
        assert!(settings.ensure_vertical_shell_thickness);
        assert_eq!(settings.small_perimeter_threshold, 0.0);
        assert_eq!(settings.overhang_fan_speed, 90.0);
        // Every top surface, no ironing, and what has no counterpart.
        let mut settings = Settings::default();
        import_orca(r#"{ "ironing_type": "top" }"#, &mut settings).unwrap();
        assert!(settings.ironing);
        assert_eq!(settings.ironing_type, crate::IroningType::All);
        import_orca(r#"{ "ironing_type": "no ironing" }"#, &mut settings).unwrap();
        assert!(!settings.ironing);
        let json = r#"{ "ironing_type": "solid", "fuzzy_skin": "allwalls",
            "wall_sequence": "inner-outer-inner wall" }"#;
        let import = import_orca(json, &mut Settings::default()).unwrap();
        let skipped: Vec<&str> = import.skipped.iter().map(|(key, _)| key.as_str()).collect();
        assert_eq!(skipped, ["fuzzy_skin", "ironing_type", "wall_sequence"]);
    }

    #[test]
    fn bed_temperatures_come_from_the_plate_in_use() {
        let temps = r#""cool_plate_temp": ["35"], "cool_plate_temp_initial_layer": ["35"],
            "hot_plate_temp": ["55"], "hot_plate_temp_initial_layer": ["60"],
            "textured_plate_temp": ["65"], "textured_plate_temp_initial_layer": ["65"]"#;
        let import = |plate: &str| {
            let mut settings = Settings::default();
            let json = format!("{{ {plate} {temps} }}");
            let import = import_orca(&json, &mut settings).unwrap();
            (settings, import)
        };
        let (cool, report) = import(r#""curr_bed_type": "Cool Plate","#);
        assert_eq!((cool.bed_temp, cool.bed_temp_first_layer), (35.0, 35.0));
        assert_eq!(cool.bed_type, crate::BedType::CoolPlate);
        assert_eq!(report.skipped.len(), 4, "{:?}", report.skipped);
        let (textured, _) = import(r#""curr_bed_type": "Textured PEI Plate","#);
        assert_eq!(
            (textured.bed_temp, textured.bed_type),
            (65.0, crate::BedType::TexturedPlate)
        );
        // A filament profile alone: the High Temp Plate, the plate type unset.
        let (alone, _) = import("");
        assert_eq!((alone.bed_temp, alone.bed_temp_first_layer), (55.0, 60.0));
        assert_eq!(alone.bed_type, crate::BedType::None);
        // A plate without a counterpart keeps its temperatures all the same.
        let (supertack, report) =
            import(r#""curr_bed_type": "Supertack Plate", "supertack_plate_temp": ["40"],"#);
        assert_eq!(supertack.bed_temp, 40.0);
        assert!(report.skipped.iter().any(|(key, _)| key == "curr_bed_type"));
    }

    #[test]
    fn volumetric_speeds_of_several_filaments_are_kept_per_extruder() {
        let mut settings = Settings::default();
        let json = r#"{"filament_max_volumetric_speed": ["12", "4.5"]}"#;
        let import = import_orca(json, &mut settings).unwrap();
        assert!(import.skipped.is_empty(), "{:?}", import.skipped);
        assert_eq!(settings.max_volumetric_speed, 12.0);
        assert_eq!(settings.filament_max_volumetric_speed, "12,4.5");
        assert_eq!(settings.max_volumetric_speed_of(0), 12.0);
        assert_eq!(settings.max_volumetric_speed_of(1), 4.5);
        // Extruders without an entry keep the general limit.
        settings.max_volumetric_speed = 7.0;
        assert_eq!(settings.max_volumetric_speed_of(2), 7.0);
        settings.filament_max_volumetric_speed = "5, fast".into();
        assert!(settings.validate().is_err());
        settings.filament_max_volumetric_speed = "5, 2000".into();
        assert!(settings.validate().is_err());
        // The limit for the outside the same way.
        let mut settings = Settings::default();
        let json = r#"{"filament_max_external_volumetric_speed": ["6", "0"]}"#;
        let import = import_orca(json, &mut settings).unwrap();
        assert!(import.skipped.is_empty(), "{:?}", import.skipped);
        assert_eq!(settings.max_external_volumetric_speed, 6.0);
        assert_eq!(settings.filament_max_external_volumetric_speed, "6,0");
        assert_eq!(settings.max_external_volumetric_speed_of(1), 0.0);
        settings.filament_max_external_volumetric_speed = "6, x".into();
        assert!(settings.validate().is_err());
    }

    #[test]
    fn machine_limits_take_the_normal_mode() {
        // As a project file of the user stores them: one value for the
        // normal and one for the silent mode.
        let json = r#"{
            "machine_max_speed_x": ["500", "200"],
            "machine_max_speed_y": ["500", "200"],
            "machine_max_speed_z": ["20", "20"],
            "machine_max_speed_e": ["30", "30"],
            "machine_max_acceleration_x": ["20000", "20000"],
            "machine_max_acceleration_y": ["20000", "20000"],
            "machine_max_acceleration_z": ["500", "200"],
            "machine_max_acceleration_e": ["5000", "5000"],
            "machine_max_acceleration_extruding": ["20000", "20000"],
            "machine_max_acceleration_retracting": ["5000", "5000"],
            "machine_max_acceleration_travel": ["9000", "9000"],
            "machine_max_jerk_x": ["9", "9"],
            "machine_max_jerk_y": ["9", "9"],
            "machine_max_jerk_z": ["3", "3"],
            "machine_max_jerk_e": ["2.5", "2.5"],
            "machine_max_junction_deviation": ["0", "0"]
        }"#;
        let mut settings = Settings::default();
        let import = import_orca(json, &mut settings).unwrap();
        assert!(import.skipped.is_empty(), "{:?}", import.skipped);
        assert_eq!(import.taken.len(), 16);
        let s = &settings;
        assert_eq!(
            [s.max_speed_x, s.max_speed_y, s.max_speed_z, s.max_speed_e],
            [500.0, 500.0, 20.0, 30.0]
        );
        assert_eq!(
            [s.max_accel_x, s.max_accel_y, s.max_accel_z, s.max_accel_e],
            [20000.0, 20000.0, 500.0, 5000.0]
        );
        assert_eq!(
            [
                s.max_accel_extruding,
                s.max_accel_retracting,
                s.max_accel_travel
            ],
            [20000.0, 5000.0, 9000.0]
        );
        assert_eq!(
            [s.max_jerk_x, s.max_jerk_y, s.max_jerk_z, s.max_jerk_e],
            [9.0, 9.0, 3.0, 2.5]
        );
        assert_eq!(s.junction_deviation, 0.0);
    }

    #[test]
    fn overhang_bands_apply_only_when_switched_on() {
        let bands = |settings: &Settings| {
            (1..=4)
                .map(|band| settings.overhang_band_speed(band))
                .collect::<Vec<_>>()
        };
        let json = r#"{"enable_overhang_speed": "1", "overhang_1_4_speed": "0",
            "overhang_2_4_speed": "40", "overhang_3_4_speed": "50%",
            "overhang_4_4_speed": "10"}"#;
        let mut settings = Settings::default();
        let import = import_orca(json, &mut settings).unwrap();
        assert_eq!(bands(&settings), [0.0, 40.0, 0.0, 10.0]);
        // Relative speeds have no counterpart; the switch is no setting
        // of its own.
        let skipped: Vec<&str> = import.skipped.iter().map(|s| s.0.as_str()).collect();
        assert_eq!(skipped, ["overhang_3_4_speed"]);
        let off = json.replace(
            r#""enable_overhang_speed": "1""#,
            r#""enable_overhang_speed": "0""#,
        );
        let import = import_orca(&off, &mut settings).unwrap();
        assert_eq!(bands(&settings), [0.0; 4]);
        assert!(import.skipped.is_empty(), "{:?}", import.skipped);
    }

    #[test]
    fn profiles_are_translated_and_the_rest_reported() {
        let mut settings = Settings::default();
        let machine = r#"{
            "name": "My printer", "from": "User", "inherits": "Some printer 0.4 nozzle",
            "printable_area": ["0x0", "256x0", "256x256", "0x256"],
            "printable_height": "250",
            "retraction_length": ["0.6"],
            "machine_start_gcode": "G28"
        }"#;
        let filament = r#"{
            "name": "My PLA", "inherits": "Generic PLA",
            "nozzle_temperature": ["225"],
            "hot_plate_temp_initial_layer": ["60"],
            "filament_flow_ratio": ["0.95"],
            "filament_max_volumetric_speed": ["15"],
            "filament_retraction_length": ["nil"],
            "pressure_advance": ["0.02"]
        }"#;
        let process = r#"{
            "name": "Fine", "inherits": "0.16mm Optimal",
            "layer_height": "0.16",
            "wall_loops": "3",
            "sparse_infill_density": "10%",
            "sparse_infill_pattern": "gyroid",
            "infill_wall_overlap": "25%",
            "infill_direction": "225",
            "seam_position": "back",
            "enable_support": "1",
            "bridge_acceleration": "200%",
            "skirt_loops": "1.5"
        }"#;
        let machine = import_orca(machine, &mut settings).unwrap();
        let filament = import_orca(filament, &mut settings).unwrap();
        let process = import_orca(process, &mut settings).unwrap();

        assert_eq!(machine.inherits.as_deref(), Some("Some printer 0.4 nozzle"));
        assert_eq!((settings.bed_size_x, settings.bed_size_y), (256.0, 256.0));
        assert_eq!(settings.max_print_height, 250.0);
        // "nil" leaves the printer's value alone.
        assert_eq!(settings.retraction_length, 0.6);
        assert_eq!(settings.nozzle_temp, 225.0);
        assert_eq!(settings.bed_temp_first_layer, 60.0);
        assert_eq!(settings.flow_ratio, 0.95);
        assert_eq!(settings.max_volumetric_speed, 15.0);
        assert_eq!(settings.filament_max_volumetric_speed, "");
        assert_eq!(settings.layer_height, 0.16);
        assert_eq!(settings.wall_loops, 3);
        assert_eq!(settings.infill_density, 10.0);
        assert_eq!(settings.infill_pattern, InfillPattern::Gyroid);
        assert_eq!(settings.infill_overlap, 25.0);
        assert_eq!(settings.infill_angle, 45.0);
        assert_eq!(settings.seam_position, SeamPosition::Rear);
        assert!(settings.supports);

        let skipped = |import: &OrcaImport| -> Vec<String> {
            import.skipped.iter().map(|(key, _)| key.clone()).collect()
        };
        assert_eq!(skipped(&machine), ["machine_start_gcode"]);
        assert_eq!(skipped(&filament), ["pressure_advance"]);
        assert_eq!(skipped(&process), ["bridge_acceleration", "skirt_loops"]);
        assert_eq!(process.taken.len(), 8);

        // Patterns without a counterpart leave the setting alone.
        let other = r#"{ "sparse_infill_pattern": "lateral-lattice" }"#;
        let other = import_orca(other, &mut settings).unwrap();
        assert_eq!(skipped(&other), ["sparse_infill_pattern"]);
        assert_eq!(settings.infill_pattern, InfillPattern::Gyroid);
        let lightning = r#"{ "sparse_infill_pattern": "lightning" }"#;
        let lightning = import_orca(lightning, &mut settings).unwrap();
        assert!(lightning.skipped.is_empty());
        assert_eq!(settings.infill_pattern, InfillPattern::Lightning);
        let patterns = r#"{ "sparse_infill_pattern": "honeycomb",
            "top_surface_pattern": "monotonic", "bottom_surface_pattern": "concentric" }"#;
        let patterns = import_orca(patterns, &mut settings).unwrap();
        assert!(patterns.skipped.is_empty());
        assert_eq!(settings.infill_pattern, InfillPattern::Honeycomb);
        assert_eq!(settings.top_surface_pattern, SurfacePattern::Monotonic);
        assert_eq!(settings.bottom_surface_pattern, SurfacePattern::Concentric);

        // Speeds and fan of supports and their interface; -1 keeps the
        // fan of the layer in both.
        let supports = r#"{ "support_speed": "70", "support_interface_speed": "35",
            "support_material_interface_fan_speed": ["-1"] }"#;
        let supports = import_orca(supports, &mut settings).unwrap();
        assert!(supports.skipped.is_empty());
        assert_eq!(settings.support_speed, 70.0);
        assert_eq!(settings.support_interface_speed, 35.0);
        assert_eq!(settings.support_interface_fan_speed, -1.0);

        // Filaments for features; under the old names "1" means no choice.
        let old = r#"{ "wall_filament": "1", "sparse_infill_filament": "1",
            "solid_infill_filament": "3" }"#;
        let old = import_orca(old, &mut settings).unwrap();
        assert!(old.skipped.is_empty(), "{:?}", old.skipped);
        assert_eq!(settings.outer_wall_extruder, 0);
        assert_eq!(settings.inner_wall_extruder, 0);
        assert_eq!(settings.sparse_infill_extruder, 0);
        assert_eq!(settings.solid_infill_extruder, 3);
        let walls = r#"{ "wall_filament": "2", "top_surface_filament_id": "1" }"#;
        import_orca(walls, &mut settings).unwrap();
        assert_eq!(settings.outer_wall_extruder, 2);
        assert_eq!(settings.inner_wall_extruder, 2);
        assert_eq!(settings.top_surface_extruder, 1);

        // The gaps around supports.
        let gaps = r#"{ "support_top_z_distance": "0.16", "support_bottom_z_distance": "0.2",
            "support_object_xy_distance": "0.5" }"#;
        let gaps = import_orca(gaps, &mut settings).unwrap();
        assert!(gaps.skipped.is_empty());
        assert_eq!(settings.support_top_z_distance, 0.16);
        assert_eq!(settings.support_bottom_z_distance, 0.2);
        assert_eq!(settings.support_xy_distance, 0.5);

        // Tree supports.
        let tree = r#"{ "tree_support_branch_angle": "40", "tree_support_branch_diameter": "5",
            "tree_support_tip_diameter": "0.8", "tree_support_branch_distance": "3" }"#;
        let tree = import_orca(tree, &mut settings).unwrap();
        assert!(tree.skipped.is_empty());
        assert_eq!(settings.tree_branch_angle, 40.0);
        assert_eq!(settings.tree_branch_diameter, 5.0);
        assert_eq!(settings.tree_tip_diameter, 0.8);
        assert_eq!(settings.tree_contact_spacing, 3.0);

        // The filaments of supports and their interface.
        let filaments = r#"{ "support_filament": "2", "support_interface_filament": "0" }"#;
        let filaments = import_orca(filaments, &mut settings).unwrap();
        assert!(filaments.skipped.is_empty());
        assert_eq!(settings.support_extruder, 2);
        assert_eq!(settings.support_interface_extruder, 0);
    }

    #[test]
    fn brim_kind_and_value_pairs() {
        // No brim: the width does not count.
        let mut settings = Settings::default();
        let project = r#"{ "brim_type": "no_brim", "brim_width": "5" }"#;
        let import = import_orca(project, &mut settings).unwrap();
        assert_eq!(settings.brim_width, 0.0);
        assert!(import.skipped.is_empty(), "{:?}", import.skipped);
        let outer = r#"{ "brim_type": "outer_only", "brim_width": "4" }"#;
        let import = import_orca(outer, &mut settings).unwrap();
        assert_eq!(settings.brim_width, 4.0);
        assert!(import.skipped.is_empty(), "{:?}", import.skipped);
        let ears = r#"{ "brim_type": "brim_ears" }"#;
        let import = import_orca(ears, &mut settings).unwrap();
        assert!(import.skipped.is_empty(), "{:?}", import.skipped);
        assert_eq!(settings.brim_type, crate::BrimType::Ears);
        assert_eq!(settings.brim_width, 4.0);
        let painted = r#"{ "brim_type": "painted" }"#;
        let import = import_orca(painted, &mut settings).unwrap();
        assert_eq!(import.skipped.len(), 1);
        assert_eq!(settings.brim_type, crate::BrimType::Ears);

        // Pairs of text, as a project stores the settings of one object.
        let mut settings = Settings::default();
        let import = import_orca_values(
            [
                ("sparse_infill_density", "40%"),
                ("wall_loops", "4"),
                ("support_type", "tree(auto)"),
                ("ironing_pattern", "zig-zag"),
            ],
            &mut settings,
        );
        assert_eq!(settings.infill_density, 40.0);
        assert_eq!(settings.wall_loops, 4);
        assert_eq!(settings.support_style, crate::SupportStyle::Tree);
        assert_eq!(import.taken.len(), 3);
        assert_eq!(
            import.skipped,
            [(
                "ironing_pattern".to_string(),
                "no matching setting".to_string()
            )]
        );
    }

    #[test]
    fn region_and_ooze_keys_come_from_projects() {
        let project = r#"{
            "flush_into_infill": "1",
            "flush_into_objects": "1",
            "single_extruder_multi_material": "0",
            "ooze_prevention": "1",
            "standby_temperature_delta": "-40",
            "mmu_segmented_region_max_width": "1.2",
            "mmu_segmented_region_interlocking_depth": "0.6"
        }"#;
        let mut settings = Settings::default();
        let import = import_orca(project, &mut settings).unwrap();
        assert!(import.skipped.is_empty(), "{:?}", import.skipped);
        assert!(!settings.single_extruder_multi_material);
        assert!(settings.flush_into_infill && settings.flush_into_objects);
        assert!(settings.ooze_prevention);
        assert_eq!(settings.standby_temperature_delta, -40.0);
        assert_eq!(settings.mmu_segmented_region_max_width, 1.2);
        assert_eq!(settings.mmu_segmented_region_interlocking_depth, 0.6);
    }

    #[test]
    fn flush_volumes_come_from_projects() {
        // As Bambu Studio stores them: row i is the change from filament i.
        let project = r#"{
            "flush_volumes_matrix": ["0", "353", "191", "298", "0", "210", "463", "487", "0"],
            "flush_multiplier": ["1.5"]
        }"#;
        let mut settings = Settings::default();
        let import = import_orca(project, &mut settings).unwrap();
        assert!(import.skipped.is_empty(), "{:?}", import.skipped);
        assert_eq!(settings.flush_volumes, "0,353,191;298,0,210;463,487,0");
        assert_eq!(settings.flush_multiplier, 1.5);
        // With as many extruders the table is used.
        settings.set("extruder_count", "3").unwrap();
        let matrix = settings.flush_matrix().unwrap();
        assert_eq!(matrix[2], [694.5, 730.5, 0.0]);

        // A table that does not fit the extruders is left out.
        let mut two = Settings::default();
        two.set("extruder_count", "2").unwrap();
        let import = import_orca(project, &mut two).unwrap();
        assert_eq!(import.skipped.len(), 1);
        assert!(
            import.skipped[0].1.contains("extruder_count"),
            "{:?}",
            import.skipped
        );
        assert_eq!(two.flush_volumes, "");
        let odd = r#"{ "flush_volumes_matrix": ["0", "1", "2"] }"#;
        let import = import_orca(odd, &mut two).unwrap();
        assert_eq!(import.skipped[0].1, "not a square table of numbers");
    }

    #[test]
    fn a_project_sets_the_number_of_filaments() {
        let json = r##"{
            "filament_colour": ["#000000", "#FFFFFF", "#FF0000"],
            "flush_volumes_matrix": ["0","1","2","3","0","4","5","6","0"]
        }"##;
        let mut settings = Settings::default();
        let import = import_orca(json, &mut settings).unwrap();
        assert_eq!(settings.extruder_count, 3);
        assert_eq!(settings.flush_volumes, "0,1,2;3,0,4;5,6,0");
        assert!(import.skipped.is_empty(), "{:?}", import.skipped);
        // A filament profile names one colour.
        let mut settings = Settings::default();
        settings.set("extruder_count", "4").unwrap();
        import_orca(r##"{ "filament_colour": ["#000000"] }"##, &mut settings).unwrap();
        assert_eq!(settings.extruder_count, 4);
    }

    #[test]
    fn the_order_of_tool_changes_comes_from_projects() {
        let settings = Settings::default();
        let json = r#"{ "toolchange_ordering": "cyclic",
            "toolchange_cyclic_order": "3, 1,2", "toolchange_cyclic_first_layer": "1",
            "first_layer_print_sequence": ["2", "1"] }"#;
        assert_eq!(
            orca_plate_values(json, 0, &settings),
            [
                ("toolchange_ordering", "cyclic".to_string()),
                ("toolchange_cyclic_order", "3,1,2".to_string()),
                ("toolchange_cyclic_first_layer", "true".to_string()),
                ("first_layer_print_sequence", "2,1".to_string()),
            ]
        );
        // Bambu Studio's placeholder for no sequence.
        let tower = r#"{ "wipe_tower_filament": "2" }"#;
        assert_eq!(
            orca_plate_values(tower, 0, &settings),
            [("prime_tower_extruder", "2".to_string())]
        );
        let none = r#"{ "first_layer_print_sequence": ["0"], "wipe_tower_filament": "0" }"#;
        assert!(orca_plate_values(none, 0, &settings).is_empty());
    }

    #[test]
    fn the_wall_of_the_prime_tower_comes_from_projects() {
        let settings = Settings::default();
        // Bambu Studio's names.
        let json = r#"{ "prime_tower_rib_wall": "1", "prime_tower_rib_width": "8",
            "prime_tower_extra_rib_length": "0", "prime_tower_fillet_wall": "0" }"#;
        assert_eq!(
            orca_plate_values(json, 0, &settings),
            [
                ("prime_tower_wall", "rib".to_string()),
                ("prime_tower_rib_width", "8".to_string()),
                ("prime_tower_extra_rib_length", "0".to_string()),
                ("prime_tower_fillet_wall", "false".to_string()),
            ]
        );
        // Orca Slicer's, and the position is that of the corner the tower
        // is turned about.
        let json = r#"{ "wipe_tower_wall_type": "cone", "wipe_tower_cone_angle": "20",
            "wipe_tower_rotation_angle": "90", "prime_tower_width": "30",
            "wipe_tower_x": "100", "wipe_tower_y": "100" }"#;
        let values = orca_plate_values(json, 0, &settings);
        let value = |key| {
            let found = values.iter().find(|(k, _)| *k == key);
            found.map(|(_, v)| v.as_str())
        };
        assert_eq!(value("prime_tower_wall"), Some("cone"));
        assert_eq!(value("prime_tower_cone_angle"), Some("20"));
        assert_eq!(value("prime_tower_rotation_angle"), Some("90"));
        assert_eq!(value("prime_tower_x"), Some("85"));
        assert_eq!(value("prime_tower_y"), Some("115"));
    }

    #[test]
    fn the_prime_tower_comes_from_projects() {
        let json = r#"{ "enable_prime_tower": "1", "prime_tower_width": "35",
            "wipe_tower_x": ["165", "40"], "wipe_tower_y": ["200.5", "210"] }"#;
        let mut settings = Settings::default();
        // Not from a profile, which the same keys may come from.
        import_orca(json, &mut settings).unwrap();
        assert_eq!(settings, Settings::default());
        assert_eq!(
            orca_plate_values(json, 1, &settings),
            [
                ("prime_tower_width", "35".to_string()),
                ("prime_tower_x", "57.5".to_string()),
                ("prime_tower_y", "227.5".to_string())
            ]
        );
        // A plate the lists do not reach takes the first entry.
        assert_eq!(orca_plate_values(json, 7, &settings)[1].1, "182.5");
        assert!(orca_plate_values("[", 0, &settings).is_empty());

        let off = r#"{ "enable_prime_tower": "0", "prime_tower_width": "35" }"#;
        assert_eq!(
            orca_plate_values(off, 0, &settings),
            [("prime_tower_width", "0".to_string())]
        );
    }

    #[test]
    fn printing_by_object_needs_the_clearances_of_the_head() {
        let json = r#"{ "print_sequence": "by layer",
            "extruder_clearance_max_radius": "68",
            "extruder_clearance_height_to_rod": "34",
            "extruder_clearance_height_to_lid": "90" }"#;
        assert_eq!(orca_sequence_values(json, None), Some(Vec::new()));
        let values = orca_sequence_values(json, Some("by object")).unwrap();
        assert_eq!(values[3], ("lid_height", "90".to_string()));
        assert_eq!(values[0], ("sequential_print", "true".to_string()));
        assert_eq!(values[1].1, "68");
        assert_eq!(values[2].1, "34");
        assert_eq!(orca_sequence_values("{}", Some("by object")), None);
    }

    #[test]
    fn filaments_that_differ_keep_their_temperatures() {
        let json = r##"{
            "filament_colour": ["#000000", "#FFFFFF"],
            "curr_bed_type": "Textured PEI Plate",
            "nozzle_temperature": ["255", "220"],
            "nozzle_temperature_initial_layer": ["255", "255"],
            "textured_plate_temp": ["70", "55"],
            "textured_plate_temp_initial_layer": ["70"],
            "hot_plate_temp": ["80", "55"],
            "filament_flow_ratio": ["0.95", "0.98"]
        }"##;
        assert_eq!(
            orca_filament_values(json),
            [
                ("filament_nozzle_temp", "255,220".to_string()),
                ("filament_bed_temp", "70,55".to_string()),
                ("filament_flow_ratio", "0.95,0.98".to_string())
            ]
        );
        assert!(orca_filament_values("{}").is_empty());
    }

    #[test]
    fn filament_colours_and_types_come_from_projects() {
        // As Bambu Studio stores them, one per filament, some with opacity.
        let project = r##"{
            "filament_colour": ["#000000", "#0000FF", "#FF0000FE", "#161616"],
            "filament_type": ["PLA", "PETG", "PLA", "PETG"],
            "default_filament_colour": ["#000000", "", "", ""]
        }"##;
        let mut settings = Settings::default();
        let import = import_orca(project, &mut settings).unwrap();
        assert!(import.skipped.is_empty(), "{:?}", import.skipped);
        assert_eq!(settings.filament_colours, "#000000,#0000FF,#FF0000,#161616");
        assert_eq!(settings.filament_type, "PLA,PETG,PLA,PETG");
        assert_eq!(settings.filament_colours().unwrap()[2], [0xFF, 0, 0]);
        // With as many extruders they are used.
        settings.set("extruder_count", "4").unwrap();

        // Fewer slots than filaments: the project's number takes their place.
        let mut two = Settings::default();
        two.set("extruder_count", "2").unwrap();
        let import = import_orca(project, &mut two).unwrap();
        assert!(import.skipped.is_empty(), "{:?}", import.skipped);
        assert_eq!(two.extruder_count, 4);
        assert_eq!(two.filament_colours, settings.filament_colours);

        // A filament profile names one type and is taken as well.
        let filament = r#"{ "filament_type": ["PETG"], "filament_colour": ["oops"] }"#;
        let import = import_orca(filament, &mut two).unwrap();
        assert_eq!(two.filament_type, "PETG");
        assert_eq!(import.skipped.len(), 1);
        assert_eq!(import.skipped[0].0, "filament_colour");
    }

    #[test]
    fn broken_files_give_errors() {
        let mut settings = Settings::default();
        assert!(import_orca("not json", &mut settings).is_err());
        assert!(import_orca("[1, 2]", &mut settings).is_err());
        assert_eq!(settings, Settings::default());
    }

    #[test]
    fn a_column_per_nozzle_variant_is_cut_to_one_per_filament() {
        let json = r##"{
            "filament_colour": ["#111111", "#222222"],
            "filament_self_index": ["1", "2", "2"],
            "nozzle_temperature": ["255", "220", "230"],
            "filament_max_volumetric_speed": ["12", "16", "24"]
        }"##;
        let mut settings = Settings::default();
        import_orca(json, &mut settings).unwrap();
        assert_eq!(settings.filament_max_volumetric_speed, "12,16");
        let values = orca_filament_values(json);
        assert_eq!(values, [("filament_nozzle_temp", "255,220".to_string())]);
    }

    #[test]
    fn a_project_gives_the_cooling_of_its_filaments() {
        let json = r##"{
            "filament_colour": ["#111111", "#222222"],
            "fan_max_speed": ["90", "100"],
            "close_fan_the_first_x_layers": ["3", "1"],
            "overhang_fan_speed": ["100", "100"],
            "slow_down_layer_time": ["12", "6"]
        }"##;
        assert_eq!(
            orca_filament_values(json),
            [
                ("filament_fan_speed", "90,100".to_string()),
                ("filament_fan_off_layers", "3,1".to_string()),
                ("overhang_fan_speed", "100".to_string()),
                ("filament_min_layer_time", "12,6".to_string()),
            ]
        );
    }

    #[test]
    fn the_column_of_the_nozzle_in_use_and_the_cooling_switches_count() {
        let json = r##"{
            "filament_colour": ["#111111", "#222222"],
            "extruder_type": ["Direct Drive"],
            "nozzle_volume_type": ["High Flow"],
            "filament_self_index": ["1", "1", "2"],
            "filament_extruder_variant": [
                "Direct Drive Standard", "Direct Drive High Flow", "Direct Drive Standard"
            ],
            "nozzle_temperature": ["220", "230", "210"],
            "fan_max_speed": ["90", "100"],
            "overhang_fan_speed": ["100", "100"],
            "enable_overhang_bridge_fan": ["0", "1"],
            "slow_down_layer_time": ["12", "6"],
            "slow_down_for_layer_cooling": ["1", "0"],
            "slow_down_min_speed": ["20", "20", "20"]
        }"##;
        assert_eq!(
            orca_filament_values(json),
            [
                ("filament_nozzle_temp", "230,210".to_string()),
                ("filament_fan_speed", "90,100".to_string()),
                ("min_print_speed", "20".to_string()),
                ("filament_overhang_fan_speed", "90,100".to_string()),
                ("filament_min_layer_time", "12,0".to_string()),
            ]
        );
    }

    #[test]
    fn a_project_gives_retraction_and_pressure_advance_of_its_filaments() {
        let json = r##"{
            "filament_colour": ["#111111", "#222222"],
            "retraction_length": ["0.8"],
            "filament_retraction_length": ["nil", "0.5"],
            "enable_pressure_advance": ["0", "1"],
            "pressure_advance": ["0.02", "0.025"]
        }"##;
        assert_eq!(
            orca_filament_values(json),
            [
                ("filament_retraction_length", "0.8,0.5".to_string()),
                ("filament_pressure_advance", "0,0.025".to_string()),
            ]
        );
    }
}
