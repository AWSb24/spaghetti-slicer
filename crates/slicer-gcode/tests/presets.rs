//! A small print for every printer preset of Bambu Studio and Orca Slicer:
//! its settings, all its custom G-code filled in, with one filament and with
//! two. What this cannot tell is whether a printer does the right thing with
//! the result.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeMap;
use std::io::Read as _;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use slicer_core::Mesh;
use slicer_printers::{Printer, index, vendor};
use slicer_profiles::Settings;

/// Whether `line` still holds a piece of the template language.
fn unfilled(line: &str) -> bool {
    let code = line.split(';').next().unwrap_or_default().trim();
    let word = code.split_whitespace().next().unwrap_or_default();
    // Messages for the screen are free text.
    !matches!(word, "M117" | "M118" | "RESPOND") && code.contains(['{', '}', '[', ']'])
}

fn print(settings: &Settings, filaments: u32) -> Result<String, String> {
    let mut settings = settings.clone();
    settings.label_objects = false;
    settings.extruder_count = settings.extruder_count.max(filaments);
    let (x, y) = (settings.bed_size_x, settings.bed_size_y);
    let mut cube = Mesh::cuboid(10.0, 10.0, 1.6);
    cube.translate([x / 2.0 - 5.0, y / 2.0 - 5.0, 0.0]);
    let mut toolpaths = slicer_fdm::generate(&cube, &settings).map_err(|e| e.to_string())?;
    // The second filament prints every other layer.
    if filaments > 1 {
        for layer in toolpaths.layers.iter_mut().skip(1).step_by(2) {
            for path in &mut layer.paths {
                path.extruder = 1;
            }
        }
    }
    let gcode = slicer_gcode::write_gcode(&toolpaths, &settings)
        .map_err(|e| e.to_string())?
        .gcode;
    if let Some(line) = gcode.lines().find(|line| unfilled(line)) {
        return Err(format!("not filled in: {line}"));
    }
    Ok(gcode)
}

/// The `.gcode.3mf` of a Bambu Lab printer names its preset.
fn container(printer: &Printer, settings: &Settings, gcode: &str) -> Result<(), String> {
    let info = slicer_formats::PrintInfo {
        nozzle_diameter: settings.nozzle_diameter,
        machine: slicer_gcode::machine(settings),
        ..slicer_formats::PrintInfo::default()
    };
    let bytes = slicer_formats::write_gcode_3mf(gcode, &info).map_err(|e| e.to_string())?;
    let mut archive =
        zip::ZipArchive::new(std::io::Cursor::new(bytes)).map_err(|e| e.to_string())?;
    let mut text = String::new();
    archive
        .by_name("Metadata/project_settings.config")
        .map_err(|e| e.to_string())?
        .read_to_string(&mut text)
        .map_err(|e| e.to_string())?;
    let wanted = format!("\"printer_settings_id\": \"{}\"", printer.name);
    if text.contains(&wanted) {
        Ok(())
    } else {
        Err("the container does not name the preset".to_owned())
    }
}

/// With nothing but the writer's own G-code, every point of a small cube in
/// the middle of the bed lies around that middle, in the coordinates of the
/// printer, arcs included.
fn in_place(settings: &Settings, filaments: u32) -> Result<(), String> {
    let mut settings = settings.clone();
    for gcode in [
        &mut settings.start_gcode,
        &mut settings.end_gcode,
        &mut settings.toolchange_gcode,
        &mut settings.before_layer_change_gcode,
        &mut settings.layer_change_gcode,
        &mut settings.timelapse_gcode,
        &mut settings.filament_start_gcode,
        &mut settings.filament_end_gcode,
        &mut settings.change_extrusion_role_gcode,
    ] {
        gcode.clear();
    }
    settings.arc_fitting = true;
    // The tower stands elsewhere.
    settings.prime_tower_width = 0.0;
    let gcode = print(&settings, filaments)?;
    let offsets = settings.extruder_offset_list().map_err(|e| e.to_string())?;
    for axis in 0..2 {
        let (origin, size) = match axis {
            0 => (settings.bed_origin_x, settings.bed_size_x),
            _ => (settings.bed_origin_y, settings.bed_size_y),
        };
        let shifts = offsets.iter().map(|o| if axis == 0 { o.0 } else { o.1 });
        let (least, most) = shifts.fold((0.0_f64, 0.0_f64), |(a, b), o| (a.min(o), b.max(o)));
        let middle = origin + size / 2.0;
        // The cube is 5 mm to each side, its skirt further with wide lines.
        let around = settings.brim_width + settings.skirt_distance;
        let reach = 20.0 + 8.0 * settings.nozzle_diameter + around;
        let range = middle - most - reach..=middle - least + reach;
        let letter = if axis == 0 { 'X' } else { 'Y' };
        for line in gcode.lines() {
            let code = line.split(';').next().unwrap_or_default();
            if !["G0 ", "G1 ", "G2 ", "G3 "]
                .iter()
                .any(|g| code.starts_with(g))
            {
                continue;
            }
            let value = (code.split_whitespace())
                .find_map(|word| word.strip_prefix(letter)?.parse::<f64>().ok());
            if value.is_some_and(|v| !range.contains(&v)) {
                return Err(format!("off its place: {line}"));
            }
        }
    }
    Ok(())
}

fn check(printer: &Printer) -> Result<(), String> {
    let settings = printer.settings().map_err(|e| e.to_string())?;
    let gcode = print(&settings, 1).map_err(|e| format!("one filament: {e}"))?;
    print(&settings, 2).map_err(|e| format!("two filaments: {e}"))?;
    for filaments in [1, 2] {
        in_place(&settings, filaments).map_err(|e| format!("{filaments} filaments: {e}"))?;
    }
    let flavor = printer.text("gcode_flavor").unwrap_or("marlin");
    let header = format!("; flavor: {flavor}");
    if !gcode.lines().any(|line| line == header) {
        return Err(format!("not written for {flavor}"));
    }
    if printer.vendor == "BBL" {
        container(printer, &settings, &gcode)?;
    }
    Ok(())
}

/// A Bambu Studio project brings newer G-code than the preset, which asks
/// for process values by name: one that differs from the preset is still a
/// number to it, not a list.
#[test]
fn a_changed_process_value_is_one_number_to_the_templates() {
    let mut settings = slicer_printers::printer("Bambu Lab X1 Carbon 0.4 nozzle")
        .unwrap()
        .settings()
        .unwrap();
    settings.outer_wall_acceleration = 2000.0;
    // As the start G-code of Bambu Studio has it: a condition on the value.
    settings.start_gcode =
        "{if outer_wall_acceleration > 0}\nM204 S[outer_wall_acceleration]\n{endif}\n".to_owned();
    let gcode = print(&settings, 1).unwrap();
    assert!(gcode.contains("M204 S2000\n"));
}

#[test]
fn every_printer_gets_its_gcode() {
    // `PRESETS=name` checks the presets with that in their names alone.
    let only = std::env::var("PRESETS").unwrap_or_default();
    let vendors: std::collections::BTreeSet<&str> =
        index().printers.iter().map(|e| e.0.as_str()).collect();
    let printers: Vec<Printer> = (vendors.iter())
        .flat_map(|name| vendor(name))
        .filter(|p| p.name.contains(&only))
        .collect();
    let next = AtomicUsize::new(0);
    let wrong: Mutex<BTreeMap<String, Vec<String>>> = Mutex::default();
    let threads = std::thread::available_parallelism().map_or(1, usize::from);
    std::thread::scope(|scope| {
        for _ in 0..threads {
            scope.spawn(|| {
                while let Some(printer) = printers.get(next.fetch_add(1, Ordering::Relaxed)) {
                    if let Err(error) = check(printer) {
                        let mut wrong = wrong.lock().expect("no test thread panics holding it");
                        wrong.entry(error).or_default().push(printer.name.clone());
                    }
                }
            });
        }
    });
    let wrong = wrong.into_inner().unwrap();
    let count: usize = wrong.values().map(Vec::len).sum();
    let report: Vec<String> = wrong
        .iter()
        .map(|(error, names)| format!("{} x {error} (such as {})", names.len(), names[0]))
        .collect();
    assert!(
        wrong.is_empty(),
        "{count} of {} presets:\n{}",
        printers.len(),
        report.join("\n")
    );
}
