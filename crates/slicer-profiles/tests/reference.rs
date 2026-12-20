//! Keeps `docs/settings.md` in step with the code. The descriptions come
//! from the doc comments of `Settings`, defaults and limits from the values.
//! After changing a setting, rewrite the file with
//! `UPDATE_GOLDEN=1 cargo test -p slicer-profiles --test reference`.
#![allow(clippy::unwrap_used, missing_docs)]

use std::path::Path;

use slicer_profiles::Settings;

/// Name, doc comment and unit of every field of `Settings`, in source
/// order.
fn described_fields() -> Vec<(String, String, &'static str)> {
    slicer_profiles::SETTINGS_INFO
        .iter()
        .map(|info| {
            (
                info.key.to_string(),
                info.description.to_string(),
                info.unit,
            )
        })
        .collect()
}

#[test]
fn settings_reference_is_current() {
    let defaults = Settings::default();
    let values = defaults.placeholder_values();
    let limits = defaults.limits();
    let fields = described_fields();
    for key in values.keys() {
        assert!(
            fields.iter().any(|(name, ..)| name == key),
            "'{key}' was not found in the source"
        );
    }

    let mut text = String::from(
        "# Settings\n\nGenerated from the code by `cargo test -p slicer-profiles --test reference`; do not edit by hand.\n\nNumbers are in the unit of the Unit column (empty for counts and factors). A settings file is TOML and only needs the keys it changes. Limits marked with * depend on other settings; the values shown hold for the defaults.\n\n| Key | Default | Unit | Allowed | Meaning |\n|---|---|---|---|---|\n",
    );
    for (name, description, unit) in &fields {
        assert!(!description.is_empty(), "'{name}' has no description");
        let default = values
            .get(name)
            .map_or("see `default-config`", String::as_str);
        let allowed = match limits.iter().find(|(key, ..)| key == name) {
            Some(&(_, _, min, max)) => {
                // A limit that moves when the nozzle or the layers change.
                let other = Settings {
                    nozzle_diameter: 0.8,
                    layer_height: 0.3,
                    first_layer_height: 0.3,
                    adaptive_layers: true,
                    max_layer_height: 0.5,
                    extruder_count: 2,
                    ..Settings::default()
                };
                let moved = other
                    .limits()
                    .iter()
                    .any(|&(key, _, a, b)| key == name && (a, b) != (min, max));
                format!("{min} to {max}{}", if moved { " *" } else { "" })
            }
            None => match name.as_str() {
                "technology" => "`fdm`".to_string(),
                "flavor" => "`marlin`, `klipper`".to_string(),
                "dialect" => "`standard`, `marlin2`, `reprapfirmware`, `repetier`".to_string(),
                "printer_preset" => "any text, empty for none".to_string(),
                "infill_pattern" => {
                    "`rectilinear`, `grid`, `triangles`, `gyroid`, `honeycomb`, `cubic`, `concentric`, `lightning`, `alignedrectilinear`, `crosshatch`, `trihexagon`, `hilbertcurve`, `3dhoneycomb`"
                        .to_string()
                }
                "top_surface_pattern" | "bottom_surface_pattern" | "internal_solid_pattern" => {
                    "`rectilinear`, `monotonic`, `concentric`, `hilbertcurve`".to_string()
                }
                "wall_order" => "`inner_outer`, `outer_inner`".to_string(),
                "wall_generator" => "`classic`, `arachne`".to_string(),
                "seam_position" => "`rear`, `corner`, `nearest`, `random`, `aligned`".to_string(),
                "seam_slope_type" => "`none`, `external`, `all`".to_string(),
                "support_style" => "`normal`, `tree`, `organic`".to_string(),
                "brim_type" => "`outer`, `inner`, `outer_and_inner`, `ears`".to_string(),
                "support_interface_pattern" => "`lines`, `concentric`, `grid`".to_string(),
                "support_pattern" => "`lines`, `grid`, `hollow`".to_string(),
                "z_hop_type" => "`normal`, `slope`, `spiral`".to_string(),
                "ironing_type" => "`top`, `all`".to_string(),
                "prime_tower_wall" => "`rectangle`, `rib`, `cone`".to_string(),
                "toolchange_ordering" => "`default`, `cyclic`".to_string(),
                "toolchange_cyclic_order" | "first_layer_print_sequence" => {
                    "extruders like `3,1,2`, empty for none".to_string()
                }
                "extrusion_mode" => "`relative`, `absolute`".to_string(),
                "nozzle_type" => "`none`, `stainless_steel`, `hardened_steel`".to_string(),
                "bed_type" => {
                    "`none`, `cool_plate`, `eng_plate`, `hot_plate`, `textured_plate`".to_string()
                }
                "printer_model" => "any text, empty for none".to_string(),
                "fan_off_layers" => "0 or more".to_string(),
                "supports"
                | "adaptive_layers"
                | "bed_round"
                | "infill_connect"
                | "spiral_vase"
                | "ironing"
                | "avoid_crossing_walls"
                | "fuzzy_skin"
                | "only_one_wall_top"
                | "alternate_extra_wall"
                | "ensure_vertical_shell_thickness"
                | "extra_perimeters_on_overhangs"
                | "thick_bridges"
                | "extrusion_rate_smoothing_external_perimeter_only"
                | "seam_slope_inner_walls"
                | "seam_slope_entire_loop"
                | "seam_slope_conditional"
                | "infill_combination"
                | "arc_fitting"
                | "emit_machine_limits"
                | "label_objects"
                | "sequential_print"
                | "arrange_outlines"
                | "arrange_rotation"
                | "arrange_nonconvex"
                | "flush_from_colours"
                | "flush_into_support"
                | "flush_into_infill"
                | "flush_into_objects"
                | "single_extruder_multi_material"
                | "ooze_prevention"
                | "prime_tower_fillet_wall"
                | "interlocking_beam"
                | "toolchange_cyclic_first_layer"
                | "support_soluble"
                | "support_on_build_plate_only"
                | "firmware_retraction"
                | "wipe_on_loops"
                | "wipe_before_external_loop"
                | "staggered_inner_seams"
                | "support_remove_small_overhangs"
                | "support_ironing"
                | "independent_support_layer_height"
                | "retract_on_layer_change"
                | "draft_shield" =>"`true`, `false`".to_string(),
                "thumbnails" => "sizes like `48x48,300x300`, empty for none".to_string(),
                "seam_points" => {
                    "points like `110,140;150,90`, X and Y from -10000 to 10000, empty for none"
                        .to_string()
                }
                "filament_colours" => {
                    "colours like `#FF8000,#202020`, one per extruder, empty for none".to_string()
                }
                "filament_type" => "kinds like `PLA,PETG`, one per extruder, empty for none".to_string(),
                "filament_max_volumetric_speed" | "filament_max_external_volumetric_speed" => {
                    "numbers from 0 to 1000 like `15,8`, one per extruder, empty for none".to_string()
                }
                "filament_nozzle_temp" | "filament_nozzle_temp_first_layer" => {
                    "numbers from 0 to 500 like `255,220`, one per extruder, empty for none"
                        .to_string()
                }
                "filament_bed_temp" | "filament_bed_temp_first_layer" => {
                    "numbers from 0 to 200 like `70,55`, one per extruder, empty for none"
                        .to_string()
                }
                "filament_flow_ratio" => {
                    "numbers from 0.5 to 2 like `0.95,0.98`, one per extruder, empty for none"
                        .to_string()
                }
                "filament_fan_speed" | "filament_overhang_fan_speed" => {
                    "numbers from 0 to 100 like `90,100`, one per extruder, empty for none"
                        .to_string()
                }
                "filament_fan_off_layers" => {
                    "numbers from 0 to 1000 like `3,1`, one per extruder, empty for none"
                        .to_string()
                }
                "filament_min_layer_time" => {
                    "numbers from 0 to 600 like `12,6`, one per extruder, empty for none"
                        .to_string()
                }
                "filament_pressure_advance" => {
                    "numbers from 0 to 2 like `0,0.025`, one per extruder, empty for none"
                        .to_string()
                }
                "filament_retraction_length" => {
                    "numbers from 0 to 20 like `0.8,0.5`, one per extruder, empty for none"
                        .to_string()
                }
                "filament_densities" => {
                    "numbers from 0.1 to 20 like `1.24,1.27`, one per extruder, empty for none"
                        .to_string()
                }
                "flush_volumes" => {
                    "`extruder_count`² numbers of at least 0 in mm³, empty for none".to_string()
                }
                "bed_exclude_area" => {
                    "corners like `0x0,18x0,18x28,0x28`, empty for none".to_string()
                }
                "extruder_offsets" => {
                    "positions like `0x0,0x25`, one per extruder, empty for none".to_string()
                }
                "pause_heights" | "colour_change_heights" => {
                    "heights from 0 to 2000 like `5.2,12`, empty for none".to_string()
                }
                "extruder_changes" => {
                    "`height:extruder` pairs like `0.4:2,3:1`, heights from 0 to 2000, extruders from 1 to 16, empty for none"
                        .to_string()
                }
                "start_gcode"
                | "end_gcode"
                | "toolchange_gcode"
                | "filament_start_gcode"
                | "filament_end_gcode"
                | "change_extrusion_role_gcode"
                | "printing_by_object_gcode"
                | "file_start_gcode"
                | "filename_format"
                | "before_layer_change_gcode"
                | "layer_change_gcode"
                | "timelapse_gcode"
                | "pause_gcode"
                | "colour_change_gcode" => {
                    "text with `{key}` placeholders".to_string()
                }
                other => panic!("'{other}' has neither limits nor a description of its values"),
            },
        };
        text.push_str(&format!(
            "| `{name}` | {default} | {unit} | {allowed} | {description} |\n"
        ));
    }

    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/settings.md");
    if std::env::var_os("UPDATE_GOLDEN").is_some() {
        std::fs::write(&path, &text).unwrap();
    }
    let current = std::fs::read_to_string(&path)
        .unwrap_or_default()
        .replace("\r\n", "\n");
    assert_eq!(
        text, current,
        "docs/settings.md is out of date; see the comment in this file"
    );
}
