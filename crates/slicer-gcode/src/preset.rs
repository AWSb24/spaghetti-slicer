//! The custom G-code of a printer preset of Bambu Studio or Orca Slicer
//! (`Settings::printer_preset`), filled in as those programs do: their
//! template language, every setting of the preset and the values of the
//! print they give it.
//!
//! What the variables of a print mean was taken from `GCode.cpp` of Bambu
//! Studio and Orca Slicer (AGPL-3.0).

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;

use slicer_core::Point;
use slicer_fdm::{NO_OBJECT, Toolpaths};
use slicer_printers::template::{Context, Template, Value, Variable};
use slicer_printers::{Printer, option_type};
use slicer_profiles::{BedType, Settings};

use crate::GcodeError;

/// Variables by name.
type Variables = BTreeMap<String, Variable>;

/// What the templates of a preset keep from one place of the print to the
/// next.
pub(crate) struct Remembered {
    globals: Variables,
    layer: (usize, f64, f64),
    position: [f64; 3],
    changes: u32,
    mass: (f64, f64),
}

/// A printer preset and the print it is filled in for.
pub(crate) struct Preset {
    printer: Printer,
    /// Values of the print and of the settings that differ from the preset,
    /// which go before those of the preset.
    print: Variables,
    /// Our settings by their names, for names the preset does not know.
    ours: BTreeMap<String, String>,
    /// The `global` variables of the templates.
    globals: RefCell<Variables>,
    /// Number, height and highest point of the layer being written.
    layer: Cell<(usize, f64, f64)>,
    /// Where the nozzle is, as G-code names it.
    position: Cell<[f64; 3]>,
    /// Filament printed so far and on the layer before this one, in grams.
    mass: Cell<(f64, f64)>,
    /// Tool changes written so far.
    changes: Cell<u32>,
    /// Purge volumes in mm³ from every filament to every other one.
    flush: Vec<Vec<f64>>,
    /// Objects along X and Y, for the way of the toolhead to the cutter.
    objects: Vec<[f64; 4]>,
    filament_area: f64,
    /// Density of the filament in g/cm³.
    density: f64,
}

fn float(x: f64) -> Variable {
    Variable::scalar(Value::Float(x))
}

fn int(x: i64) -> Variable {
    Variable::scalar(Value::Int(x))
}

fn flag(x: bool) -> Variable {
    Variable::scalar(Value::Bool(x))
}

fn text(x: &str) -> Variable {
    Variable::scalar(Value::Str(x.to_owned()))
}

fn floats(x: impl IntoIterator<Item = f64>) -> Variable {
    Variable::vector(x.into_iter().map(Value::Float))
}

fn ints(x: impl IntoIterator<Item = i64>) -> Variable {
    Variable::vector(x.into_iter().map(Value::Int))
}

/// A value of ours as a template sees it.
fn typed(value: &str) -> Value {
    match value {
        "true" => Value::Bool(true),
        "false" => Value::Bool(false),
        _ => (value.parse().map(Value::Int))
            .or_else(|_| value.parse().map(Value::Float))
            .unwrap_or_else(|_| Value::Str(value.to_owned())),
    }
}

/// Seconds since 1970; the browser gives no clock to the standard library.
fn seconds_now() -> i64 {
    #[cfg(target_arch = "wasm32")]
    return 0;
    #[cfg(not(target_arch = "wasm32"))]
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(0))
}

/// Year, month, day, hour, minute and second now, in UTC.
fn now() -> [i64; 6] {
    let seconds = seconds_now();
    let (days, rest) = (seconds.div_euclid(86_400), seconds.rem_euclid(86_400));
    // Howard Hinnant's civil_from_days.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    [year, month, day, rest / 3600, rest / 60 % 60, rest % 60]
}

impl Preset {
    /// The preset `settings` names, for printing `toolpaths` starting with
    /// the extruder `initial`; `None` without a preset.
    pub(crate) fn new(
        settings: &Settings,
        toolpaths: &Toolpaths,
        initial: u32,
    ) -> Result<Option<Self>, GcodeError> {
        let name = &settings.printer_preset;
        if name.is_empty() {
            return Ok(None);
        }
        let unknown = || GcodeError::UnknownPrinter { name: name.clone() };
        let mut printer = slicer_printers::printer(name).ok_or_else(unknown)?;
        let base = printer.settings().map_err(|_| unknown())?;
        printer.single_variant();

        let filaments = (settings.extruder_count as usize).max(initial as usize + 1);
        let mut used = vec![false; filaments.max(16)];
        let mut first = [f64::INFINITY, f64::INFINITY];
        let mut last = [f64::NEG_INFINITY, f64::NEG_INFINITY];
        let mut boxes: BTreeMap<u32, [f64; 4]> = BTreeMap::new();
        let first_z = toolpaths.layers.first().map_or(0.0, |layer| layer.z);
        let origin = [settings.bed_origin_x, settings.bed_origin_y];
        for layer in &toolpaths.layers {
            for path in &layer.paths {
                if let Some(used) = used.get_mut(path.extruder as usize)
                    && !path.points.is_empty()
                {
                    *used = true;
                }
                for point in &path.points {
                    let at = [point[0] + origin[0], point[1] + origin[1]];
                    if layer.z <= first_z + 1e-9 {
                        for axis in 0..2 {
                            first[axis] = first[axis].min(at[axis]);
                            last[axis] = last[axis].max(at[axis]);
                        }
                    }
                    if path.object != NO_OBJECT {
                        let b = boxes
                            .entry(path.object)
                            .or_insert([at[0], at[1], at[0], at[1]]);
                        *b = [
                            b[0].min(at[0]),
                            b[1].min(at[1]),
                            b[2].max(at[0]),
                            b[3].max(at[1]),
                        ];
                    }
                }
            }
        }
        if first[0] > last[0] {
            (first, last) = (origin, origin);
        }

        let mut preset = Self {
            flush: settings.flush_matrix().unwrap_or_default(),
            objects: boxes.into_values().collect(),
            filament_area: std::f64::consts::PI * (settings.filament_diameter / 2.0).powi(2),
            density: settings.filament_density.max(0.1),
            ours: settings.placeholder_values(),
            print: Variables::new(),
            globals: RefCell::default(),
            layer: Cell::new((0, first_z, first_z)),
            position: Cell::new([origin[0], origin[1], 0.0]),
            changes: Cell::new(0),
            mass: Cell::new((0.0, 0.0)),
            printer,
        };
        preset.describe(settings, &base, toolpaths, initial, (first, last), &used);
        Ok(Some(preset))
    }

    /// Fills [`Preset::print`].
    fn describe(
        &mut self,
        settings: &Settings,
        base: &Settings,
        toolpaths: &Toolpaths,
        initial: u32,
        (first, last): ([f64; 2], [f64; 2]),
        used: &[bool],
    ) {
        let mut print = Variables::new();
        let filaments = (settings.extruder_count as usize).max(initial as usize + 1);
        let initial_index = i64::from(initial);

        // Settings changed after the preset was taken.
        let (ours, theirs) = (settings.values(), base.values());
        for (orca, name) in slicer_profiles::orca::orca_names() {
            let Some(value) = ours.get(name).filter(|&v| theirs.get(name) != Some(v)) else {
                continue;
            };
            // Settings without an excluded area do not take away that of the
            // printer.
            if name == "bed_exclude_area" && value.is_empty() {
                continue;
            }
            let kind = option_type(orca).unwrap_or_default();
            let value = if kind.ends_with('s') {
                // Numbers of a list of floats stay floats, also round ones:
                // only those are read without an index.
                let item = |v: &str| match typed(v.trim()) {
                    Value::Int(n) if kind == "coFloats" => Value::Float(n as f64),
                    value => value,
                };
                Variable::vector(value.split(',').map(item))
            } else {
                Variable::scalar(typed(value))
            };
            print.insert(orca.to_owned(), value);
        }

        // Every filament prints with the main nozzle of a Bambu Lab printer
        // with two, as the container says.
        let main = (self.printer.text("master_extruder_id"))
            .and_then(|id| id.parse::<i64>().ok())
            .filter(|_| self.printer.vendor == "BBL" && self.nozzles() > 1)
            .unwrap_or(1);
        let mut set = |name: &str, value: Variable| print.insert(name.to_owned(), value);
        // The value of every filament, in the order of the extruders.
        let own: Vec<_> = (0..filaments)
            .map(|tool| settings.for_filament(u32::try_from(tool).unwrap_or(u32::MAX)))
            .collect();
        let each =
            |value: fn(&Settings) -> f64| own.iter().map(move |own| value(own).round() as i64);
        // The bed takes the highest of the filaments that print.
        let highest = |value: fn(&Settings) -> f64| {
            (own.iter().zip(used.iter()))
                .filter(|(_, used)| **used)
                .map(|(own, _)| value(own))
                .reduce(f64::max)
                .unwrap_or_else(|| value(settings))
        };
        let bed = highest(|s| s.bed_temp_first_layer);
        let later_bed = highest(|s| s.bed_temp);
        set("temperature", ints(each(|s| s.nozzle_temp)));
        set("nozzle_temperature", ints(each(|s| s.nozzle_temp)));
        for name in [
            "first_layer_temperature",
            "nozzle_temperature_initial_layer",
        ] {
            set(name, ints(each(|s| s.nozzle_temp_first_layer)));
        }
        let every = |x: f64| std::iter::repeat_n(x.round() as i64, filaments);
        set("bed_temperature", ints(every(later_bed)));
        for name in [
            "bed_temperature_initial_layer",
            "first_layer_bed_temperature",
        ] {
            set(name, ints(every(bed)));
        }
        set(
            "bed_temperature_initial_layer_single",
            int(bed.round() as i64),
        );
        let chamber: i64 = (self.printer.text("chamber_temperature"))
            .and_then(|t| t.parse().ok())
            .unwrap_or(0);
        set("overall_chamber_temperature", int(chamber));
        set("chamber_minimal_temperature", int(0));
        set(
            "initial_layer_print_height",
            float(settings.first_layer_height),
        );
        set(
            "enable_pressure_advance",
            Variable::vector([Value::Bool(settings.pressure_advance > 0.0)]),
        );
        set("pressure_advance", floats([settings.pressure_advance]));
        set(
            "min_vitrification_temperature",
            int(self.number("temperature_vitrification", 0) as i64),
        );

        for name in [
            "initial_extruder",
            "initial_tool",
            "initial_no_support_extruder",
            "initial_no_support_tool",
            "initial_filament_id",
            "initial_no_support_filament_id",
            "current_extruder",
            "current_filament_id",
            "filament_extruder_id",
        ] {
            set(name, int(initial_index));
        }
        for name in [
            "initial_nozzle_id",
            "initial_hotend",
            "initial_no_support_hotend",
            "initial_no_support_nozzle_id",
            "current_hotend",
            "next_hotend",
            "current_nozzle_id",
            "next_nozzle_id",
            "current_extruder_id",
        ] {
            set(name, int(main - 1));
        }
        let physical = self.number("physical_extruder_map", (main - 1) as usize) as i64;
        for name in [
            "most_used_physical_extruder_id",
            "curr_physical_extruder_id",
        ] {
            set(name, int(physical));
        }
        for name in [
            "current_object_idx",
            "timelapse_type",
            "timelapse_pos_x",
            "timelapse_pos_y",
        ] {
            set(name, int(0));
        }
        set("first_non_support_filaments", ints([initial_index]));
        set("first_non_support_tools", ints([initial_index]));
        set("first_non_support_hotend", ints([0]));
        set(
            "is_extruder_used",
            Variable::vector(used.iter().map(|&u| Value::Bool(u))),
        );
        set("num_extruders", int(filaments as i64));
        set(
            "nozzle_volume_types",
            Variable::vector([Value::Str("Standard".into())]),
        );
        for name in ["nozzle_volume_type", "default_nozzle_volume_type"] {
            let standard = std::iter::repeat_n(Value::Str("Standard".into()), filaments);
            set(name, Variable::vector(standard));
        }
        set(
            "nozzle_diameter_at_nozzle_id",
            floats([settings.nozzle_diameter]),
        );
        if !self.printer.config.contains_key("filament_map") {
            set("filament_map", ints(std::iter::repeat_n(main, filaments)));
        }
        set(
            "filament_ids",
            Variable::vector(std::iter::repeat_n(Value::Str(String::new()), filaments)),
        );

        let layers = toolpaths.layers.len();
        set("total_layer_count", int(layers as i64));
        let top = toolpaths.layers.iter().map(|l| l.z).fold(0.0, f64::max);
        set("max_print_z", int(top.ceil() as i64));
        set("max_print_height", float(settings.max_print_height));

        let origin = [settings.bed_origin_x, settings.bed_origin_y];
        let size = [settings.bed_size_x, settings.bed_size_y];
        set("print_bed_min", floats(origin));
        set(
            "print_bed_max",
            floats([origin[0] + size[0], origin[1] + size[1]]),
        );
        set("print_bed_size", floats(size));
        set("first_layer_print_min", floats(first));
        set("first_layer_print_max", floats(last));
        set(
            "first_layer_print_size",
            floats([last[0] - first[0], last[1] - first[1]]),
        );
        set(
            "first_layer_center_no_wipe_tower",
            floats([(first[0] + last[0]) / 2.0, (first[1] + last[1]) / 2.0]),
        );
        set("in_head_wrap_detect_zone", flag(false));
        self.bed_mesh(&mut print, (first, last));

        let mut set = |name: &str, value: Variable| print.insert(name.to_owned(), value);
        set("has_wipe_tower", flag(false));
        set("has_single_extruder_multi_material_priming", flag(false));
        set("total_toolchanges", int(0));
        for name in ["wipe_tower_wait_pos_x", "wipe_tower_wait_pos_y"] {
            set(name, float(0.0));
        }
        set(
            "wipe_tower_center_pos_x",
            float(settings.prime_tower_x + origin[0]),
        );
        set(
            "wipe_tower_center_pos_y",
            float(settings.prime_tower_y + origin[1]),
        );
        set("wipe_tower_wait_pos_valid", flag(false));
        set("wipe_tower_center_pos_valid", flag(false));
        set("wipe_avoid_perimeter", flag(false));
        set("wipe_avoid_pos_x", float(110.0));

        for (one, list) in [
            (
                "retraction_distance_when_cut",
                "retraction_distances_when_cut",
            ),
            (
                "retraction_distance_when_ec",
                "retraction_distances_when_ec",
            ),
        ] {
            let value = self.printer.text(list).unwrap_or("0").parse();
            set(one, float(value.unwrap_or(0.0)));
        }
        for (one, list) in [
            ("long_retraction_when_cut", "long_retractions_when_cut"),
            ("long_retraction_when_ec", "long_retractions_when_ec"),
        ] {
            set(one, flag(self.printer.text(list) == Some("1")));
        }
        let max_fan = match self.printer.config.get("additional_cooling_fan_speed") {
            Some(serde_json::Value::Array(values)) => values
                .iter()
                .filter_map(|v| v.as_str()?.parse::<i64>().ok())
                .max()
                .unwrap_or(0),
            _ => 0,
        };
        set("max_additional_fan", int(max_fan));
        set("z_offset", float(0.0));
        set("zhop", float(settings.z_hop));
        set(
            "retract_length",
            floats(std::iter::repeat_n(settings.retraction_length, filaments)),
        );
        set(
            "e_retracted",
            floats(std::iter::repeat_n(settings.retraction_length, filaments)),
        );
        for name in [
            "has_tpu_in_first_layer",
            "is_all_bbl_filament",
            "has_timelapse_safe_pos",
            "timelapse_inline_photo",
            "farthest_point_timelapse_enabled",
            "clear_to_x0",
            "is_prime_tower_interface",
            "hold_chamber_temp_for_flat_print",
            "support_air_filtration_needed",
        ] {
            set(name, flag(false));
        }
        set("print_preset", text(&self.printer.process));
        set("printer_preset", text(&self.printer.name));
        set("plate_name", text(""));
        set("input_filename_base", text("print"));
        let plate = match settings.bed_type {
            BedType::CoolPlate => Some("Cool Plate"),
            BedType::EngPlate => Some("Engineering Plate"),
            BedType::HotPlate => Some("High Temp Plate"),
            BedType::TexturedPlate => Some("Textured PEI Plate"),
            BedType::None => None,
        };
        match plate {
            Some(plate) => {
                set("curr_bed_type", text(plate));
            }
            None if !self.printer.config.contains_key("curr_bed_type") => {
                set("curr_bed_type", text("Textured PEI Plate"));
            }
            None => {}
        }
        for (name, value) in ["year", "month", "day", "hour", "minute", "second"]
            .iter()
            .zip(now())
        {
            set(name, int(value));
        }
        let [year, month, day, hour, minute, second] = now();
        set(
            "timestamp",
            text(&format!(
                "{year:04}{month:02}{day:02}-{hour:02}{minute:02}{second:02}"
            )),
        );

        // What a change of filament needs.
        let area = self.filament_area;
        let speeds = self.per_filament("filament_flush_volumetric_speed", filaments, |i| {
            self.number("filament_max_volumetric_speed", i)
        });
        set("flush_volumetric_speeds", floats(speeds));
        let temperatures = self.per_filament("filament_flush_temp", filaments, |i| {
            self.number("nozzle_temperature_range_high", i)
        });
        set(
            "flush_temperatures",
            ints(temperatures.into_iter().map(|t| t as i64)),
        );
        let outer =
            settings.outer_wall_speed.max(0.0) * settings.line_width * settings.layer_height;
        let most = settings.max_volumetric_speed;
        set(
            "outer_wall_volumetric_speed",
            float(if most > 0.0 { outer.min(most) } else { outer }),
        );
        let feed = |speed: f64| {
            if speed > 0.0 {
                (60.0 * speed / area) as i64
            } else {
                100
            }
        };
        set("old_filament_e_feedrate", int(feed(most)));
        set("new_filament_e_feedrate", int(feed(most)));
        self.print = print;
    }

    /// The bed mesh over the first layer, as far as the printer probes.
    fn bed_mesh(&self, print: &mut Variables, (first, last): ([f64; 2], [f64; 2])) {
        let point = |key: &str, other: [f64; 2]| {
            (self.printer.text(key))
                .and_then(|t| t.split_once(['x', ',']))
                .and_then(|(x, y)| Some([x.parse().ok()?, y.parse().ok()?]))
                .unwrap_or(other)
        };
        let least = point("bed_mesh_min", [-99_999.0, -99_999.0]);
        let most = point("bed_mesh_max", [99_999.0, 99_999.0]);
        let margin: f64 = (self.printer.text("adaptive_bed_mesh_margin"))
            .and_then(|t| t.parse().ok())
            .unwrap_or(0.0);
        let distance = point("bed_mesh_probe_distance", [50.0, 50.0]);
        let low = [0, 1].map(|a| least[a].max(first[a] - margin));
        let high = [0, 1].map(|a| most[a].min(last[a] + margin));
        let mut count =
            [0, 1].map(|a| (((high[a] - low[a]) / distance[a].max(1.0)).ceil() as i64 + 1).max(3));
        let mut algorithm = "bicubic";
        if count[0] * count[1] <= 6 {
            algorithm = "lagrange";
        } else if self.printer.text("gcode_flavor") == Some("klipper") {
            count = count.map(|c| c.max(4));
        }
        print.insert("adaptive_bed_mesh_min".into(), floats(low));
        print.insert("adaptive_bed_mesh_max".into(), floats(high));
        print.insert("bed_mesh_probe_count".into(), ints(count));
        print.insert("bed_mesh_algo".into(), text(algorithm));
    }

    /// The setting `key` of the filament `index` as a number, 0 if unset.
    fn number(&self, key: &str, index: usize) -> f64 {
        let value = match self.printer.config.get(key) {
            Some(serde_json::Value::Array(values)) => values.get(index).or_else(|| values.first()),
            value => value,
        };
        value
            .and_then(serde_json::Value::as_str)
            .and_then(|t| t.parse().ok())
            .unwrap_or(0.0)
    }

    /// `key` of every filament, `other` where it is 0.
    fn per_filament(&self, key: &str, count: usize, other: impl Fn(usize) -> f64) -> Vec<f64> {
        (0..count)
            .map(|i| match self.number(key, i) {
                x if x > 0.0 => x,
                _ => other(i),
            })
            .collect()
    }

    /// What the templates keep, to [`Preset::restore`] it.
    pub(crate) fn remember(&self) -> Remembered {
        Remembered {
            globals: self.globals.borrow().clone(),
            layer: self.layer.get(),
            position: self.position.get(),
            changes: self.changes.get(),
            mass: self.mass.get(),
        }
    }

    /// Takes back everything since [`Preset::remember`].
    pub(crate) fn restore(&self, remembered: Remembered) {
        self.globals.replace(remembered.globals);
        self.layer.set(remembered.layer);
        self.position.set(remembered.position);
        self.changes.set(remembered.changes);
        self.mass.set(remembered.mass);
    }

    /// How many nozzles the printer has.
    pub(crate) fn nozzles(&self) -> usize {
        match self.printer.config.get("nozzle_diameter") {
            Some(serde_json::Value::Array(values)) => values.len(),
            _ => 1,
        }
    }

    /// The layer now being written, after `grams` of filament.
    pub(crate) fn set_layer(&self, number: usize, z: f64, grams: f64) {
        let (.., top) = self.layer.get();
        self.layer.set((number, z, top.max(z)));
        let (before, _) = self.mass.get();
        self.mass.set((grams, grams - before));
    }

    /// The acceleration along Y that the moving bed allows with `grams` of
    /// print on it, for printers whose bed moves.
    fn y_acceleration_limit(&self, grams: f64) -> f64 {
        let limit = match self.printer.config.get("machine_max_acceleration_y") {
            Some(serde_json::Value::Array(values)) => (values.iter())
                .filter_map(|v| v.as_str()?.parse::<f64>().ok())
                .fold(f64::INFINITY, f64::min),
            _ => f64::INFINITY,
        };
        let force = self.number("machine_max_force_Y", 0);
        let bed = self.number("machine_bed_mass_Y", 0);
        let limit = if limit.is_finite() { limit } else { 10_000.0 };
        if force > 0.0 && bed > 0.0 && grams > 0.0 {
            limit.min(force * 1e6 / (bed + grams))
        } else {
            limit
        }
    }

    /// Where the nozzle now is, as G-code names it.
    pub(crate) fn set_position(&self, position: [f64; 3]) {
        self.position.set(position);
    }

    /// The variables of a change from the filament `previous` to `next`.
    fn change(&self, previous: usize, next: usize, soaked: f64) -> Variables {
        let mut change = Variables::new();
        let mut set = |name: &str, value: Variable| change.insert(name.to_owned(), value);
        let count = self.changes.get() + 1;
        self.changes.set(count);
        set("toolchange_count", int(i64::from(count)));
        set("current_filament_id", int(previous as i64));
        set("next_filament_id", int(next as i64));
        let (.., z, _) = self.layer.get();
        set("toolchange_z", float(z));

        let multiplier = match self.number("flush_multiplier", 0) {
            x if x > 0.0 => x,
            _ => 1.0,
        };
        let volume = (self.flush.get(previous))
            .and_then(|row| row.get(next))
            .copied()
            .unwrap_or(280.0);
        let grabbed = self.number("grab_length", 0) * self.filament_area;
        let volume = (volume * multiplier - soaked - grabbed).max(0.0);
        let length = volume / self.filament_area;
        let parts = if volume > 0.0 {
            ((volume / 135.0).round() as usize).clamp(1, 4)
        } else {
            0
        };
        set("flush_length", float(length));
        for part in 1..=4 {
            let share = if part <= parts {
                length / parts as f64
            } else {
                0.0
            };
            set(&format!("flush_length_{part}"), float(share));
        }
        set("first_flush_volume", float(length / 2.0));
        set("second_flush_volume", float(length / 2.0));

        for (name, filament) in [("old", previous), ("new", next)] {
            let speed = self.number("filament_max_volumetric_speed", filament);
            let feed = if speed > 0.0 {
                (60.0 * speed / self.filament_area) as i64
            } else {
                200
            };
            set(&format!("{name}_filament_e_feedrate"), int(feed));
            let first = self.layer.get().0 == 0;
            let key = if first {
                "nozzle_temperature_initial_layer"
            } else {
                "nozzle_temperature"
            };
            let temperature = (self.print.get(key))
                .and_then(|v| match v {
                    Variable::Vector(items) => items.get(filament).or_else(|| items.first()),
                    Variable::Scalar(item) => Some(item),
                })
                .map(|item| item.value.clone())
                .unwrap_or(Value::Int(0));
            set(
                &format!("{name}_filament_temp"),
                Variable::scalar(temperature),
            );
            let retract = self.number("retraction_length", 0);
            set(&format!("{name}_retract_length"), float(retract));
            let change = self.number("retract_length_toolchange", 0);
            set(&format!("{name}_retract_length_toolchange"), float(change));
        }
        set("new_extruder_retracted_length", float(0.0));
        let [x, y, z] = self.position.get();
        set("x_after_toolchange", float(x));
        set("y_after_toolchange", float(y));
        set("z_after_toolchange", float(z));
        for (number, point) in self.cutter_path([x, y]).iter().enumerate() {
            set(&format!("travel_point_{}_x", number + 1), float(point[0]));
            set(&format!("travel_point_{}_y", number + 1), float(point[1]));
        }
        change
    }

    /// The corners of the way of a Bambu Lab toolhead from the cutter back
    /// to `end`, around the objects on the plate
    /// (`get_path_of_change_filament` of Bambu Studio).
    fn cutter_path(&self, end: [f64; 2]) -> [Point; 3] {
        let usual = [[54.0, 0.0], [54.0, 0.0], [54.0, 245.0]];
        let points = |key: &str| -> Vec<[f64; 2]> {
            let Some(serde_json::Value::Array(values)) = self.printer.config.get(key) else {
                return Vec::new();
            };
            (values.iter())
                .filter_map(|v| v.as_str()?.split_once('x'))
                .filter_map(|(x, y)| Some([x.parse().ok()?, y.parse().ok()?]))
                .collect()
        };
        let (ends, exclude) = (points("start_end_points"), points("bed_exclude_area"));
        let (Some(&start), Some(cutter)) = (ends.first(), exclude.get(2)) else {
            return usual;
        };
        let cutter = cutter[1] + 2.0;
        // What the objects take up along X, and whether the toolhead can
        // pass in front of them.
        let mut taken: Vec<[f64; 2]> = Vec::new();
        let mut front = true;
        for b in &self.objects {
            taken.push([b[0] - 2.0, b[2] + 2.0]);
            front &= !(b[0] < start[0] && b[1] < cutter);
        }
        taken.sort_by(|a, b| a[0].total_cmp(&b[0]));
        let mut free = Vec::new();
        let mut from = 0.0_f64;
        for [low, high] in taken {
            if low > from {
                free.push([from, low.min(255.0)]);
            }
            from = from.max(high);
        }
        if from < 255.0 {
            free.push([from, 255.0]);
        }
        let near = (free.iter())
            .map(|&[low, high]| end[0].clamp(low, high.max(low)))
            .min_by(|a, b| (a - end[0]).abs().total_cmp(&(b - end[0]).abs()))
            .unwrap_or(start[0]);
        if near < start[0] && front {
            [[start[0], cutter], [near, cutter], [near, end[1]]]
        } else {
            [[near, 0.0], [near, 0.0], [near, end[1]]]
        }
    }

    /// `template` filled in for the extruder `extruder`. `values` are those
    /// the writer has for it, settings and others.
    pub(crate) fn expand(
        &self,
        template: &str,
        setting: &'static str,
        values: &BTreeMap<String, String>,
        extruder: u32,
    ) -> Result<String, GcodeError> {
        let error = |error: slicer_printers::template::TemplateError| GcodeError::Template {
            setting,
            line: error.line,
            message: error.message,
        };
        let template = Template::parse(template).map_err(error)?;

        let (number, z, top) = self.layer.get();
        let mut here = Variables::new();
        here.insert("layer_num".into(), int(number as i64));
        here.insert("layer_z".into(), float(z));
        here.insert("max_layer_z".into(), float(top));
        here.insert("toolchange_z".into(), float(z));
        let (grams, last_layer) = self.mass.get();
        let limit = self.y_acceleration_limit(grams);
        here.insert("curr_y_acceleration_limit".into(), float(limit));
        here.insert("curr_accumulated_mass".into(), float(grams));
        here.insert("curr_layer_mass".into(), float(last_layer.max(0.0)));
        here.insert("extruded_weight_total".into(), float(grams));
        let cubic_millimetres = grams / self.density * 1000.0;
        here.insert("extruded_volume".into(), floats([cubic_millimetres]));
        here.insert("position".into(), floats(self.position.get()));
        here.insert("filament_extruder_id".into(), int(i64::from(extruder)));
        here.insert("current_extruder".into(), int(i64::from(extruder)));
        let change = (values.get("previous_extruder"))
            .zip(values.get("next_extruder"))
            .and_then(|(previous, next)| Some((previous.parse().ok()?, next.parse().ok()?)));
        if let Some((previous, next)) = change {
            let soaked = (values.get(crate::SOAKED_UP))
                .and_then(|volume| volume.parse().ok())
                .unwrap_or(0.0);
            here.extend(self.change(previous, next, soaked));
        }
        // What the writer says about this place beyond the settings.
        for (name, value) in values {
            if self.ours.get(name) != Some(value) && name != "layer_num" {
                here.insert(name.clone(), Variable::scalar(typed(value)));
            }
        }

        let lookup = |name: &str| {
            (here.get(name))
                .or_else(|| self.print.get(name))
                .cloned()
                .or_else(|| self.printer.variable(name))
                .or_else(|| values.get(name).map(|v| Variable::scalar(typed(v))))
                .or_else(|| slicer_printers::default_variable(name))
        };
        let mut globals = self.globals.borrow_mut();
        let mut context = Context {
            lookup: &lookup,
            globals: &mut globals,
            extruder: extruder as usize,
        };
        let mut out = template.expand(&mut context).map_err(error)?;
        if !out.is_empty() && !out.ends_with('\n') {
            out.push('\n');
        }
        Ok(out)
    }

    /// Whether `block` selects the extruder `next` itself.
    pub(crate) fn selects(block: &str, next: u32) -> bool {
        let command = format!("T{next}");
        block.lines().any(|line| {
            let code = line.split(';').next().unwrap_or_default();
            code.split_whitespace().next() == Some(command.as_str())
        })
    }
}
