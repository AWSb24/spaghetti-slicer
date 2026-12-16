//! A printer preset as settings of the slicer.

use slicer_profiles::catalog::printer_by_id;
use slicer_profiles::orca::import_orca;
use slicer_profiles::{Dialect, ExtrusionMode, Flavor, NozzleType, Settings, SettingsError};

use crate::Printer;

/// The points of a setting such as `printable_area`, written as `XxY`.
fn points(printer: &Printer, key: &str) -> Vec<(f64, f64)> {
    let Some(value) = printer.config.get(key) else {
        return Vec::new();
    };
    let values = match value {
        serde_json::Value::Array(values) => values.iter().filter_map(|v| v.as_str()).collect(),
        value => value.as_str().into_iter().collect::<Vec<_>>(),
    };
    values
        .iter()
        .flat_map(|text| text.split(','))
        .filter_map(|point| {
            let (x, y) = point.trim().split_once('x')?;
            Some((x.parse().ok()?, y.parse().ok()?))
        })
        .collect()
}

/// Whether the points span an area, not all of them on one line.
fn has_area(points: &[(f64, f64)]) -> bool {
    let Some(&(x, y)) = points.first() else {
        return false;
    };
    points.iter().any(|a| {
        (points.iter()).any(|b| ((a.0 - x) * (b.1 - y) - (a.1 - y) * (b.0 - x)).abs() > 1e-9)
    })
}

impl Printer {
    /// The settings to slice for this printer with its default process and
    /// filament: ours where Orca's and Bambu Studio's have a counterpart, and
    /// the custom G-code of the preset.
    pub fn settings(&self) -> Result<Settings, SettingsError> {
        let mut settings = Settings::default();
        let json = serde_json::to_string(&self.config)
            .map_err(|error| SettingsError::Parse(error.to_string()))?;
        import_orca(&json, &mut settings)?;

        settings.printer_preset = self.name.clone();
        settings.printer_model = self.model.clone();
        // Orca writes relative extrusion unless a printer says otherwise.
        settings.extrusion_mode = match self.text("use_relative_e_distances") {
            Some("0") => ExtrusionMode::Absolute,
            _ => ExtrusionMode::Relative,
        };
        (settings.flavor, settings.dialect) = match self.text("gcode_flavor") {
            Some("klipper") => (Flavor::Klipper, Dialect::Standard),
            Some("marlin2") => (Flavor::Marlin, Dialect::Marlin2),
            Some("reprapfirmware") => (Flavor::Marlin, Dialect::RepRapFirmware),
            Some("repetier") => (Flavor::Marlin, Dialect::Repetier),
            _ => (Flavor::Marlin, Dialect::Standard),
        };
        // The limits are written in Marlin's commands.
        if matches!(
            settings.dialect,
            Dialect::RepRapFirmware | Dialect::Repetier
        ) {
            settings.emit_machine_limits = false;
        }
        settings.nozzle_type = match self.text("nozzle_type") {
            Some("hardened_steel") => NozzleType::HardenedSteel,
            Some("stainless_steel") => NozzleType::StainlessSteel,
            _ => NozzleType::None,
        };
        // Bambu Lab's presets leave out what nozzle the printer comes with;
        // our own list of printers knows it for the models it holds.
        if self.vendor == "BBL" && settings.nozzle_type == NozzleType::None {
            let id = format!("{}-0.4", self.model.to_lowercase().replace(' ', "-"));
            if let Some((known, nozzle)) = printer_by_id(&id) {
                settings.nozzle_type = known.settings(nozzle).nozzle_type;
            }
        }

        // The bed: the box around its outline, and where G-code counts from.
        let area = points(self, "printable_area");
        if area.len() > 2 {
            let min =
                |axis: fn(&(f64, f64)) -> f64| area.iter().map(axis).fold(f64::INFINITY, f64::min);
            let max = |axis: fn(&(f64, f64)) -> f64| {
                area.iter().map(axis).fold(f64::NEG_INFINITY, f64::max)
            };
            let (x, y) = (min(|p| p.0), min(|p| p.1));
            settings.bed_origin_x = x;
            settings.bed_origin_y = y;
            settings.bed_size_x = max(|p| p.0) - x;
            settings.bed_size_y = max(|p| p.1) - y;
            // A circle is given as many corners at one distance from its
            // middle.
            let middle = (x + settings.bed_size_x / 2.0, y + settings.bed_size_y / 2.0);
            let radius = settings.bed_size_x / 2.0;
            settings.bed_round = area.len() > 8
                && area
                    .iter()
                    .all(|p| ((p.0 - middle.0).hypot(p.1 - middle.1) - radius).abs() < 1.0);
        }

        // Most printers name the single point `0x0`: an outline without area.
        if !has_area(&settings.bed_exclude_points()?) {
            settings.bed_exclude_area.clear();
        }

        // Several nozzles are several extruders; the filaments of a changer
        // on one nozzle are up to the print.
        let nozzles = match self.config.get("nozzle_diameter") {
            Some(serde_json::Value::Array(values)) => values.len(),
            _ => 1,
        };
        settings.extruder_count = u32::try_from(nozzles).unwrap_or(1).clamp(1, 16);
        let offsets = points(self, "extruder_offset");
        if offsets.iter().any(|&(x, y)| x != 0.0 || y != 0.0) {
            settings.extruder_offsets = offsets
                .iter()
                .map(|(x, y)| format!("{x}x{y}"))
                .collect::<Vec<_>>()
                .join(",");
        }

        // On a small bed the usual place of the prime tower is off the bed.
        let width = settings.prime_tower_width;
        settings.prime_tower_x = (settings.prime_tower_x).min(settings.bed_size_x - width);
        settings.prime_tower_y = (settings.prime_tower_y).min(settings.bed_size_y - width);
        // On a round bed beside the middle, well inside the circle.
        if settings.bed_round {
            let middle = settings.bed_size_x / 2.0;
            settings.prime_tower_x = middle * 1.5;
            settings.prime_tower_y = middle;
        }

        for (target, key) in [
            (&mut settings.start_gcode, "machine_start_gcode"),
            (&mut settings.end_gcode, "machine_end_gcode"),
            (&mut settings.toolchange_gcode, "change_filament_gcode"),
            (
                &mut settings.before_layer_change_gcode,
                "before_layer_change_gcode",
            ),
            (&mut settings.layer_change_gcode, "layer_change_gcode"),
            (&mut settings.timelapse_gcode, "time_lapse_gcode"),
            (&mut settings.pause_gcode, "machine_pause_gcode"),
            (&mut settings.filament_start_gcode, "filament_start_gcode"),
            (&mut settings.filament_end_gcode, "filament_end_gcode"),
            (
                &mut settings.printing_by_object_gcode,
                "printing_by_object_gcode",
            ),
            (
                &mut settings.change_extrusion_role_gcode,
                "change_extrusion_role_gcode",
            ),
        ] {
            *target = self.text(key).unwrap_or_default().to_owned();
        }
        settings.validate()?;
        Ok(settings)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use crate::{index, vendor};

    #[test]
    fn excluded_areas_come_with_the_preset() {
        let x1c = crate::printer("Bambu Lab X1 Carbon 0.4 nozzle").unwrap();
        let settings = x1c.settings().unwrap();
        assert_eq!(settings.bed_exclude_area, "0x0,18x0,18x28,0x28");
        // A printer that names the single point `0x0` has none.
        let a1 = crate::printer("Bambu Lab A1 0.4 nozzle").unwrap();
        assert_eq!(a1.settings().unwrap().bed_exclude_area, "");
    }

    #[test]
    fn every_printer_gives_valid_settings() {
        let vendors: std::collections::BTreeSet<&str> =
            index().printers.iter().map(|e| e.0.as_str()).collect();
        let mut wrong = Vec::new();
        let mut round = 0;
        for name in vendors {
            for printer in vendor(name) {
                match printer.settings() {
                    Ok(s) => {
                        assert!(s.bed_size_x >= 50.0, "{}: {}", printer.name, s.bed_size_x);
                        if s.bed_round {
                            let radius = s.bed_size_x / 2.0;
                            let tower = (s.prime_tower_x - radius).hypot(s.prime_tower_y - radius);
                            assert!(tower + s.prime_tower_width < radius, "{}", printer.name);
                            round += 1;
                        }
                    }
                    Err(error) => wrong.push(format!("{}: {error}", printer.name)),
                }
            }
        }
        assert!(
            wrong.is_empty(),
            "{} printers: {:#?}",
            wrong.len(),
            &wrong[..wrong.len().min(20)]
        );
        assert!(round > 30, "{round}");
    }
}
