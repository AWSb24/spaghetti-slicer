//! G-code generation with exchangeable flavors (Bambu, Marlin, Klipper).
//!
//! Marlin and Klipper are implemented and currently produce the same
//! commands; the Bambu flavor does not exist yet.

pub mod calibration;
mod estimate;
mod preset;
pub mod thumbnails;

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::f64::consts::PI;
use std::fmt::{self, Write};
use std::sync::atomic::{AtomicBool, Ordering};

use serde::Serialize;
use slicer_core::Point;
use slicer_core::polygon::{convex_hull, distance, signed_area, sin_cos_degrees};
use slicer_core::thumbnail::DEFAULT_COLORS;
use slicer_fdm::{Layer, NO_OBJECT, Path, PathKind, Progress, Step, Toolpaths};
use slicer_profiles::{Dialect, ExtrusionMode, Flavor, SeamSlopeType, Settings, ZHopType};

use crate::preset::Preset;

/// Summary of a generated print.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Stats {
    /// Number of layers.
    pub layers: usize,
    /// Filament consumed, in millimetres of filament.
    pub filament_length_mm: f64,
    /// Filament consumed, in cm³.
    pub filament_volume_cm3: f64,
    /// Filament consumed, in grams.
    pub filament_weight_g: f64,
    /// Estimated print time in seconds: the moves of the layers with
    /// acceleration, slowing down at corners and the limits of the axes
    /// (`times`), the start and end G-code (`time_start_end_s`), the tool
    /// change G-code (`time_toolchange_s`) and the waits for heaters
    /// (`time_heating_s`). The G-code header and the `prediction` of a
    /// `.gcode.3mf` give this figure. Not yet compared with a real print.
    pub print_time_s: f64,
    /// Of `print_time_s`, the seconds the moves, dwells (`G4`) and homing
    /// (`G28`, `homing_time`) of the start and end G-code take.
    pub time_start_end_s: f64,
    /// Of `print_time_s`, the seconds spent waiting for the nozzle and the
    /// bed to reach their temperatures (`M109`, `M190`, `M116`), in the
    /// start and end G-code, the tool change G-code and the layers; 0
    /// without `nozzle_heat_rate` and `bed_heat_rate`.
    pub time_heating_s: f64,
    /// Of `print_time_s`, the seconds the moves and dwells (`G4`) of the
    /// tool change G-code take, all tool changes together. 0, and left out
    /// of JSON, without them.
    #[serde(skip_serializing_if = "is_zero")]
    pub time_toolchange_s: f64,
    /// The same figures for every extruder the print uses, with more than
    /// one extruder (`extruder_count`); empty otherwise.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub extruders: Vec<ExtruderStats>,
    /// Filament extruded into the prime tower, in cm³: the purges of the
    /// tool changes (`flush_volumes`), already part of the figures above.
    /// 0, and left out of JSON, without a tower.
    #[serde(skip_serializing_if = "is_zero")]
    pub flush_volume_cm3: f64,
    /// The same in grams.
    #[serde(skip_serializing_if = "is_zero")]
    pub flush_weight_g: f64,
    /// Estimated seconds per line type, in the order the types first
    /// appear; travel, retraction and Z moves are under `None`. They add up
    /// to `print_time_s` without `time_start_end_s`, `time_toolchange_s`
    /// and `time_heating_s`.
    /// Not written to the file or to JSON.
    #[serde(skip)]
    pub times: Vec<(Option<PathKind>, f64)>,
    /// Which extruders the layers use, as runs of layers with the same
    /// ones, for the layer list of a `.gcode.3mf`
    /// ([`slicer_formats::PrintInfo::layer_filaments`]). Not written to the
    /// file or to JSON.
    #[serde(skip)]
    pub layer_filaments: Vec<slicer_formats::LayerFilaments>,
    /// Per layer, in the order of the layers of the toolpaths: the seconds
    /// its moves take and the filament it uses. The times add up to the
    /// sum of `times`, the filament to `filament_length_mm`; start and end
    /// G-code, tool changes and heating belong to no layer. Not written to
    /// the file or to JSON.
    #[serde(skip)]
    pub layer_stats: Vec<Usage>,
    /// Per object of the plate ([`slicer_fdm::Path::object`]), by number,
    /// then what belongs to no object (skirt, brim, supports, prime tower):
    /// the time of its moves, including the travel to each of its paths,
    /// and its filament. They add up like `layer_stats`. Not written to the
    /// file or to JSON.
    #[serde(skip)]
    pub objects: Vec<ObjectUsage>,
}

/// The time and filament of one layer of a print.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize)]
pub struct Usage {
    /// Estimated seconds of the moves.
    pub print_time_s: f64,
    /// Filament consumed, in millimetres of filament.
    pub filament_length_mm: f64,
    /// Filament consumed, in grams.
    pub filament_weight_g: f64,
}

/// The time and filament of one object of a print.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct ObjectUsage {
    /// The object, counted from 0 in the order the objects were given;
    /// `None` for what belongs to no object.
    pub object: Option<u32>,
    /// Its time and filament.
    pub usage: Usage,
}

/// Whether a figure is 0, to leave it out of JSON.
fn is_zero(value: &f64) -> bool {
    *value == 0.0
}

/// Summary of what one extruder prints.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ExtruderStats {
    /// The extruder, counted from 0 as in `T<n>`.
    pub extruder: u32,
    /// Filament consumed, in millimetres of filament.
    pub filament_length_mm: f64,
    /// Filament consumed, in cm³.
    pub filament_volume_cm3: f64,
    /// Filament consumed, in grams.
    pub filament_weight_g: f64,
    /// Estimated time in seconds while this extruder is selected, travel
    /// moves included; tool changes themselves take no time here.
    pub print_time_s: f64,
}

/// The filaments of a print for the description files of a `.gcode.3mf`
/// container ([`slicer_formats::PrintInfo::filaments`]): one per extruder
/// the print uses (with more than one extruder, from
/// [`Stats::extruders`]), otherwise the one of the first extruder with
/// all the filament. Each has its kind from `filament_type` and its colour
/// from `filament_colours`; without one, `PLA` and, with one extruder,
/// white `#FFFFFF` as the container wrote before these settings existed,
/// with several the colour of the extruder in the pictures of the plate,
/// so that a printer that maps filaments to its spools by colour does not
/// give them all the same spool.
pub fn filaments(stats: &Stats, settings: &Settings) -> Vec<slicer_formats::Filament> {
    // Settings are checked when they are read.
    let colours = settings.filament_colours().unwrap_or_default();
    let types = settings.filament_types().unwrap_or_default();
    let filament = |extruder: u32, length_mm: f64, weight_g: f64| {
        let index = extruder as usize;
        slicer_formats::Filament {
            id: extruder + 1,
            kind: types.get(index).copied().unwrap_or("PLA").to_owned(),
            colour: slicer_profiles::colour_hex(colours.get(index).copied().unwrap_or(
                match stats.extruders.is_empty() {
                    true => [0xFF; 3],
                    false => DEFAULT_COLORS[index % DEFAULT_COLORS.len()],
                },
            )),
            used_m: length_mm / 1000.0,
            used_g: weight_g,
        }
    };
    if stats.extruders.is_empty() {
        return vec![filament(
            0,
            stats.filament_length_mm,
            stats.filament_weight_g,
        )];
    }
    stats
        .extruders
        .iter()
        .map(|e| filament(e.extruder, e.filament_length_mm, e.filament_weight_g))
        .collect()
}

/// The printer of a print for the description files of a `.gcode.3mf`
/// container ([`slicer_formats::PrintInfo::machine`]), from
/// `printer_model`, `nozzle_type`, `bed_type` and the filaments of
/// `filament_colours` and `filament_type`.
pub fn machine(settings: &Settings) -> slicer_formats::Machine {
    let values = settings.values();
    let named = |key: &str| {
        values
            .get(key)
            .filter(|value| value.as_str() != "none")
            .cloned()
            .unwrap_or_default()
    };
    // The slots `filament_colours` names, each with its kind as in
    // [`filaments`]. Settings are checked when they are read.
    let types = settings.filament_types().unwrap_or_default();
    let slots = (settings.filament_colours().unwrap_or_default())
        .into_iter()
        .enumerate()
        .map(|(index, colour)| slicer_formats::Slot {
            kind: types.get(index).copied().unwrap_or("PLA").to_owned(),
            colour: slicer_profiles::colour_hex(colour),
        })
        .collect();
    slicer_formats::Machine {
        model: settings.printer_model.clone(),
        nozzle_type: named("nozzle_type"),
        bed_type: named("bed_type"),
        slots,
    }
}

/// Generated G-code with its statistics.
#[derive(Debug, Clone, PartialEq)]
pub struct Output {
    /// The complete G-code file.
    pub gcode: String,
    /// Statistics, also contained in the file header.
    pub stats: Stats,
}

/// Where every path of the toolpaths is in the G-code and the values it
/// is printed with, from [`write_gcode_mapped`].
#[derive(Debug, Clone, Default, PartialEq)]
pub struct GcodeMap {
    /// One record per path that prints something, in the order of
    /// [`Toolpaths::layers`] and their paths.
    pub paths: Vec<PathRecord>,
}

impl GcodeMap {
    /// The record of path `path` of layer `layer` (both counted from 0 in
    /// [`Toolpaths`]); `None` for a path that prints nothing.
    pub fn find(&self, layer: usize, path: usize) -> Option<&PathRecord> {
        self.paths
            .binary_search_by_key(&(layer, path), |r| (r.layer, r.path))
            .ok()
            .map(|i| &self.paths[i])
    }

    /// Moves every line down by `lines`, for lines put in above the paths
    /// afterwards: [`thumbnails::add_thumbnails`] adds as many lines as
    /// the G-code has more after it than before.
    pub fn shift(&mut self, lines: usize) {
        for record in &mut self.paths {
            record.first_line += lines;
            record.last_line += lines;
        }
    }
}

/// One path of a [`GcodeMap`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PathRecord {
    /// The layer, counted from 0 in [`Toolpaths::layers`].
    pub layer: usize,
    /// The path, counted from 0 in the paths of its layer.
    pub path: usize,
    /// First line of the G-code that prints the path, counted from 1 as
    /// editors show it: its first move along the path, after the travel
    /// to it and the fan, type and acceleration lines before it.
    pub first_line: usize,
    /// Last line of the G-code that prints the path: its last move along
    /// it, before the wipe or travel after it.
    pub last_line: usize,
    /// The values the path is printed with.
    pub preview: PathPreview,
}

/// What the G-code prints a path with, as the writer worked it out.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PathPreview {
    /// Speed in mm/s, after the volumetric limit and the slowdown for
    /// `min_layer_time`.
    // ponytail: the speed of the path as a whole; the ends of a scarf
    // joint and flow ramps (`max_volumetric_extrusion_rate_slope`) change
    // it along the path, which per-move values would show.
    pub speed_mm_s: f64,
    /// Volume of plastic in mm³/s at that speed.
    pub flow_mm3_s: f64,
    /// Temperature of the nozzle in °C.
    pub temperature_c: f64,
    /// Part cooling fan in percent.
    pub fan_percent: f64,
    /// Acceleration in mm/s² as the G-code sets it; `None` where it sets
    /// none and the printer's own applies.
    pub acceleration_mm_s2: Option<f64>,
    /// The extruder, counted from 0.
    pub extruder: u32,
}

/// Why G-code could not be generated.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GcodeError {
    /// The stop flag of [`write_gcode_cancellable`] or
    /// [`write_gcode_mapped`] was set.
    Cancelled,
    /// Custom G-code refers to a setting that does not exist.
    UnknownPlaceholder {
        /// Setting that contains the placeholder (`start_gcode`, `end_gcode`
        /// or `toolchange_gcode`).
        setting: &'static str,
        /// The unknown name.
        name: String,
        /// One-based line within the custom G-code.
        line: usize,
    },
    /// A `{` in custom G-code is never closed.
    UnclosedPlaceholder {
        /// Setting that contains the placeholder.
        setting: &'static str,
        /// One-based line within the custom G-code.
        line: usize,
    },
    /// The custom G-code of a printer preset could not be filled in.
    Template {
        /// Setting that contains the template.
        setting: &'static str,
        /// One-based line within it.
        line: usize,
        /// What is wrong.
        message: String,
    },
    /// `printer_preset` names no printer preset that can be used.
    UnknownPrinter {
        /// The name.
        name: String,
    },
    /// The print leaves a round bed.
    OutsideRoundBed,
    /// The G-code could not be written to the sink of
    /// [`write_gcode_to`].
    Write {
        /// What the sink reported.
        message: String,
    },
}

impl fmt::Display for GcodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownPlaceholder {
                setting,
                name,
                line,
            } => {
                write!(
                    f,
                    "{setting}, line {line}: unknown placeholder '{{{name}}}'"
                )
            }
            Self::UnclosedPlaceholder { setting, line } => {
                write!(f, "{setting}, line {line}: '{{' without matching '}}'")
            }
            Self::Cancelled => write!(f, "slicing was cancelled"),
            Self::Template {
                setting,
                line,
                message,
            } => write!(f, "{setting}, line {line}: {message}"),
            Self::UnknownPrinter { name } => write!(f, "unknown printer preset '{name}'"),
            Self::OutsideRoundBed => write!(f, "the print does not fit on the round bed"),
            Self::Write { message } => write!(f, "the G-code could not be written: {message}"),
        }
    }
}

impl std::error::Error for GcodeError {}

impl slicer_core::Diagnose for GcodeError {
    fn code(&self) -> &'static str {
        match self {
            Self::UnknownPlaceholder { .. } => "gcode.unknown_placeholder",
            Self::UnclosedPlaceholder { .. } => "gcode.unclosed_placeholder",
            Self::Template { .. } => "gcode.template",
            Self::UnknownPrinter { .. } => "gcode.unknown_printer",
            Self::OutsideRoundBed => "gcode.outside_round_bed",
            Self::Cancelled => "slicing.cancelled",
            Self::Write { .. } => "gcode.write_failed",
        }
    }

    fn context(&self) -> Vec<(&'static str, String)> {
        match self {
            Self::UnknownPlaceholder {
                setting,
                name,
                line,
            } => vec![
                ("setting", (*setting).to_owned()),
                ("name", name.clone()),
                ("line", line.to_string()),
            ],
            Self::UnclosedPlaceholder { setting, line } => vec![
                ("setting", (*setting).to_owned()),
                ("line", line.to_string()),
            ],
            Self::Template {
                setting,
                line,
                message,
            } => vec![
                ("setting", (*setting).to_owned()),
                ("line", line.to_string()),
                ("message", message.clone()),
            ],
            Self::UnknownPrinter { name } => vec![("name", name.clone())],
            Self::Cancelled | Self::OutsideRoundBed => Vec::new(),
            Self::Write { message } => vec![("message", message.clone())],
        }
    }
}

fn label(kind: PathKind) -> &'static str {
    match kind {
        PathKind::Skirt => "Skirt",
        PathKind::Brim => "Brim",
        PathKind::Support => "Support",
        PathKind::SupportInterface => "Support interface",
        PathKind::OuterWall => "Outer wall",
        PathKind::InnerWall => "Inner wall",
        PathKind::GapFill => "Gap infill",
        PathKind::SolidInfill => "Solid infill",
        PathKind::TopSurface => "Top surface",
        PathKind::BottomSurface => "Bottom surface",
        PathKind::Bridge => "Bridge",
        PathKind::SparseInfill => "Sparse infill",
        PathKind::PrimeTower => "Prime tower",
        PathKind::Ironing => "Ironing",
        PathKind::OverhangWall | PathKind::OverhangWallFull => "Overhang wall",
    }
}

/// The volume in mm³ that the support after a tool change soaks up, for the
/// flush length of a printer preset.
pub(crate) const SOAKED_UP: &str = "soaked_up";

/// What a change flushes into the chute, as a printer preset of Bambu
/// Studio gets it: the length in mm of filament for `volume` mm³, and that
/// length split into up to four parts of about 135 mm³ each (Bambu Studio's
/// `flush_length_1` to `flush_length_4`; unused parts are 0).
pub(crate) fn flush_parts(volume: f64, filament_area: f64) -> (f64, [f64; 4]) {
    let volume = volume.max(0.0);
    let length = if filament_area > 0.0 {
        volume / filament_area
    } else {
        0.0
    };
    let parts = if volume > 0.0 {
        ((volume / 135.0).round() as usize).clamp(1, 4)
    } else {
        0
    };
    let mut shares = [0.0; 4];
    for (part, share) in shares.iter_mut().enumerate() {
        if part < parts {
            *share = length / parts as f64;
        }
    }
    (length, shares)
}

/// Adds `flush_length` and `flush_length_1` to `flush_length_4` to the
/// values of a tool change from `previous` to `next` in a settings file's
/// `toolchange_gcode`: the purge volume of the pair (`flush_volumes`, times
/// `flush_multiplier`; 280 mm³ without a table, as a Bambu Studio preset
/// assumes) less the `soaked` mm³ that support or infill take up, in mm of
/// filament. A printer whose tool change G-code uses them flushes into its
/// chute, and the prime tower only primes.
fn insert_flush_lengths(
    values: &mut BTreeMap<String, String>,
    settings: &Settings,
    (previous, next): (u32, u32),
    soaked: f64,
) {
    let volume = (settings.flush_matrix().unwrap_or_default())
        .get(previous as usize)
        .and_then(|row| row.get(next as usize))
        .copied()
        .unwrap_or(280.0);
    let area = PI * (settings.filament_diameter / 2.0).powi(2);
    let (length, shares) = flush_parts(volume - soaked, area);
    values.insert("flush_length".to_owned(), format!("{length:.3}"));
    for (part, share) in shares.iter().enumerate() {
        values.insert(format!("flush_length_{}", part + 1), format!("{share:.3}"));
    }
}

/// Values for the placeholders of `toolchange_gcode`: the settings and the
/// extruders before and after the change.
fn toolchange_values(
    settings: &BTreeMap<String, String>,
    previous: u32,
    next: u32,
) -> BTreeMap<String, String> {
    let mut values = settings.clone();
    values.insert("previous_extruder".to_owned(), previous.to_string());
    values.insert("next_extruder".to_owned(), next.to_string());
    values
}

/// Whether custom G-code selects the extruder itself, with a line
/// `T{<name>}`, so that the print does not add its own `T<n>`.
fn selects_tool(template: &str, name: &str) -> bool {
    template.lines().any(|line| {
        (line.trim().strip_prefix("T{"))
            .and_then(|rest| rest.split_once('}'))
            .is_some_and(|(placeholder, after)| {
                placeholder.trim() == name && after.trim().is_empty()
            })
    })
}

/// The value of a placeholder: a value by its name, a number value plus
/// or minus a number, such as `nozzle_temp_first_layer-20`, or the
/// smaller of two such numbers or plain numbers, such as
/// `min(max_layer_z+100, 250)`.
fn placeholder(name: &str, values: &BTreeMap<String, String>) -> Option<String> {
    if let Some(value) = values.get(name) {
        return Some(value.clone());
    }
    if let Some((a, b)) = (name.strip_prefix("min("))
        .and_then(|rest| rest.strip_suffix(')'))
        .and_then(|rest| rest.split_once(','))
    {
        let number = |text: &str| -> Option<f64> {
            let text = text.trim();
            text.parse()
                .ok()
                .or_else(|| placeholder(text, values)?.parse().ok())
        };
        return Some(number(a)?.min(number(b)?).to_string());
    }
    let at = name.rfind(['+', '-']).filter(|&at| at > 0)?;
    let base: f64 = values.get(name[..at].trim())?.parse().ok()?;
    let offset: f64 = name[at..].replace(' ', "").parse().ok()?;
    Some((base + offset).to_string())
}

fn expand(
    template: &str,
    setting: &'static str,
    values: &BTreeMap<String, String>,
) -> Result<String, GcodeError> {
    let mut out = String::new();
    for (index, text) in template.lines().enumerate() {
        let line = index + 1;
        let mut rest = text;
        while let Some(open) = rest.find('{') {
            out.push_str(&rest[..open]);
            let after = &rest[open + 1..];
            let close = after
                .find('}')
                .ok_or(GcodeError::UnclosedPlaceholder { setting, line })?;
            let name = after[..close].trim();
            let value =
                placeholder(name, values).ok_or_else(|| GcodeError::UnknownPlaceholder {
                    setting,
                    name: name.to_owned(),
                    line,
                })?;
            out.push_str(&value);
            rest = &after[close + 1..];
        }
        out.push_str(rest);
        out.push('\n');
    }
    Ok(out)
}

/// `template` filled in: by the printer preset as Orca and Bambu Studio do,
/// without one by [`expand`].
fn fill(
    preset: Option<&Preset>,
    template: &str,
    setting: &'static str,
    values: &BTreeMap<String, String>,
    extruder: u32,
) -> Result<String, GcodeError> {
    match preset {
        Some(preset) => preset.expand(template, setting, values, extruder),
        None => expand(template, setting, values),
    }
}

/// Puts the first layer temperatures around start G-code that does not set
/// them itself, as Orca does: of the bed, and of the nozzles of `tools`,
/// which are named if there are `several`.
// After Orca Slicer (AGPL-3.0), src/libslic3r/GCode.cpp and GCodeWriter.cpp,
// commit 4d70f355868d1b7c2b5e4e191efd9369b4664bee.
fn with_temperatures(
    start: String,
    settings: &Settings,
    (several, tools): (bool, &[u32]),
) -> String {
    let sets = |codes: &[&str]| {
        start.lines().any(|line| {
            let code = line.split(';').next().unwrap_or_default();
            (code.split_whitespace().next()).is_some_and(|word| codes.contains(&word))
        })
    };
    let reprap = settings.dialect == Dialect::RepRapFirmware;
    let nozzle: &[&str] = if reprap {
        &["M104", "M109", "G10"]
    } else {
        &["M104", "M109"]
    };
    let (bed, nozzle) = (sets(&["M140", "M190"]), sets(nozzle));
    let temperature = settings.nozzle_temp_first_layer;
    let mut out = String::new();
    if !bed {
        let _ = writeln!(out, "M190 S{}", settings.bed_temp_first_layer);
    }
    let heat = |out: &mut String, command: &str| {
        for tool in tools {
            let _ = match (reprap, several) {
                (true, _) => writeln!(out, "G10 P{tool} S{temperature}"),
                (false, true) => writeln!(out, "{command} T{tool} S{temperature}"),
                (false, false) => writeln!(out, "{command} S{temperature}"),
            };
        }
    };
    if !nozzle {
        heat(&mut out, "M104");
    }
    out.push_str(&start);
    if !nozzle {
        if reprap {
            out.push_str("M116\n");
        } else {
            heat(&mut out, "M109");
        }
    }
    out
}

/// Refuses a print that leaves a round bed.
fn check_round_bed(toolpaths: &Toolpaths, settings: &Settings) -> Result<(), GcodeError> {
    if !settings.bed_round {
        return Ok(());
    }
    let radius = settings.bed_size_x / 2.0;
    let outside = (toolpaths.layers.iter())
        .flat_map(|layer| &layer.paths)
        .flat_map(|path| &path.points)
        .any(|p| (p[0] - radius).hypot(p[1] - settings.bed_size_y / 2.0) > radius + 0.01);
    if outside {
        return Err(GcodeError::OutsideRoundBed);
    }
    Ok(())
}

/// One movement of the printer, as far as its duration is concerned.
#[derive(Clone)]
struct Move {
    /// Unit vector in the XY plane; zero for moves along Z or of the
    /// filament only.
    direction: Point,
    /// How far X, Y, Z and the filament move per millimetre of `length`,
    /// with their signs: for the limits per axis and Klipper's corners.
    axes: [f64; 4],
    /// Distance in millimetres.
    length: f64,
    /// Requested speed in mm/s.
    speed: f64,
    /// Extruder selected during the move (its slot in the writer).
    tool: usize,
    /// What is extruded; `None` for travel, retraction and Z moves.
    kind: Option<PathKind>,
    /// Acceleration the G-code set for the move in mm/s², if it set one
    /// (see [`path_acceleration`]).
    accel: Option<f64>,
    /// Number of the layer being written, for [`Stats::layer_stats`].
    layer: usize,
    /// Object of the path being written or travelled to, for
    /// [`Stats::objects`].
    object: u32,
}

/// How the printer takes corners, for the time estimate.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Corners {
    /// The velocity along X and along Y changes at once by at most this
    /// much (mm/s): `jerk`, at most `max_jerk_x` and `max_jerk_y`.
    Jerk([f64; 2]),
    /// The printer goes round a circle that touches both moves and passes
    /// this far (mm) from the corner, as fast as the acceleration allows:
    /// Marlin's junction deviation and Klipper's square corner velocity.
    Deviation(f64),
}

/// How the printer moves, as far as the time estimate needs it: the
/// acceleration, the limits per axis and the corners, from the settings
/// and the limit commands of the start G-code
/// ([`Machine::limit_command`], [`Machine::set_velocity_limit`]).
#[derive(Debug, Clone, Copy, PartialEq)]
struct Machine {
    /// Acceleration of moves that extrude, in mm/s²: `acceleration`, at most
    /// `max_accel_extruding`.
    extruding: f64,
    /// Acceleration of all other moves: `acceleration`, at most
    /// `max_accel_travel`.
    travel: f64,
    /// The most a move that extrudes and any other move may accelerate
    /// whatever the G-code asks for: `max_accel_extruding` and
    /// `max_accel_travel` (both the smaller for Klipper), infinite without.
    caps: [f64; 2],
    /// Highest speed of the nozzle in mm/s (Klipper's `max_velocity`);
    /// infinite without a limit.
    velocity: f64,
    /// Highest speed of X, Y, Z and the filament in mm/s; infinite without
    /// a limit.
    max_speed: [f64; 4],
    /// Highest acceleration of X, Y, Z and the filament in mm/s².
    max_accel: [f64; 4],
    /// Klipper: one acceleration for all moves, the corners follow its
    /// square corner velocity, and the limits of the filament hold only for
    /// moves of the filament alone (`max_extrude_only_velocity` and
    /// `_accel`).
    klipper: bool,
    /// Acceleration of moves of the filament alone (retraction) in mm/s²
    /// on Marlin (`M204 R`, `max_accel_retracting`); infinite without, when
    /// they take that of travel.
    retract: f64,
    /// Klipper's square corner velocity in mm/s.
    square_corner: f64,
    corners: Corners,
    /// With [`Corners::Jerk`]: the most the velocity of Z and of the
    /// filament changes at once, in mm/s (`max_jerk_z`, `max_jerk_e`,
    /// `M205 Z`/`E`); infinite without a limit.
    jerk_ze: [f64; 2],
    /// The share of the acceleration a move may use to reach its top speed
    /// without cruising: 1 - `minimum_cruise_ratio` for Klipper, else 1.
    reach: f64,
}

/// Klipper's corners with the square corner velocity `v` (mm/s) at the
/// acceleration `accel` (mm/s²). The square corner velocity is the speed of
/// a 90° corner; with v² = a * r ([`Machine::corner`]) and
/// r = d * sin(45°) / (1 - sin(45°)) = d / (sqrt(2) - 1), that is a
/// deviation d = v² * (sqrt(2) - 1) / a.
fn klipper_corners(v: f64, accel: f64) -> Corners {
    Corners::Deviation(klipper_deviation(v, accel))
}

/// Klipper's junction deviation in mm for the square corner velocity `v`
/// (mm/s) at the acceleration `accel` (mm/s²), see [`klipper_corners`].
fn klipper_deviation(v: f64, accel: f64) -> f64 {
    v * v * (2.0_f64.sqrt() - 1.0) / accel
}

impl Machine {
    /// The printer the settings describe.
    fn of(settings: &Settings) -> Self {
        let limit = |value: f64| if value > 0.0 { value } else { f64::INFINITY };
        let klipper = settings.flavor == Flavor::Klipper;
        let mut extruding = settings
            .acceleration
            .min(limit(settings.max_accel_extruding));
        let mut travel = settings.acceleration.min(limit(settings.max_accel_travel));
        let mut velocity = f64::INFINITY;
        let mut caps = [
            limit(settings.max_accel_extruding),
            limit(settings.max_accel_travel),
        ];
        let corners = if klipper {
            caps = [caps[0].min(caps[1]); 2];
            // Klipper has one acceleration and one speed limit of the
            // nozzle, whatever the direction.
            extruding = extruding.min(travel);
            travel = extruding;
            velocity = limit(settings.max_speed_x).min(limit(settings.max_speed_y));
            klipper_corners(settings.square_corner_velocity, extruding)
        } else if settings.junction_deviation > 0.0 {
            Corners::Deviation(settings.junction_deviation)
        } else {
            let jerk = |max: f64| settings.jerk.min(limit(max));
            Corners::Jerk([jerk(settings.max_jerk_x), jerk(settings.max_jerk_y)])
        };
        Self {
            extruding,
            travel,
            caps,
            velocity,
            klipper,
            retract: if klipper {
                f64::INFINITY
            } else {
                limit(settings.max_accel_retracting)
            },
            square_corner: settings.square_corner_velocity,
            jerk_ze: [limit(settings.max_jerk_z), limit(settings.max_jerk_e)],
            max_speed: [
                settings.max_speed_x,
                settings.max_speed_y,
                settings.max_speed_z,
                settings.max_speed_e,
            ]
            .map(limit),
            max_accel: [
                settings.max_accel_x,
                settings.max_accel_y,
                settings.max_accel_z,
                settings.max_accel_e,
            ]
            .map(limit),
            corners,
            reach: if klipper {
                1.0 - settings.minimum_cruise_ratio
            } else {
                1.0
            },
        }
    }

    /// Klipper's acceleration `accel` (mm/s²) for all moves; the corners
    /// follow it.
    fn set_klipper_accel(&mut self, accel: f64) {
        self.extruding = accel;
        self.travel = accel;
        self.corners = klipper_corners(self.square_corner, accel);
    }

    /// The acceleration `accel` (mm/s²) as the writer sets it between paths
    /// ([`Writer::set_accel`]): `M204 S` for all moves on Marlin,
    /// `SET_VELOCITY_LIMIT ACCEL` on Klipper; at most the caps, as the
    /// estimate of the layers takes it ([`Machine::asked_accel`]).
    fn writer_accel(&mut self, accel: f64) {
        if self.klipper {
            self.set_klipper_accel(accel.min(self.caps[0]));
        } else {
            self.extruding = accel.min(self.caps[0]);
            self.travel = accel.min(self.caps[1]);
        }
    }

    /// Applies `M<code>` with the numbers of its words (`value`) as the
    /// firmware would, as the Marlin documentation describes them: `M201`
    /// sets the highest acceleration and `M203` the highest speed of X, Y,
    /// Z and E; `M204` the acceleration of printing (`P`), travel (`T`) or
    /// both (`S`), and of retraction (`R`); `M205` the junction deviation
    /// (`J`) or the jerk of X, Y, Z and E (`X`, `Y`, `Z`, `E`). Klipper
    /// knows only `M204`: `S`, or the smaller of `P` and `T` when both are
    /// given. Other codes and values of 0 or less change nothing.
    // ponytail: the lowest feed rates (`M205 S`/`T`) are not modelled;
    // `M205 X` and `Y` set the jerk of their axis only on a printer whose
    // corners go by jerk (`junction_deviation` = 0), as on Marlin with
    // classic jerk, and the jerk of Z and E counts only there; `M205 J`
    // switches to junction deviation.
    fn limit_command(&mut self, code: u32, value: &dyn Fn(char) -> Option<f64>) {
        let given = |letter: char| value(letter).filter(|&v| v > 0.0);
        let axes = ['X', 'Y', 'Z', 'E'];
        match code {
            201 | 203 if !self.klipper => {
                let limits = if code == 201 {
                    &mut self.max_accel
                } else {
                    &mut self.max_speed
                };
                for (limit, &axis) in limits.iter_mut().zip(&axes) {
                    if let Some(v) = given(axis) {
                        *limit = v;
                    }
                }
            }
            204 if self.klipper => {
                let both = given('P').zip(given('T')).map(|(p, t)| p.min(t));
                if let Some(accel) = given('S').or(both) {
                    self.set_klipper_accel(accel);
                }
            }
            204 => {
                if let Some(s) = given('S') {
                    self.extruding = s;
                    self.travel = s;
                }
                if let Some(p) = given('P') {
                    self.extruding = p;
                }
                if let Some(t) = given('T') {
                    self.travel = t;
                }
                if let Some(r) = given('R') {
                    self.retract = r;
                }
            }
            205 if !self.klipper => {
                if let Some(j) = given('J') {
                    self.corners = Corners::Deviation(j);
                } else if let Corners::Jerk(jerk) = &mut self.corners {
                    for (jerk, axis) in jerk.iter_mut().zip(['X', 'Y']) {
                        if let Some(v) = given(axis) {
                            *jerk = v;
                        }
                    }
                }
                for (jerk, axis) in self.jerk_ze.iter_mut().zip(['Z', 'E']) {
                    if let Some(v) = given(axis) {
                        *jerk = v;
                    }
                }
            }
            _ => {}
        }
    }

    /// Applies Klipper's `SET_VELOCITY_LIMIT` with the numbers of its
    /// parameters (`value`), as the Klipper documentation describes them:
    /// `VELOCITY` and `ACCEL` of the nozzle, `SQUARE_CORNER_VELOCITY` and
    /// `MINIMUM_CRUISE_RATIO`. Does nothing on Marlin.
    fn set_velocity_limit(&mut self, value: &dyn Fn(&str) -> Option<f64>) {
        if !self.klipper {
            return;
        }
        if let Some(v) = value("VELOCITY").filter(|&v| v > 0.0) {
            self.velocity = v;
        }
        if let Some(v) = value("SQUARE_CORNER_VELOCITY").filter(|&v| v >= 0.0) {
            self.square_corner = v;
        }
        if let Some(r) = value("MINIMUM_CRUISE_RATIO").filter(|r| (0.0..1.0).contains(r)) {
            self.reach = 1.0 - r;
        }
        let accel = value("ACCEL").filter(|&a| a > 0.0);
        self.set_klipper_accel(accel.unwrap_or(self.extruding));
    }

    /// The speed (mm/s) and acceleration (mm/s²) of move `m`: as asked and
    /// as `acceleration` says, slowed so that no axis exceeds its limits.
    /// An axis that moves `share` mm per mm of the move goes `share` times
    /// as fast as the move and accelerates `share` times as hard.
    // ponytail: limits per axis, not per motor (CoreXY and delta printers
    // limit their motors).
    fn limits(&self, m: &Move) -> (f64, f64) {
        let alone = m.axes[..3].iter().all(|&a| a == 0.0);
        let mut speed = if alone {
            m.speed
        } else {
            m.speed.min(self.velocity)
        };
        let mut accel = self.asked_accel(m);
        for (axis, &share) in m.axes.iter().enumerate() {
            let share = share.abs();
            if share <= 0.0 || (axis == 3 && self.klipper && !alone) {
                continue;
            }
            speed = speed.min(self.max_speed[axis] / share);
            accel = accel.min(self.max_accel[axis] / share);
        }
        (speed, accel)
    }

    /// The acceleration (mm/s²) in effect for move `m` before the limits
    /// per axis: what the G-code set for it, at most the cap of its kind of
    /// move, or the printer's acceleration for its kind. A move of the
    /// filament alone takes the retraction acceleration where one is set
    /// (`M204 R` on Marlin), whatever `M204 S` set.
    fn asked_accel(&self, m: &Move) -> f64 {
        if self.retract.is_finite() && m.axes[..3].iter().all(|&a| a == 0.0) {
            return self.retract;
        }
        let (default, cap) = if m.kind.is_some() {
            (self.extruding, self.caps[0])
        } else {
            (self.travel, self.caps[1])
        };
        m.accel.map_or(default, |asked| asked.min(cap))
    }

    /// The highest speed (mm/s) where move `a` turns into move `b`, which
    /// accelerate at `accel[0]` and `accel[1]` (mm/s², after the limits per
    /// axis); infinite when the corner does not slow the printer.
    ///
    /// With a deviation d the printer is thought to go round the circle
    /// that touches both moves and passes d from the corner, at the speed
    /// whose centripetal acceleration v² / r is `accel`. With θ the angle
    /// between the two moves at the corner (180° for going straight on),
    /// the centre lies r / sin(θ/2) from the corner, so d = r / sin(θ/2) - r
    /// and r = d * sin(θ/2) / (1 - sin(θ/2)); sin(θ/2) = sqrt((1 + u·w) / 2)
    /// for the unit directions u of `a` and w of `b`. The corner takes the
    /// slower of the two moves' a * d.
    ///
    /// Klipper derives d from its square corner velocity and the
    /// acceleration in effect ([`klipper_corners`]), so each move has the d
    /// of the acceleration the G-code set for it ([`Machine::asked_accel`]):
    /// a 90° corner goes at the square corner velocity whatever the
    /// acceleration, as Klipper's documentation defines it, and slower only
    /// where a limit per axis lowers a move's acceleration below that.
    /// Marlin's junction deviation is one d in mm for all moves.
    ///
    /// With jerk, the velocity of Z and of the filament each also changes
    /// by at most its own jerk where one is set: v * |a - b| along that
    /// axis per mm of the moves ([`Move::axes`]).
    fn corner(&self, a: &Move, b: &Move, accel: [f64; 2]) -> f64 {
        match self.corners {
            Corners::Jerk([x, y]) => {
                let change = distance(a.direction, b.direction);
                let flat = if change <= 1e-9 {
                    f64::INFINITY
                } else if x == y {
                    x / change
                } else {
                    // The velocity change v * (a - b) stays within the
                    // ellipse with the half axes `x` and `y`; for x = y the
                    // circle of the line above.
                    let dx = (a.direction[0] - b.direction[0]) / x;
                    let dy = (a.direction[1] - b.direction[1]) / y;
                    1.0 / (dx * dx + dy * dy).sqrt()
                };
                let mut v = flat;
                for (axis, jerk) in [2, 3].into_iter().zip(self.jerk_ze) {
                    let change = (a.axes[axis] - b.axes[axis]).abs();
                    if jerk.is_finite() && change > 1e-9 {
                        v = v.min(jerk / change);
                    }
                }
                v
            }
            Corners::Deviation(deviation) => {
                let (u, w) = (&a.axes, &b.axes);
                let lu = (u[0] * u[0] + u[1] * u[1] + u[2] * u[2]).sqrt();
                let lw = (w[0] * w[0] + w[1] * w[1] + w[2] * w[2]).sqrt();
                if lu <= 0.0 || lw <= 0.0 {
                    // ponytail: the head stands while the filament moves
                    // alone, so it comes to rest before and after.
                    return 0.0;
                }
                let dot = (u[0] * w[0] + u[1] * w[1] + u[2] * w[2]) / (lu * lw);
                let half = ((1.0 + dot) / 2.0).clamp(0.0, 1.0);
                if half >= 1.0 - 1e-12 {
                    return f64::INFINITY;
                }
                let sine = half.sqrt();
                let deviation_of = |m: &Move| {
                    if self.klipper {
                        klipper_deviation(self.square_corner, self.asked_accel(m))
                    } else {
                        deviation
                    }
                };
                let reach = (accel[0] * deviation_of(a)).min(accel[1] * deviation_of(b));
                (reach * sine / (1.0 - sine)).sqrt()
            }
        }
    }
}

/// The machine limits of the settings as commands for the start of the
/// G-code (`emit_machine_limits`). Marlin: `M201` and `M203` with the
/// limits per axis that are set, `M204` with the accelerations of printing
/// and travel (and retraction, if `max_accel_retracting` is set) and
/// `M205` with the jerk of X and Y (and of Z and E where set) or
/// `junction_deviation`. Klipper:
/// `SET_VELOCITY_LIMIT` with the speed limit of the nozzle (the smaller of
/// `max_speed_x` and `max_speed_y`, if set), the acceleration, the
/// `square_corner_velocity` and the `minimum_cruise_ratio`.
// ponytail: Klipper's limits of Z and of the filament alone stay those of
// `printer.cfg`; `SET_VELOCITY_LIMIT` cannot change them.
fn machine_limits(settings: &Settings) -> String {
    let machine = Machine::of(settings);
    if machine.klipper {
        let mut line = String::from("SET_VELOCITY_LIMIT");
        if machine.velocity.is_finite() {
            let _ = write!(line, " VELOCITY={}", machine.velocity);
        }
        return format!(
            "{line} ACCEL={} SQUARE_CORNER_VELOCITY={} MINIMUM_CRUISE_RATIO={} ; machine limits [mm/s, mm/s²]\n",
            machine.extruding, settings.square_corner_velocity, settings.minimum_cruise_ratio
        );
    }
    let words = |values: [f64; 4]| {
        let mut words = String::new();
        for (letter, value) in ['X', 'Y', 'Z', 'E'].into_iter().zip(values) {
            if value > 0.0 {
                let _ = write!(words, " {letter}{value}");
            }
        }
        words
    };
    let mut out = String::new();
    let accel = words([
        settings.max_accel_x,
        settings.max_accel_y,
        settings.max_accel_z,
        settings.max_accel_e,
    ]);
    if !accel.is_empty() {
        let _ = writeln!(out, "M201{accel} ; max acceleration per axis [mm/s²]");
    }
    let speed = words([
        settings.max_speed_x,
        settings.max_speed_y,
        settings.max_speed_z,
        settings.max_speed_e,
    ]);
    if !speed.is_empty() {
        let _ = writeln!(out, "M203{speed} ; max feed rate per axis [mm/s]");
    }
    if machine.retract.is_finite() {
        let _ = writeln!(
            out,
            "M204 P{} R{} T{} ; acceleration of printing, retraction and travel [mm/s²]",
            machine.extruding, machine.retract, machine.travel
        );
    } else {
        let _ = writeln!(
            out,
            "M204 P{} T{} ; acceleration of printing and travel [mm/s²]",
            machine.extruding, machine.travel
        );
    }
    let _ = match machine.corners {
        Corners::Deviation(deviation) => {
            writeln!(out, "M205 J{deviation} ; junction deviation [mm]")
        }
        Corners::Jerk([x, y]) => {
            let mut words = format!("M205 X{x} Y{y}");
            for (letter, jerk) in ['Z', 'E'].into_iter().zip(machine.jerk_ze) {
                if jerk.is_finite() {
                    let _ = write!(words, " {letter}{jerk}");
                }
            }
            writeln!(out, "{words} ; jerk [mm/s]")
        }
    };
    out
}

/// Time in seconds the moves take on `machine` when the printer starts and
/// ends at rest.
#[cfg(test)]
fn planned_time(moves: &[Move], machine: &Machine) -> f64 {
    move_times(moves, machine).iter().sum()
}

/// Time in seconds every move takes on `machine`, starting and ending at
/// rest.
///
/// Every move is slowed to the limits of its axes ([`Machine::limits`]).
/// The speeds where moves meet are limited three ways: by the speeds of
/// the moves, by the corner ([`Machine::corner`]), and by what the
/// neighbouring moves can reach or shed over their length. Each move then
/// accelerates, cruises and brakes; with Klipper's `minimum_cruise_ratio`
/// a move reaches only the top speed it would with that share less of its
/// acceleration, which leaves at least that share of it for cruising.
fn move_times(moves: &[Move], machine: &Machine) -> Vec<f64> {
    let limits: Vec<(f64, f64)> = moves.iter().map(|m| machine.limits(m)).collect();
    let reachable =
        |from: f64, i: usize| (from * from + 2.0 * limits[i].1 * moves[i].length).sqrt();
    // junction[i] is the speed at the start of move i; both ends are at rest.
    let mut junction = vec![0.0; moves.len() + 1];
    for i in 1..moves.len() {
        let ((speed_a, accel_a), (speed_b, accel_b)) = (limits[i - 1], limits[i]);
        let corner = machine.corner(&moves[i - 1], &moves[i], [accel_a, accel_b]);
        junction[i] = speed_a.min(speed_b).min(corner);
    }
    for i in 0..moves.len() {
        junction[i + 1] = junction[i + 1].min(reachable(junction[i], i));
    }
    for i in (0..moves.len()).rev() {
        junction[i] = junction[i].min(reachable(junction[i + 1], i));
    }
    moves
        .iter()
        .zip(&limits)
        .enumerate()
        .map(|(i, (m, &(speed, accel)))| {
            let (start, end) = (junction[i], junction[i + 1]);
            // Highest speed when accelerating from `start` and braking to
            // `end` without cruising.
            let mut peak = ((2.0 * accel * m.length + start * start + end * end) / 2.0).sqrt();
            // ponytail: the lower top speed of short moves does not lower
            // the speeds where they meet their neighbours.
            if machine.reach < 1.0 {
                let reach = accel * machine.reach;
                let short = ((2.0 * reach * m.length + start * start + end * end) / 2.0).sqrt();
                peak = short.max(start).max(end);
            }
            let peak = peak.min(speed);
            let ramps = (2.0 * peak * peak - start * start - end * end) / (2.0 * accel);
            (2.0 * peak - start - end) / accel + (m.length - ramps).max(0.0) / peak
        })
        .collect()
}

/// Like [`move_times`], where the machine changes along the way: `machine`
/// at first, then each of `changes` from its move on (tool change G-code
/// that sets limits). The printer comes to rest at every change.
fn timed(moves: &[Move], machine: &Machine, changes: &[(usize, Machine)]) -> Vec<f64> {
    let mut times = Vec::with_capacity(moves.len());
    let (mut from, mut current) = (0, machine);
    for (at, next) in changes {
        times.extend(move_times(&moves[from..*at], current));
        (from, current) = (*at, next);
    }
    times.extend(move_times(&moves[from..], current));
    times
}

struct Writer<'a> {
    settings: &'a Settings,
    out: String,
    position: Option<Point>,
    z: f64,
    feed: f64,
    /// Slot of the selected extruder in `retracted` and `filament`: its
    /// number with several extruders, otherwise 0.
    tool: usize,
    /// How the next retraction, wipe and Z hop go: as the settings of the
    /// path printed last say.
    retraction: Retraction,
    /// Per extruder: how its filament was pulled back, if it is.
    retracted: Vec<Option<Retraction>>,
    /// Per extruder: filament pushed through so far, in millimetres.
    filament: Vec<f64>,
    /// Of that, what went into the prime tower, in millimetres.
    tower: f64,
    /// Filament extruded since the last `G92 E0`; only used for absolute
    /// extrusion.
    e: f64,
    /// Every movement so far, for the time estimate.
    moves: Vec<Move>,
    /// Height of the nozzle; unknown before the first Z move.
    nozzle_z: Option<f64>,
    /// Where a lifted travel comes down instead of `z`: the start of the
    /// next rising loop in vase mode or of the next scarf joint.
    land: Option<f64>,
    /// The points of the line printed last, up to the nozzle, for wiping.
    trail: Vec<Point>,
    /// Temperature commands, tool selections and tool change G-code
    /// written between the moves, for the estimate.
    commands: Vec<Command>,
    /// Acceleration the G-code set last in mm/s², if it set any.
    accel: Option<f64>,
    /// Whether accelerations per line type are written: the plate, an
    /// object or a height range sets one ([`accelerations_set`]).
    accelerations: bool,
    /// The first move of Z and the first travel, which go from where the
    /// start G-code left the nozzle and so are not among `moves`; the
    /// estimate times them with the start G-code. The travel goes with the
    /// acceleration the writer set for it, if it set one.
    lead_in: (Option<f64>, Option<(Point, Option<f64>)>),
    /// The printer as the G-code so far leaves it, for the estimate: the
    /// limits of the start G-code and of the tool change G-code.
    machine: Machine,
    /// Where tool change G-code changed the limits: the number of moves
    /// before it and the machine from there on ([`timed`]).
    machines: Vec<(usize, Machine)>,
    /// Tool change G-code set the acceleration after the writer last did:
    /// the moves take that of `machine` until the writer sets one again.
    custom_accel: bool,
    /// The paths written: layer and path number, where their G-code
    /// starts and ends in `out` and what they print with.
    paths: Vec<(usize, usize, usize, usize, PathPreview)>,
    /// The layer and object being written (see [`Move`]).
    layer: usize,
    object: u32,
    /// Filament pushed through for each object so far, in millimetres.
    object_filament: BTreeMap<u32, f64>,
    /// Per extruder, its filament density over `filament_density`: 1
    /// without `filament_densities`.
    densities: Vec<f64>,
    /// The filament of [`Writer::filament`], of the tower and of each
    /// object, each millimetre times the density factor of its extruder.
    mass: f64,
    tower_mass: f64,
    object_mass: BTreeMap<u32, f64>,
    /// Where the nozzle of each extruder sits (`extruder_offsets`).
    offsets: Vec<(f64, f64)>,
}

/// G-code the writer writes between its moves that the estimate reads.
struct Command {
    /// The number of moves before it.
    at: usize,
    /// The acceleration the writer set last in mm/s², unless custom G-code
    /// set one since ([`Writer::custom_accel`]).
    accel: Option<f64>,
    text: String,
    /// For tool change G-code, whose moves and dwells take time: where the
    /// nozzle is (XY if known, and Z) and the feed rate in mm/s.
    toolchange: Option<(Option<Point>, f64, f64)>,
    /// For tool change G-code: where the writer travels after it, from
    /// wherever it left the nozzle, the height it comes back to and the
    /// acceleration the writer set for that travel, if it set one.
    back: Option<(Point, f64, Option<f64>)>,
}

/// How the filament is pulled back before a travel: the retraction, wipe
/// and Z hop of one set of settings.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Retraction {
    /// Filament pulled back, in millimetres; 0 for none.
    length: f64,
    /// Speed of pulling back, in mm/s.
    speed: f64,
    /// Speed of pushing forward again, in mm/s.
    restart_speed: f64,
    /// Filament pushed forward beyond what was pulled back, in millimetres.
    extra: f64,
    /// Lift of the nozzle during the travel, in millimetres.
    z_hop: f64,
    /// Way back along the line printed last while retracting, in
    /// millimetres.
    wipe: f64,
    /// Speed of the wipe, in mm/s.
    wipe_speed: f64,
    /// The layers on which the nozzle lifts: from this height ...
    lift_above: f64,
    /// ... up to this one (0 for no limit), in millimetres.
    lift_below: f64,
}

impl Retraction {
    /// The retraction of `settings`.
    fn of(settings: &Settings) -> Self {
        Self {
            length: settings.retraction_length,
            speed: settings.retraction_speed,
            restart_speed: if settings.deretraction_speed > 0.0 {
                settings.deretraction_speed
            } else {
                settings.retraction_speed
            },
            extra: settings.retract_restart_extra,
            z_hop: settings.z_hop,
            wipe: settings.wipe_distance,
            wipe_speed: if settings.wipe_speed > 0.0 {
                settings.wipe_speed
            } else {
                settings.travel_speed
            },
            lift_above: settings.z_hop_above,
            lift_below: settings.z_hop_below,
        }
    }
}

/// How far above everything printed so far the nozzle rises before it
/// goes over to the next object of a sequential print, in millimetres.
const OBJECT_CLEARANCE: f64 = 2.0;

/// What the layers hand on to the next one besides the printer's state.
#[derive(Debug, Clone, Copy, Default)]
struct Carry {
    /// Height of the highest layer printed so far.
    top: f64,
    /// A later object of a sequential print is being printed, after the
    /// first layer of the first one.
    later: bool,
    /// What the fan was last told, in percent.
    fan: f64,
    /// The extruder selected with `T<n>`, none before the first one.
    selected: Option<u32>,
    /// A tool change may have moved the nozzle away from the layer.
    restore_z: bool,
    /// The layer being written, counted from 0 over the whole print.
    number: usize,
    /// How many of the heights of `pause_heights` the print has paused at.
    paused: usize,
    /// How many of the heights of `colour_change_heights` it has passed.
    recoloured: usize,
    /// The temperature the nozzle was last set to for a filament.
    nozzle: f64,
}

/// What every layer needs from the whole print.
struct Context<'a> {
    values: &'a BTreeMap<String, String>,
    filament_area: f64,
    several: bool,
    absolute: bool,
    /// The print, for the speeds of its objects and their height ranges
    /// ([`Toolpaths::settings_on`]).
    toolpaths: &'a Toolpaths,
    /// The printer as the start G-code leaves it, for the time estimate.
    machine: Machine,
    /// The heights of `pause_heights`, lowest first.
    pauses: Vec<f64>,
    /// The heights of `colour_change_heights`, lowest first.
    colour_changes: Vec<f64>,
    /// Set to give up with [`GcodeError::Cancelled`].
    stop: Option<&'a AtomicBool>,
    /// The printer preset that fills in the custom G-code, if one is named.
    preset: Option<&'a Preset>,
    /// The extruder the print starts with.
    initial: u32,
    /// Whether the start G-code selects that extruder itself.
    start_selects: bool,
    /// The bed temperatures of the first layer and of the others: the
    /// highest of the filaments that print.
    bed: [f64; 2],
    /// The number of the last layer every extruder prints on.
    last_use: BTreeMap<u32, usize>,
}

impl Context<'_> {
    /// [`GcodeError::Cancelled`] once the stop flag is set.
    fn check(&self) -> Result<(), GcodeError> {
        match self.stop {
            Some(stop) if stop.load(Ordering::Relaxed) => Err(GcodeError::Cancelled),
            _ => Ok(()),
        }
    }
}

impl<'a> Writer<'a> {
    /// A writer in the same state, with nothing written or recorded yet,
    /// to try a layer out.
    fn fork(&self) -> Writer<'a> {
        Writer {
            settings: self.settings,
            out: String::new(),
            position: self.position,
            z: self.z,
            feed: self.feed,
            tool: self.tool,
            retraction: self.retraction,
            retracted: self.retracted.clone(),
            filament: self.filament.clone(),
            tower: self.tower,
            e: self.e,
            moves: Vec::new(),
            nozzle_z: self.nozzle_z,
            land: self.land,
            trail: self.trail.clone(),
            commands: Vec::new(),
            accel: self.accel,
            accelerations: self.accelerations,
            lead_in: self.lead_in,
            machine: self.machine,
            machines: Vec::new(),
            custom_accel: self.custom_accel,
            paths: Vec::new(),
            layer: self.layer,
            object: self.object,
            object_filament: BTreeMap::new(),
            densities: self.densities.clone(),
            mass: self.mass,
            tower_mass: self.tower_mass,
            object_mass: BTreeMap::new(),
            offsets: self.offsets.clone(),
        }
    }

    /// Where the nozzle is, as the G-code names it.
    fn gcode_position(&self) -> [f64; 3] {
        let (x, y) = self.at(self.position.unwrap_or_default());
        [x, y, self.nozzle_z.unwrap_or(self.z)]
    }

    /// The point `p` of the bed as the G-code names it for the selected
    /// extruder.
    fn at(&self, p: Point) -> (f64, f64) {
        // Filaments that share a nozzle share where it sits.
        let offset = (self.offsets.get(self.tool).or_else(|| self.offsets.first()))
            .copied()
            .unwrap_or_default();
        (
            p[0] + self.settings.bed_origin_x - offset.0,
            p[1] + self.settings.bed_origin_y - offset.1,
        )
    }

    /// The acceleration in force for the moves as far as the writer knows
    /// it: the one it set last, unless custom G-code set one since.
    fn writer_accel(&self) -> Option<f64> {
        self.accel.filter(|_| !self.custom_accel)
    }

    /// Sets the acceleration to `accel` (mm/s²) where it changes; nothing
    /// for `None`.
    fn set_accel(&mut self, accel: Option<f64>) {
        if let Some(a) = accel
            && self.accel != accel
        {
            let _ = match (self.settings.flavor, self.settings.dialect) {
                (Flavor::Klipper, _) => {
                    writeln!(self.out, "SET_VELOCITY_LIMIT ACCEL={a:.0}")
                }
                (_, Dialect::Marlin2 | Dialect::RepRapFirmware) => {
                    writeln!(self.out, "M204 P{a:.0} T{a:.0}")
                }
                (_, Dialect::Repetier) => writeln!(self.out, "M201 X{a:.0} Y{a:.0}"),
                (Flavor::Marlin, Dialect::Standard) => writeln!(self.out, "M204 S{a:.0}"),
            };
            self.accel = accel;
            self.custom_accel = false;
        }
    }

    /// Writes `text`, G-code that may set temperatures or select a tool,
    /// and keeps it for the estimate of heating.
    fn command(&mut self, text: String) {
        if !text.is_empty() {
            self.out.push_str(&text);
            self.commands.push(Command {
                at: self.moves.len(),
                accel: None,
                text,
                toolchange: None,
                back: None,
            });
        }
    }

    /// Writes `text`, the tool change G-code, and keeps it for the
    /// estimate, which also times its moves and dwells and the travel back
    /// to the print. Where it leaves the nozzle and at what feed rate is
    /// unknown afterwards. Limits it sets hold for the moves after it.
    fn toolchange(&mut self, text: String) {
        let feed = if self.feed > 0.0 {
            self.feed / 60.0
        } else {
            self.settings.travel_speed
        };
        let z = self.nozzle_z.unwrap_or(self.z);
        let accel = self.writer_accel();
        let mut before = self.machine;
        if let Some(a) = accel {
            before.writer_accel(a);
        }
        let after = estimate::machine_after_from(before, &text, self.settings);
        if after != before {
            if (after.extruding, after.travel) != (before.extruding, before.travel) {
                self.custom_accel = true;
            }
            self.machine = after;
            self.machines.push((self.moves.len(), after));
        }
        self.out.push_str(&text);
        self.commands.push(Command {
            at: self.moves.len(),
            accel,
            text,
            toolchange: Some((self.position, z, feed)),
            back: None,
        });
        self.position = None;
        self.feed = 0.0;
    }

    /// Returns the ` F...` word if the feed rate (mm/s) differs from the
    /// active one.
    fn feed_word(&mut self, speed: f64) -> String {
        let feed = (speed * 60.0).round();
        if feed == self.feed {
            String::new()
        } else {
            self.feed = feed;
            format!(" F{feed}")
        }
    }

    /// The ` E...` word for adding `amount` millimetres of filament.
    fn e_word(&mut self, amount: f64) -> String {
        if self.settings.extrusion_mode == ExtrusionMode::Absolute {
            self.e += amount;
            format!(" E{:.5}", self.e)
        } else {
            format!(" E{amount:.5}")
        }
    }

    /// Pulls the filament back as `retraction` says, unless it is already.
    fn retract(&mut self) {
        let r = self.retraction;
        if r.length > 0.0 && self.retracted[self.tool].is_none() {
            if self.settings.firmware_retraction {
                self.out.push_str("G10\n");
            } else {
                let f = self.feed_word(r.speed);
                let e = self.e_word(-r.length);
                let _ = writeln!(self.out, "G1{e}{f}");
            }
            self.retracted[self.tool] = Some(r);
            self.use_filament(-r.length);
            self.record([0.0, 0.0, 0.0, -1.0], r.length, r.speed, None);
        }
    }

    /// Pushes the filament forward again by as much as it was pulled back
    /// and the extra of that retraction, at its restart speed, whatever the
    /// settings of the next path say.
    fn unretract(&mut self) {
        if let Some(r) = self.retracted[self.tool].take() {
            let firmware = self.settings.firmware_retraction;
            let amount = match firmware {
                true => r.length,
                false => (r.length + r.extra).max(0.0),
            };
            if firmware {
                self.out.push_str("G11\n");
            } else {
                let f = self.feed_word(r.restart_speed);
                let e = self.e_word(amount);
                let _ = writeln!(self.out, "G1{e}{f}");
            }
            self.use_filament(amount);
            self.record([0.0, 0.0, 0.0, 1.0], amount, r.restart_speed, None);
        }
    }

    /// Makes `tool` the selected extruder. An extruder used for the first
    /// time starts with its filament not pulled back; one used before
    /// stays retracted until it extrudes.
    fn select(&mut self, tool: usize) {
        if tool >= self.retracted.len() {
            self.retracted.resize(tool + 1, None);
            self.filament.resize(tool + 1, 0.0);
        }
        self.tool = tool;
    }

    /// Counts `amount` mm of filament pushed through (pulled back if
    /// negative) by the selected extruder for the object being written.
    fn use_filament(&mut self, amount: f64) {
        self.filament[self.tool] += amount;
        *self.object_filament.entry(self.object).or_default() += amount;
        let mass = amount * self.density_factor(self.tool);
        self.mass += mass;
        *self.object_mass.entry(self.object).or_default() += mass;
    }

    /// The density of the filament of `tool` over `filament_density`.
    fn density_factor(&self, tool: usize) -> f64 {
        self.densities.get(tool).copied().unwrap_or(1.0)
    }

    /// Records a move of `length` mm at `speed` for the time estimate; `axes`
    /// says how far X, Y, Z and the filament go per mm of it.
    fn record(&mut self, axes: [f64; 4], length: f64, speed: f64, kind: Option<PathKind>) {
        if length > 0.0 {
            self.moves.push(Move {
                direction: [axes[0], axes[1]],
                axes,
                length,
                speed,
                tool: self.tool,
                kind,
                accel: self.writer_accel(),
                layer: self.layer,
                object: self.object,
            });
        }
    }

    fn move_z(&mut self, z: f64) {
        let f = self.feed_word(self.settings.travel_speed);
        let _ = writeln!(self.out, "G1 Z{z:.3}{f}");
        if let Some(from) = self.nozzle_z.replace(z) {
            let up = if z < from { -1.0 } else { 1.0 };
            self.record(
                [0.0, 0.0, up, 0.0],
                (z - from).abs(),
                self.settings.travel_speed,
                None,
            );
        } else {
            self.lead_in.0 = Some(z);
        }
    }

    /// Moves without extruding, past the corners `via` if the way stays
    /// over the part. `inside` says that it does, where a little oozing
    /// does no harm and retraction is skipped.
    fn travel(&mut self, via: &[Point], to: Point, inside: bool) {
        let accel = travel_acceleration(self.settings);
        self.set_accel(self.accelerations.then_some(accel));
        if inside {
            for &corner in via {
                self.go(corner);
            }
        }
        // A travel that leaves the part over corners (a hop from one island
        // to another, see `Path::travel`) goes over them after retracting.
        let length = self.position.map_or(f64::INFINITY, |from| {
            let corners = if inside { &[][..] } else { via };
            let mut last = from;
            let mut sum = 0.0;
            for &p in corners.iter().chain(std::iter::once(&to)) {
                sum += distance(last, p);
                last = p;
            }
            sum
        });
        if length < 1e-4 {
            return;
        }
        let long =
            self.position.is_some() && !inside && length >= self.settings.retraction_min_travel;
        let r = self.retraction;
        let lifts =
            self.z >= r.lift_above - 1e-9 && (r.lift_below <= 0.0 || self.z <= r.lift_below + 1e-9);
        let hop = long && r.z_hop > 0.0 && r.length > 0.0 && lifts;
        if long {
            self.wipe_and_retract();
        }
        if hop {
            let first = match inside {
                false => via.first().copied().unwrap_or(to),
                true => to,
            };
            self.lift(self.z + self.retraction.z_hop, first);
        }
        if !inside {
            for &corner in via {
                self.go(corner);
            }
        }
        // The travel is recorded between the hop moves, where it happens,
        // from where a wipe or the last corner left the nozzle.
        let length = self.position.map_or(length, |from| distance(from, to));
        let direction = self
            .position
            .filter(|_| length > 0.0)
            .map(|from| [(to[0] - from[0]) / length, (to[1] - from[1]) / length]);
        let f = self.feed_word(self.settings.travel_speed);
        let (x, y) = self.at(to);
        let _ = writeln!(self.out, "G0 X{x:.3} Y{y:.3}{f}");
        self.trail.clear();
        if let Some([x, y]) = direction {
            self.record([x, y, 0.0, 0.0], length, self.settings.travel_speed, None);
        }
        // Back from wherever tool change G-code just before left the nozzle;
        // the estimate times it.
        let (moves, accel) = (self.moves.len(), self.writer_accel());
        if self.position.is_none()
            && let Some(change) = self.commands.last_mut()
            && change.toolchange.is_some()
            && change.back.is_none()
            && change.at == moves
        {
            change.back = Some((to, self.z, accel));
        } else if self.position.is_none() && self.lead_in.1.is_none() {
            // From where the start G-code left the nozzle.
            self.lead_in.1 = Some((to, accel));
        }
        if hop {
            self.move_z(self.land.unwrap_or(self.z));
        }
        self.position = Some(to);
    }

    /// Like [`Writer::extrude`], and the nozzle rises to `z` on the way.
    fn extrude_rising(
        &mut self,
        to: Point,
        z: f64,
        filament_per_mm: f64,
        speed: f64,
        kind: PathKind,
    ) {
        let Some(from) = self.position else { return };
        let length = distance(from, to);
        if length < 1e-4 {
            return;
        }
        self.unretract();
        let e = length * filament_per_mm;
        let f = self.feed_word(speed);
        let word = self.e_word(e);
        let (x, y) = self.at(to);
        let _ = writeln!(self.out, "G1 X{x:.3} Y{y:.3} Z{z:.3}{word}{f}");
        self.count(e, kind);
        let rise = self.nozzle_z.map_or(0.0, |below| (z - below) / length);
        let axes = [
            (to[0] - from[0]) / length,
            (to[1] - from[1]) / length,
            rise,
            filament_per_mm,
        ];
        self.record(axes, length, speed, Some(kind));
        self.position = Some(to);
        self.nozzle_z = Some(z);
        self.extend_trail(from, to);
    }

    /// Counts `e` mm of filament extruded for a line of `kind`.
    fn count(&mut self, e: f64, kind: PathKind) {
        self.use_filament(e);
        if kind == PathKind::PrimeTower {
            self.tower += e;
            self.tower_mass += e * self.density_factor(self.tool);
        }
    }

    /// A straight move without extrusion, retraction or lift.
    /// Lifts the nozzle to `z` for a travel toward `toward`, as
    /// `z_hop_type` says.
    fn lift(&mut self, z: f64, toward: Point) {
        let settings = self.settings;
        let (Some(from), Some(below)) = (self.position, self.nozzle_z) else {
            return self.move_z(z);
        };
        let way = distance(from, toward);
        let rise = z - below;
        let (sin, cos) = slicer_core::polygon::sin_cos_degrees(settings.travel_slope);
        // Horizontal way per mm of rise.
        let run = cos / sin.max(1e-9);
        let f = self.feed_word(settings.travel_speed);
        match settings.z_hop_type {
            ZHopType::Slope if way >= 1e-3 && settings.travel_slope < 90.0 => {
                // Up within the first leg, steeper if it is too short.
                let along = (rise * run).min(way);
                let to = [
                    from[0] + (toward[0] - from[0]) * along / way,
                    from[1] + (toward[1] - from[1]) * along / way,
                ];
                let (x, y) = self.at(to);
                let _ = writeln!(self.out, "G1 X{x:.3} Y{y:.3} Z{z:.3}{f}");
                let length = (along * along + rise * rise).sqrt();
                let axes = [
                    (to[0] - from[0]) / length,
                    (to[1] - from[1]) / length,
                    rise / length,
                    0.0,
                ];
                self.record(axes, length, settings.travel_speed, None);
                self.position = Some(to);
                self.nozzle_z = Some(z);
                self.trail.clear();
            }
            ZHopType::Spiral if settings.travel_slope < 90.0 => {
                // One turn round a circle beside the start, its centre
                // toward the travel.
                let radius = rise * run / (2.0 * PI);
                let direction = match way >= 1e-3 {
                    true => [(toward[0] - from[0]) / way, (toward[1] - from[1]) / way],
                    false => [1.0, 0.0],
                };
                let (i, j) = (direction[0] * radius, direction[1] * radius);
                let _ = writeln!(self.out, "G2 Z{z:.3} I{i:.3} J{j:.3}{f}");
                let length = (rise * run).hypot(rise);
                self.record(
                    [0.0, 0.0, rise / length, 0.0],
                    length,
                    settings.travel_speed,
                    None,
                );
                self.nozzle_z = Some(z);
            }
            _ => self.move_z(z),
        }
    }

    fn go(&mut self, to: Point) {
        let Some(from) = self.position else { return };
        let length = distance(from, to);
        if length < 1e-4 {
            return;
        }
        let f = self.feed_word(self.settings.travel_speed);
        let (x, y) = self.at(to);
        let _ = writeln!(self.out, "G0 X{x:.3} Y{y:.3}{f}");
        self.trail.clear();
        let axes = [
            (to[0] - from[0]) / length,
            (to[1] - from[1]) / length,
            0.0,
            0.0,
        ];
        self.record(axes, length, self.settings.travel_speed, None);
        self.position = Some(to);
    }

    fn extrude(&mut self, to: Point, filament_per_mm: f64, speed: f64, kind: PathKind) {
        let Some(from) = self.position else { return };
        let length = distance(from, to);
        if length < 1e-4 {
            return;
        }
        self.unretract();
        let e = length * filament_per_mm;
        let f = self.feed_word(speed);
        let word = self.e_word(e);
        let (x, y) = self.at(to);
        let _ = writeln!(self.out, "G1 X{x:.3} Y{y:.3}{word}{f}");
        self.count(e, kind);
        let axes = [
            (to[0] - from[0]) / length,
            (to[1] - from[1]) / length,
            0.0,
            filament_per_mm,
        ];
        self.record(axes, length, speed, Some(kind));
        self.position = Some(to);
        self.extend_trail(from, to);
    }

    /// Like [`Writer::extrude_all`] without arcs, for a path that ramps its
    /// flow (`ramp`): every move is cut into equal pieces no longer than
    /// [`Ramp::piece`], each at the speed the ramp allows at its middle, so
    /// that q² of neighbouring pieces differs by at most the slope allows
    /// over the longer one, and from the line before or after the path by
    /// at most what it allows over half a piece. Neighbouring pieces at the
    /// same speed stay one move, so stretches at full speed keep their
    /// moves.
    fn extrude_ramped(
        &mut self,
        points: &[Point],
        filament_per_mm: f64,
        speed: f64,
        kind: PathKind,
        ramp: &Ramp,
    ) {
        let mut done = 0.0;
        for &to in points {
            let Some(from) = self.position else { return };
            let length = distance(from, to);
            if length < 1e-4 {
                continue;
            }
            // ponytail: a move longer than the piece length times
            // u32::MAX would not be cut finer; no bed is that large.
            let pieces = (length / ramp.piece).ceil().clamp(1.0, f64::from(u32::MAX)) as u32;
            let along = |k: u32| f64::from(k) / f64::from(pieces);
            let piece_speed = |k: u32| {
                let middle = (along(k) + along(k + 1)) / 2.0;
                ramp.speed_at(done + length * middle, speed)
            };
            let mut k = 0;
            while k < pieces {
                let v = piece_speed(k);
                let mut end = k + 1;
                while end < pieces && piece_speed(end) == v {
                    end += 1;
                }
                let point = if end == pieces {
                    to
                } else {
                    let t = along(end);
                    [
                        from[0] + (to[0] - from[0]) * t,
                        from[1] + (to[1] - from[1]) * t,
                    ]
                };
                self.extrude(point, filament_per_mm, v, kind);
                k = end;
            }
            done += length;
        }
    }

    /// Extrudes along `points` from where the nozzle is. With
    /// `arc_fitting`, runs of the points that lie on a circle become arcs,
    /// see [`fit_arc`]; the filament, the time estimate and the wipe trail
    /// stay those of the straight lines. Extrusion rate smoothing
    /// (`max_volumetric_extrusion_rate_slope`) turns arcs off, as its
    /// pieces need straight moves.
    fn extrude_all(&mut self, points: &[Point], filament_per_mm: f64, speed: f64, kind: PathKind) {
        let arcs =
            self.settings.arc_fitting && self.settings.max_volumetric_extrusion_rate_slope <= 0.0;
        let Some(start) = self.position.filter(|_| arcs) else {
            for &point in points {
                self.extrude(point, filament_per_mm, speed, kind);
            }
            return;
        };
        // The points the nozzle goes through; `extrude` skips shorter moves.
        let mut run = vec![start];
        for &point in points {
            if run
                .last()
                .is_some_and(|&last| distance(last, point) >= 1e-4)
            {
                run.push(point);
            }
        }
        let mut i = 0;
        while i + 1 < run.len() {
            // Grow the arc point by point for as long as it fits.
            // ponytail: greedy and rechecks the whole run at every step,
            // quadratic in the points of one arc.
            let mut found = None;
            let mut end = i + 3;
            while end < run.len() {
                match fit_arc(&run[i..=end], self.settings.arc_tolerance) {
                    Some(arc) => found = Some((end, arc)),
                    None => break,
                }
                end += 1;
            }
            let Some((end, (centre, clockwise))) = found else {
                self.extrude(run[i + 1], filament_per_mm, speed, kind);
                i += 1;
                continue;
            };
            self.unretract();
            let length: f64 = run[i..=end].windows(2).map(|p| distance(p[0], p[1])).sum();
            let e = length * filament_per_mm;
            let f = self.feed_word(speed);
            let word = self.e_word(e);
            let (from, to) = (run[i], run[end]);
            let (x, y) = self.at(to);
            // ponytail: I and J are taken from the exact start, not from the
            // start as rounded in the G-code; the two differ by at most
            // 0.0005 mm.
            let _ = writeln!(
                self.out,
                "{} X{x:.3} Y{y:.3} I{:.3} J{:.3}{word}{f}",
                if clockwise { "G2" } else { "G3" },
                centre[0] - from[0],
                centre[1] - from[1]
            );
            self.count(e, kind);
            for pair in run[i..=end].windows(2) {
                let d = distance(pair[0], pair[1]);
                let axes = [
                    (pair[1][0] - pair[0][0]) / d,
                    (pair[1][1] - pair[0][1]) / d,
                    0.0,
                    filament_per_mm,
                ];
                self.record(axes, d, speed, Some(kind));
                self.extend_trail(pair[0], pair[1]);
            }
            self.position = Some(to);
            i = end;
        }
    }

    /// Prints the closed loop through `points`, which starts at the first
    /// one, in the scarf joint `scarf` on a layer at height `z`: down to
    /// where the ramp starts, up along the ramp with the flow in proportion
    /// to the height above the layer below, round the rest of the loop at
    /// `z`, then over the ramp again at `z` with the flow that is missing
    /// there, so the loop gets the material of a plain one (times
    /// `scarf_joint_flow_ratio` on the ramp). The loop
    /// prints at `speed`, both passes over the ramp at `ramp_speed` and
    /// without arcs.
    fn scarf_loop(
        &mut self,
        points: &[Point],
        scarf: Scarf,
        z: f64,
        filament_per_mm: f64,
        [speed, ramp_speed]: [f64; 2],
        kind: PathKind,
    ) {
        let mut corners = points.to_vec();
        corners.extend(points.first());
        let (ramp, rest) = scarf.split(&corners);
        let start = z - scarf.drop;
        if self.nozzle_z != Some(start) {
            self.move_z(start);
        }
        // How far below the layer the ramp is at distance `d` along it, and
        // the share of the full flow between distances `a` and `b`.
        let below = |d: f64| scarf.drop * (scarf.length - d) / scarf.length;
        let share = |a: f64, b: f64| 1.0 - (below(a) + below(b)) / (2.0 * scarf.height);
        let mut from = 0.0;
        for &(point, d) in &ramp {
            let flow = filament_per_mm * scarf.flow * share(from, d);
            self.extrude_rising(point, z - below(d), flow, ramp_speed, kind);
            from = d;
        }
        self.extrude_all(&rest, filament_per_mm, speed, kind);
        let mut from = 0.0;
        for &(point, d) in &ramp {
            let flow = filament_per_mm * scarf.flow * (1.0 - share(from, d));
            self.extrude(point, flow, ramp_speed, kind);
            from = d;
        }
    }

    /// Adds the move from `from` to `to` to the line printed last.
    // ponytail: only the last 64 points are kept; a wipe never needs more
    // than a few millimetres of the line.
    fn extend_trail(&mut self, from: Point, to: Point) {
        if self.trail.last() != Some(&from) {
            self.trail.clear();
            self.trail.push(from);
        }
        self.trail.push(to);
        if self.trail.len() > 128 {
            self.trail.drain(..64);
        }
    }

    /// Retracts while going back along the line printed last for
    /// `wipe_distance`, the filament pulled back in proportion to the way;
    /// a plain retraction without that setting or without a line.
    fn wipe_and_retract(&mut self) {
        let length = self.retraction.length;
        let wipe = self.retraction.wipe;
        let Some(start) = self.position else {
            return self.retract();
        };
        let pulled = self.retracted[self.tool].is_some();
        let firmware = self.settings.firmware_retraction;
        if wipe <= 0.0 || length <= 0.0 || pulled || firmware || self.trail.len() < 2 {
            return self.retract();
        }
        let mut legs = Vec::new();
        let (mut at, mut left) = (start, wipe);
        for &p in self.trail.iter().rev().skip(1) {
            let d = distance(at, p);
            if d >= left {
                legs.push([
                    at[0] + (p[0] - at[0]) * left / d,
                    at[1] + (p[1] - at[1]) * left / d,
                ]);
                left = 0.0;
                break;
            }
            legs.push(p);
            left -= d;
            at = p;
        }
        let total = wipe - left;
        if total < 1e-4 {
            return self.retract();
        }
        // A share pulled back in place first.
        let before = length * (self.settings.retract_before_wipe / 100.0).clamp(0.0, 1.0);
        if before > 0.0 {
            let f = self.feed_word(self.retraction.speed);
            let e = self.e_word(-before);
            let _ = writeln!(self.out, "G1{e}{f}");
            self.record([0.0, 0.0, 0.0, -1.0], before, self.retraction.speed, None);
        }
        let rest = length - before;
        let speed = self.retraction.wipe_speed;
        let mut from = start;
        for to in legs {
            let d = distance(from, to);
            if d < 1e-9 {
                continue;
            }
            let f = self.feed_word(speed);
            let e = match rest > 0.0 {
                true => self.e_word(-rest * d / total),
                false => String::new(),
            };
            let (x, y) = self.at(to);
            let _ = writeln!(self.out, "G1 X{x:.3} Y{y:.3}{e}{f}");
            let axes = [
                (to[0] - from[0]) / d,
                (to[1] - from[1]) / d,
                0.0,
                -rest / total,
            ];
            self.record(axes, d, speed, None);
            from = to;
        }
        self.retracted[self.tool] = Some(self.retraction);
        self.use_filament(-length);
        self.position = Some(from);
        self.trail.clear();
    }
}

/// Whether the closed line through `points` has a corner sharper than
/// `threshold` degrees (180 runs straight on, 90 is the corner of a
/// square). The angle at each corner is taken between the points `reach`
/// mm before and after it along the line, not between its own two sides:
/// a corner between sides longer than `reach` keeps its own angle, while
/// a corner rounded or cut into sides shorter than that counts with the
/// turn it makes within the stretch. A circle of radius r gets
/// 180° - reach / r (in radians) at each corner. The reach is at most a
/// quarter of the loop; sides shorter than 1e-6 mm are left out. The
/// cosine of each angle is compared with that of the threshold, from
/// `sin_cos_degrees`, so no inverse trigonometry decides the G-code.
fn has_sharp_corner(points: &[Point], threshold: f64, reach: f64) -> bool {
    let mut corners: Vec<Point> = Vec::with_capacity(points.len());
    for &p in points {
        if corners.last().is_none_or(|&q| distance(p, q) >= 1e-6) {
            corners.push(p);
        }
    }
    while corners.len() > 1 && distance(corners[0], corners[corners.len() - 1]) < 1e-6 {
        corners.pop();
    }
    let n = corners.len();
    if n < 3 {
        return false;
    }
    let sides: Vec<f64> = (0..n)
        .map(|i| distance(corners[i], corners[(i + 1) % n]))
        .collect();
    // Not `clamp`, which keeps NaN; the walk below needs a finite reach.
    let reach = reach.max(0.0).min(sides.iter().sum::<f64>() / 4.0);
    // The point `reach` mm along the line from corner `i`, forward with
    // `step` 1 and backward with `step` n - 1.
    let along = |i: usize, step: usize| -> Point {
        let (mut at, mut left) = (i, reach);
        loop {
            let next = (at + step) % n;
            let side = sides[if step == 1 { at } else { next }];
            if side >= left {
                let (p, q, t) = (corners[at], corners[next], left / side);
                return [p[0] + (q[0] - p[0]) * t, p[1] + (q[1] - p[1]) * t];
            }
            left -= side;
            at = next;
        }
    };
    let cos_threshold = sin_cos_degrees(threshold.clamp(0.0, 180.0)).1;
    (0..n).any(|i| {
        let (a, b, c) = (along(i, n - 1), corners[i], along(i, 1));
        let (u, v) = ([a[0] - b[0], a[1] - b[1]], [c[0] - b[0], c[1] - b[1]]);
        // The angle is below the threshold where its cosine is above.
        u[0] * v[0] + u[1] * v[1] > cos_threshold * distance(a, b) * distance(b, c)
    })
}

/// The scarf joint a closed wall loop starts and ends in (see
/// `Settings::seam_slope_type`).
#[derive(Debug, Clone, Copy, PartialEq)]
struct Scarf {
    /// Length of the ramp along the loop, in mm.
    length: f64,
    /// Number of equal steps of the ramp.
    steps: u32,
    /// How far below the layer the ramp starts, in mm.
    drop: f64,
    /// Height of the layer in mm, which the full flow fills.
    height: f64,
    /// Multiplier on the material of both passes over the ramp.
    flow: f64,
}

impl Scarf {
    /// The scarf joint of `path` on `layer` (counted from 0 as `index`)
    /// with the settings `own`, if it gets one: closed outer walls as
    /// `seam_slope_type` says (those around the outside run
    /// counter-clockwise, those of holes clockwise), closed inner walls
    /// also with `seam_slope_inner_walls`; never on the first layer or in
    /// vase mode. With `seam_slope_conditional` only loops without a corner
    /// sharper than `scarf_angle_threshold` that do not hang too far.
    fn of(own: &Settings, path: &Path, layer: &Layer, index: usize) -> Option<Self> {
        let wall = match path.kind {
            PathKind::OuterWall => true,
            PathKind::InnerWall => own.seam_slope_inner_walls,
            _ => false,
        };
        let drop = layer.height - own.seam_slope_start_height;
        if own.seam_slope_type == SeamSlopeType::None
            || !wall
            || !path.closed
            || index == 0
            || layer.spiral
            || own.spiral_vase
            || path.points.len() < 3
            || drop <= 0.0
            || own.seam_slope_conditional
                && (path.hanging
                    || has_sharp_corner(
                        &path.points,
                        own.scarf_angle_threshold,
                        path.width.unwrap_or(own.line_width),
                    ))
        {
            return None;
        }
        let wanted = own.seam_slope_type == SeamSlopeType::All || signed_area(&path.points) > 0.0;
        let length = match own.seam_slope_entire_loop {
            true => path.length(),
            false => own.seam_slope_min_length.min(path.length()),
        };
        (wanted && length >= 0.01).then_some(Self {
            length,
            steps: own.seam_slope_steps.max(1),
            drop,
            height: layer.height,
            flow: own.scarf_joint_flow_ratio,
        })
    }

    /// Splits the loop through `corners` (the first one again at the end)
    /// into the ramp, the points up to its length with their distances
    /// along the loop (at the corners and at the ends of the steps, the
    /// last at the full length), and the corners of the rest of the loop.
    /// A point of the ramp closer than 1e-4 mm to the one before, which the
    /// writer would skip, gives way to the later one.
    fn split(&self, corners: &[Point]) -> (Vec<(Point, f64)>, Vec<Point>) {
        let mut ramp: Vec<(Point, f64)> = Vec::new();
        let mut rest = Vec::new();
        let Some(&start) = corners.first() else {
            return (ramp, rest);
        };
        let mark = |k: u32| {
            if k == self.steps {
                self.length
            } else {
                self.length * f64::from(k) / f64::from(self.steps)
            }
        };
        let mut add = |point: Point, d: f64| {
            let near = |p: Point| distance(p, point) < 1e-4;
            match ramp.last_mut() {
                Some(last) if near(last.0) => *last = (point, d),
                None if near(start) => {}
                _ => ramp.push((point, d)),
            }
        };
        let (mut k, mut at) = (1, 0.0);
        for pair in corners.windows(2) {
            let (a, b) = (pair[0], pair[1]);
            let l = distance(a, b);
            while k <= self.steps && mark(k) <= at + l {
                let t = if l > 0.0 { (mark(k) - at) / l } else { 1.0 };
                add(
                    [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t],
                    mark(k),
                );
                k += 1;
            }
            at += l;
            if k <= self.steps {
                add(b, at);
            } else if at > self.length {
                rest.push(b);
            }
        }
        // Rounding may leave the full length just beyond the last corner.
        if k <= self.steps {
            add(start, self.length);
        }
        (ramp, rest)
    }
}

/// The circle through the first, middle and last of `points` if all the
/// points and the middles of the lines between them lie within `tolerance`
/// of it, the lines turn one way and go round its centre in that direction
/// by less than a full turn; at least three lines and a radius above
/// `tolerance` and at most 1000 mm. Returns the centre and whether the arc
/// runs clockwise.
fn fit_arc(points: &[Point], tolerance: f64) -> Option<(Point, bool)> {
    if points.len() < 4 {
        return None;
    }
    let first = points[0];
    let sub = |p: Point, q: Point| [p[0] - q[0], p[1] - q[1]];
    let cross = |a: Point, b: Point| a[0] * b[1] - a[1] * b[0];
    let b = sub(points[points.len() / 2], first);
    let c = sub(points[points.len() - 1], first);
    let d = 2.0 * cross(b, c);
    let (bb, cc) = (b[0] * b[0] + b[1] * b[1], c[0] * c[0] + c[1] * c[1]);
    let u = [(c[1] * bb - b[1] * cc) / d, (b[0] * cc - c[0] * bb) / d];
    let radius = (u[0] * u[0] + u[1] * u[1]).sqrt();
    if !radius.is_finite() || radius > 1000.0 || radius <= tolerance {
        return None;
    }
    let centre = [first[0] + u[0], first[1] + u[1]];
    let side = d.signum();
    let off = |p: Point| (distance(centre, p) - radius).abs() > tolerance;
    // Angle round the centre from the first point in the direction of the
    // arc, as a number from 0 to 4 that grows with the angle (a quarter turn
    // per unit), so that no trigonometry is needed.
    let start = sub(first, centre);
    let turn = |p: Point| {
        let v = sub(p, centre);
        let (x, y) = (start[0] * v[0] + start[1] * v[1], side * cross(start, v));
        match (x >= 0.0, y >= 0.0) {
            (true, true) => y / (x + y),
            (false, true) => 1.0 - x / (y - x),
            (false, false) => 2.0 + y / (x + y),
            (true, false) => 3.0 + x / (x - y),
        }
    };
    let mut angle = 0.0;
    for (k, pair) in points.windows(2).enumerate() {
        let middle = [
            (pair[0][0] + pair[1][0]) / 2.0,
            (pair[0][1] + pair[1][1]) / 2.0,
        ];
        let next = turn(pair[1]);
        if off(pair[1]) || off(middle) || next <= angle {
            return None;
        }
        angle = next;
        if let Some(&after) = points.get(k + 2)
            && side * cross(sub(pair[1], pair[0]), sub(after, pair[1])) < 0.0
        {
            return None;
        }
    }
    Some((centre, side < 0.0))
}

/// The custom G-code at the start of a layer: `before_layer_change_gcode`,
/// `layer_change_gcode` and `timelapse_gcode`, then `pause_gcode` if the
/// layer reaches a height of `pause_heights` the print has not paused at,
/// and `colour_change_gcode` likewise for `colour_change_heights`.
/// `filament_start_gcode` or `filament_end_gcode` (`name`) for the filament
/// of `extruder`, if set.
fn filament_gcode(
    w: &mut Writer,
    name: &'static str,
    extruder: u32,
    values: &BTreeMap<String, String>,
    preset: Option<&Preset>,
) -> Result<(), GcodeError> {
    let template = match name {
        "filament_start_gcode" => &w.settings.filament_start_gcode,
        _ => &w.settings.filament_end_gcode,
    };
    if !template.is_empty() {
        let mut values = values.clone();
        values.insert("extruder".to_owned(), extruder.to_string());
        w.command(fill(preset, template, name, &values, extruder)?);
    }
    Ok(())
}

fn layer_gcode(
    w: &mut Writer,
    carry: &mut Carry,
    layer: &Layer,
    context: &Context,
) -> Result<(), GcodeError> {
    let settings = w.settings;
    let mut values = context.values.clone();
    values.insert("layer_num".to_owned(), carry.number.to_string());
    values.insert("layer_z".to_owned(), format!("{:.3}", layer.z));
    let total = context.toolpaths.layers.len();
    values.insert("total_layer_count".to_owned(), total.to_string());
    let preset = context.preset;
    let extruder = carry.selected.unwrap_or(context.initial);
    if let Some(preset) = preset {
        let area = context.filament_area;
        let grams = w.filament.iter().sum::<f64>() * area / 1000.0 * settings.filament_density;
        preset.set_layer(carry.number, layer.z, grams);
        preset.set_position(w.gcode_position());
    }
    for (template, name) in [
        (
            &settings.before_layer_change_gcode,
            "before_layer_change_gcode",
        ),
        (&settings.layer_change_gcode, "layer_change_gcode"),
        (&settings.timelapse_gcode, "timelapse_gcode"),
    ] {
        if !template.is_empty() {
            w.command(fill(preset, template, name, &values, extruder)?);
        }
    }
    let reached = |heights: &[f64], done: &mut usize| {
        let count = (heights[*done..].iter())
            .take_while(|&&height| height <= layer.z + 1e-6)
            .count();
        *done += count;
        count > 0
    };
    if reached(&context.pauses, &mut carry.paused) {
        let pause = match (settings.pause_gcode.is_empty(), settings.flavor) {
            (false, _) => fill(
                preset,
                &settings.pause_gcode,
                "pause_gcode",
                &values,
                extruder,
            )?,
            (true, Flavor::Marlin) if settings.dialect == Dialect::RepRapFirmware => {
                "M226\n".to_owned()
            }
            (true, Flavor::Marlin) => "M601\n".to_owned(),
            (true, Flavor::Klipper) => "PAUSE\n".to_owned(),
        };
        w.command(pause);
    }
    if reached(&context.colour_changes, &mut carry.recoloured) {
        let change = match settings.colour_change_gcode.is_empty() {
            false => fill(
                preset,
                &settings.colour_change_gcode,
                "colour_change_gcode",
                &values,
                extruder,
            )?,
            true => "M600\n".to_owned(),
        };
        w.command(change);
    }
    Ok(())
}

/// Writes one layer. Extrusion runs at `slow` times its speed (1 for full
/// speed), see [`slowdown`]; the layer takes `time` seconds, from which
/// the fan of every path follows with the settings of its object, see
/// [`layer_fan`].
fn write_layer(
    w: &mut Writer,
    carry: &mut Carry,
    layer: &Layer,
    index: usize,
    context: &Context,
    (slow, time): (f64, f64),
) -> Result<(), GcodeError> {
    let settings = w.settings;
    // The fan is set at the start of the layer as the first path wants it
    // (bridges and overhangs aside).
    let first =
        layer
            .paths
            .iter()
            .find(|p| !p.points.is_empty())
            .map_or(Cow::Borrowed(settings), |p| {
                let own = context.toolpaths.settings_on(p, layer, settings);
                own.for_filament(p.extruder)
            });
    let start_fan = layer_fan(&first, index, time);
    let _ = writeln!(
        w.out,
        ";LAYER_CHANGE\n;Z:{:.3}\n;HEIGHT:{:.3}",
        layer.z, layer.height
    );
    layer_gcode(w, carry, layer, context)?;
    if index == 1 && !carry.later {
        let own = settings.for_filament(carry.selected.unwrap_or(context.initial));
        let mut temperatures = String::new();
        if own.nozzle_temp != own.nozzle_temp_first_layer {
            let _ = writeln!(temperatures, "M104 S{}", own.nozzle_temp);
        }
        carry.nozzle = own.nozzle_temp;
        let [first_bed, bed] = context.bed;
        if bed != first_bed {
            let _ = writeln!(temperatures, "M140 S{bed}");
        }
        w.command(temperatures);
    }
    if start_fan != carry.fan {
        carry.fan = start_fan;
        let _ = writeln!(w.out, "M106 S{:.0}", carry.fan * 2.55);
    }
    if context.absolute {
        // Start every layer at zero so the numbers stay short and exact.
        w.out.push_str("G92 E0\n");
        w.e = 0.0;
    }
    // In vase mode the outer wall of every island rises from where the
    // layer below ended; a layer that has more to print is printed flat.
    let rise_from = w.nozzle_z.filter(|_| layer.rises());
    // The first layer of the next object of a sequential print: up above
    // everything printed so far, across to where the layer starts, and down.
    if index == 0 && carry.top > 0.0 {
        carry.later = true;
        w.wipe_and_retract();
        let safe = (carry.top + OBJECT_CLEARANCE)
            .min(settings.max_print_height)
            .max(carry.top);
        w.move_z(safe);
        if !settings.printing_by_object_gcode.is_empty() {
            let mut values = context.values.clone();
            values.insert("max_layer_z".to_owned(), format!("{:.3}", carry.top));
            let template = &settings.printing_by_object_gcode;
            let extruder = carry.selected.unwrap_or(context.initial);
            let name = "printing_by_object_gcode";
            w.command(fill(context.preset, template, name, &values, extruder)?);
        }
        if let Some(&start) = layer.paths.iter().find_map(|p| p.points.first()) {
            w.travel(&[], start, true);
        }
    }
    carry.top = carry.top.max(layer.z);
    match rise_from {
        Some(from) => w.z = from,
        None => {
            if settings.retract_on_layer_change && w.position.is_some() {
                w.wipe_and_retract();
            }
            w.z = layer.z;
            w.move_z(layer.z);
        }
    }

    let ramps = match rise_from {
        None => ramps(settings, (layer, index), context, slow),
        Some(_) => Vec::new(),
    };
    let mut current_kind = None;
    // The object whose label is open.
    let mut open = None;
    for (number, path) in layer.paths.iter().enumerate() {
        let Some(&first) = path.points.first() else {
            continue;
        };
        context.check()?;
        if context.several && carry.selected != Some(path.extruder) {
            let next = path.extruder;
            if let Some(previous) = carry.selected {
                if let Some(preset) = context.preset {
                    preset.set_position(w.gcode_position());
                }
                filament_gcode(
                    w,
                    "filament_end_gcode",
                    previous,
                    context.values,
                    context.preset,
                )?;
                // Pulled back by the length for a change; pushed forward
                // by as much when this extruder prints again.
                let toolchange = settings.retraction_length_toolchange;
                if toolchange > 0.0 && w.retracted[w.tool].is_none() {
                    let usual = w.retraction.length;
                    w.retraction.length = toolchange;
                    w.retract();
                    w.retraction.length = usual;
                } else {
                    w.retract();
                }
                // With a nozzle per extruder the one put away cools down
                // while it waits, and is off once it has printed its last.
                // After `OozePrevention` of Orca Slicer (AGPL-3.0),
                // src/libslic3r/GCode.cpp, commit
                // 73b509bae6e2c43388be1c17ec69117b35bbc3fa.
                let cools = settings.ooze_prevention && !settings.single_extruder_multi_material;
                let after = layer.paths.get(number..).unwrap_or_default();
                if cools {
                    let again = context.last_use.get(&previous) > Some(&carry.number)
                        || after.iter().any(|p| p.extruder == previous);
                    let delta = settings.standby_temperature_delta;
                    let temperature = if !again {
                        Some(0.0)
                    } else if delta != 0.0 {
                        let put_away = settings.for_filament(previous);
                        let printing = if index == 0 && !carry.later {
                            put_away.nozzle_temp_first_layer
                        } else {
                            put_away.nozzle_temp
                        };
                        Some((printing + delta).max(0.0))
                    } else {
                        None
                    };
                    if let Some(t) = temperature {
                        // RepRapFirmware holds a tool that is not selected
                        // at its standby temperature (`R`).
                        w.command(if settings.dialect == Dialect::RepRapFirmware {
                            format!("G10 P{previous} R{t} S{t}\n")
                        } else {
                            format!("M104 T{previous} S{t}\n")
                        });
                    }
                }
                // Templates see the values of the filament changed to.
                let own = settings.for_filament(next);
                let theirs = settings.has_filament_values().then(|| {
                    let mut values = own.placeholder_values();
                    let [first_bed, bed] = context.bed;
                    values.insert("bed_temp_first_layer".to_owned(), first_bed.to_string());
                    values.insert("bed_temp".to_owned(), bed.to_string());
                    values
                });
                let mut values =
                    toolchange_values(theirs.as_ref().unwrap_or(context.values), previous, next);
                // What the support printed next soaks up need not be flushed.
                let soaked = slicer_fdm::soaked_up(after, layer.height, settings, |path| {
                    let own = context.toolpaths.settings_on(path, layer, settings);
                    slicer_fdm::Soak {
                        support: own.flush_into_support,
                        infill: own.flush_into_infill,
                        object: own.flush_into_objects,
                    }
                });
                if soaked > 0.0 {
                    values.insert(SOAKED_UP.to_owned(), soaked.to_string());
                }
                if context.preset.is_none() {
                    insert_flush_lengths(&mut values, settings, (previous, next), soaked);
                }
                let name = "toolchange_gcode";
                let template = &settings.toolchange_gcode;
                let mut block = fill(context.preset, template, name, &values, previous)?;
                let selected = match context.preset {
                    Some(_) => Preset::selects(&block, next),
                    None => selects_tool(template, "next_extruder"),
                };
                if !selected {
                    let _ = writeln!(block, "T{next}");
                }
                w.toolchange(block);
                if context.absolute {
                    w.out.push_str("G92 E0\n");
                    w.e = 0.0;
                }
                filament_gcode(
                    w,
                    "filament_start_gcode",
                    next,
                    context.values,
                    context.preset,
                )?;
                // Each filament its own pressure advance; one without
                // keeps what was set, as in Orca.
                if !settings.filament_pressure_advance.trim().is_empty()
                    && own.pressure_advance > 0.0
                {
                    w.command(pressure_advance(settings, own.pressure_advance));
                }
                // Heated to the temperature of the new filament before it
                // purges and prints; one that waited cooled down is always
                // waited for.
                let waited = cools && settings.standby_temperature_delta != 0.0;
                if settings.has_filament_values() || waited {
                    let temperature = if index == 0 && !carry.later {
                        own.nozzle_temp_first_layer
                    } else {
                        own.nozzle_temp
                    };
                    if waited || temperature != carry.nozzle {
                        w.command(if settings.dialect == Dialect::RepRapFirmware {
                            format!("G10 P{next} S{temperature}\nM116\n")
                        } else if waited {
                            format!("M109 T{next} S{temperature}\n")
                        } else {
                            format!("M109 S{temperature}\n")
                        });
                        carry.nozzle = temperature;
                    }
                }
                carry.restore_z = true;
            } else if !context.start_selects {
                w.command(format!("T{next}\n"));
                if !settings.filament_pressure_advance.trim().is_empty() {
                    let value = settings.for_filament(next).pressure_advance;
                    if value > 0.0 {
                        w.command(pressure_advance(settings, value));
                    }
                }
            }
            carry.selected = Some(next);
            w.select(next as usize);
        }
        w.object = path.object;
        let object = Some(path.object).filter(|&o| o != NO_OBJECT);
        if settings.label_objects && object != open {
            if let Some(o) = open {
                end_label(&mut w.out, settings, o);
            }
            if let Some(o) = object {
                start_label(&mut w.out, settings, o);
            }
            open = object;
        }
        // Paths of an object print with the fan, flow, speeds and
        // retraction of the object and the height range of the layer, all
        // others with the plate's; the travel after a path retracts as its
        // object says.
        let own = context.toolpaths.settings_on(path, layer, settings);
        let scarf = Scarf::of(own, path, layer, index);
        // The loops of further islands start down where the first one
        // started, a scarf joint below the layer; a lifted travel comes down
        // there.
        w.land = rise_from.or(scarf.map(|s| layer.z - s.drop));
        // An outer wall comes from inside the part.
        let inside = (own.wipe_before_external_loop
            && path.kind == PathKind::OuterWall
            && rise_from.is_none()
            && scarf.is_none())
        .then(|| inward(path, own.nozzle_diameter))
        .flatten();
        w.travel(&path.travel, inside.unwrap_or(first), path.travel_inside);
        w.land = None;
        if carry.restore_z {
            w.move_z(layer.z);
            carry.restore_z = false;
        }
        // ponytail: the nozzle comes straight down by a layer height onto
        // the start of the next island instead of ramping into it.
        if let Some(from) = rise_from
            && w.nozzle_z != Some(from)
        {
            w.move_z(from);
        }
        // Pushed forward inside the part, then over to the start.
        if inside.is_some() {
            w.unretract();
            w.go(first);
        }
        // The filament in use retracts and cools as it wants to.
        let filament = own.for_filament(path.extruder);
        w.retraction = Retraction::of(&filament);
        let wanted = match path.kind {
            PathKind::Bridge => filament.bridge_fan_speed,
            PathKind::OverhangWall | PathKind::OverhangWallFull => filament.overhang_fan_speed,
            PathKind::SupportInterface if filament.support_interface_fan_speed >= 0.0 => {
                filament.support_interface_fan_speed
            }
            _ => layer_fan(&filament, index, time),
        };
        if wanted != carry.fan {
            carry.fan = wanted;
            let _ = writeln!(w.out, "M106 S{:.0}", carry.fan * 2.55);
        }
        if current_kind != Some(path.kind) {
            current_kind = Some(path.kind);
            let _ = writeln!(w.out, ";TYPE:{}", label(path.kind));
            if !settings.change_extrusion_role_gcode.is_empty() {
                let mut values = context.values.clone();
                values.insert("extrusion_role".to_owned(), label(path.kind).to_owned());
                let template = &settings.change_extrusion_role_gcode;
                let name = "change_extrusion_role_gcode";
                let extruder = path.extruder;
                w.command(fill(context.preset, template, name, &values, extruder)?);
            }
        }
        let (filament_per_mm, speed) = path_feed(
            (settings, own),
            path,
            (layer, index),
            context.filament_area,
            slow,
        );
        let accel = path_acceleration(own, path.kind, index);
        w.set_accel(w.accelerations.then_some(accel));
        let begin = w.out.len();
        let preview = PathPreview {
            speed_mm_s: speed,
            flow_mm3_s: filament_per_mm * context.filament_area * speed,
            temperature_c: {
                let own = settings.for_filament(path.extruder);
                if index == 0 && !carry.later {
                    own.nozzle_temp_first_layer
                } else {
                    own.nozzle_temp
                }
            },
            fan_percent: carry.fan,
            acceleration_mm_s2: w.writer_accel(),
            extruder: path.extruder,
        };
        if let Some(from) = rise_from {
            // Z climbs in proportion to the length gone round.
            let mut corners: Vec<Point> = path.points.clone();
            corners.push(first);
            let total: f64 = corners.windows(2).map(|p| distance(p[0], p[1])).sum();
            let mut done = 0.0;
            for pair in corners.windows(2) {
                done += distance(pair[0], pair[1]);
                let z = from + (layer.z - from) * done / total.max(1e-9);
                w.extrude_rising(pair[1], z, filament_per_mm, speed, path.kind);
            }
            w.z = layer.z;
        } else if let Some(scarf) = scarf {
            let ramp = match own.scarf_joint_speed {
                limit if limit > 0.0 => {
                    slowed(speed_of(own, path, index).min(limit), slow, settings)
                }
                _ => speed,
            };
            w.scarf_loop(
                &path.points,
                scarf,
                layer.z,
                filament_per_mm,
                [speed, ramp],
                path.kind,
            );
        } else {
            let points = path_points(path, own.seam_gap);
            match ramps.get(number).copied().flatten() {
                Some(ramp) => w.extrude_ramped(&points, filament_per_mm, speed, path.kind, &ramp),
                None => w.extrude_all(&points, filament_per_mm, speed, path.kind),
            }
        }
        // The path starts with its first move in X or Y: the filament is
        // pushed forward (and a scarf joint goes down) right before it.
        let end = w.out.len();
        let mut begin = begin;
        while let Some(n) = w.out[begin..end].find('\n') {
            if w.out[begin..begin + n].contains(['X', 'Y']) {
                break;
            }
            begin += n + 1;
        }
        if begin < end {
            w.paths.push((carry.number, number, begin, end, preview));
        }
        if rise_from.is_none()
            && scarf.is_none()
            && own.wipe_on_loops
            && let Some(inside) = inward(path, own.nozzle_diameter)
        {
            w.go(inside);
        }
    }
    if let Some(o) = open {
        end_label(&mut w.out, settings, o);
    }
    Ok(())
}

/// Where a closed wall loop moves into the part at its end
/// (`wipe_on_loops`) and where an outer one has the filament pushed
/// forward before it (`wipe_before_external_loop`): `by` mm from its start, along the bisector of its
/// corner there. The part lies left of the way of every loop (outer
/// contours run counterclockwise, holes clockwise).
fn inward(path: &Path, by: f64) -> Option<Point> {
    let wall = matches!(path.kind, PathKind::OuterWall | PathKind::InnerWall);
    let points = &path.points;
    if !wall || !path.closed || path.width.is_some() || points.len() < 3 {
        return None;
    }
    let left = |a: Point, b: Point| {
        let d = distance(a, b);
        (d > 1e-9).then(|| [(a[1] - b[1]) / d, (b[0] - a[0]) / d])
    };
    let into = left(points[points.len() - 1], points[0])?;
    let out = left(points[0], points[1])?;
    let sum = [into[0] + out[0], into[1] + out[1]];
    let length = sum[0].hypot(sum[1]);
    (length > 1e-6).then(|| {
        [
            points[0][0] + by * sum[0] / length,
            points[0][1] + by * sum[1] / length,
        ]
    })
}

/// The points `path` extrudes to from its first one: the rest of them, and
/// back to the first for a closed path. A closed wall loop stops `gap` mm
/// short of that (`seam_gap`), unless it is too short for it.
fn path_points(path: &Path, gap: f64) -> Vec<Point> {
    let mut points = path.points[1..].to_vec();
    if path.closed {
        points.extend(path.points.first());
        let wall = matches!(path.kind, PathKind::OuterWall | PathKind::InnerWall);
        if wall && gap > 0.0 && path.length() > 4.0 * gap {
            let mut left = gap;
            while let [.., before, last] = points[..] {
                let d = distance(before, last);
                if d > left {
                    let t = (d - left) / d;
                    let end = points.len() - 1;
                    points[end] = [
                        before[0] + (last[0] - before[0]) * t,
                        before[1] + (last[1] - before[1]) * t,
                    ];
                    break;
                }
                left -= d;
                points.pop();
            }
        }
    }
    points
}

/// The filament per mm of `path` on `layer` (number `index`) and the speed
/// in mm/s it prints at: [`speed_of`] for the settings of its object and
/// layer (`own`), no faster than its volumetric limit ([`volume_limit`]),
/// then slowed by `slow` for `min_layer_time` as the plate (`settings`)
/// says.
fn path_feed(
    (settings, own): (&Settings, &Settings),
    path: &Path,
    (layer, index): (&Layer, usize),
    filament_area: f64,
    slow: f64,
) -> (f64, f64) {
    let filament_per_mm = filament_per_mm(settings, own, path, layer, filament_area);
    // `slow` stretches the speeds of all paths alike; it only slows down,
    // so the volumetric limit holds after it as well.
    let speed = volume_limited(
        speed_of(own, path, index),
        volume_limit(own, path, layer),
        filament_per_mm * filament_area,
    );
    (filament_per_mm, slowed(speed, slow, settings))
}

/// How the flow of a path ramps between those of the paths printed
/// right before and after it, for `max_volumetric_extrusion_rate_slope`
/// ([`ramps`]). The squared flow q² (mm⁶/s²) may change by at most `rise`
/// per mm of the path, as dq/dt <= S with dt = ds * A / q gives
/// d(q²) <= 2 * S * A * ds for a line of A mm³ per mm.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Ramp {
    /// q² of the path at its own speed.
    full: f64,
    /// The highest q² at the start of the path, coming from the paths
    /// before it, and at its end, going down to the paths after it.
    ends: [f64; 2],
    /// 2 * S * A: how much q² may change per mm.
    rise: f64,
    /// Length of the path in mm, as the writer extrudes it.
    length: f64,
    /// Filament volume per mm of the path, mm³.
    area: f64,
    /// Longest piece in mm the path is cut into where it ramps.
    piece: f64,
}

impl Ramp {
    /// The highest speed in mm/s at `s` mm along the path, which prints
    /// at `speed` where it does not ramp: the flow coming up from the start
    /// and going down to the end at the rate the slope allows.
    fn speed_at(&self, s: f64, speed: f64) -> f64 {
        let up = self.ends[0] + self.rise * s;
        let down = self.ends[1] + self.rise * (self.length - s).max(0.0);
        let q2 = up.min(down);
        if q2 >= self.full {
            speed
        } else {
            q2.max(0.0).sqrt() / self.area
        }
    }
}

/// The ramps of the paths of `layer` (number `index`) in the order of its
/// paths, for `max_volumetric_extrusion_rate_slope` (empty when that is
/// 0): `None` for a path that prints at its own speed all along.
///
/// Paths that follow each other without a move in between (the next one
/// starts where the last one ended, with the same extruder and no travel)
/// form a chain along which the flow q (mm³/s) changes by at most the
/// slope S per second. Where it would change faster, the faster path slows
/// down before the slower one and speeds up again after it, over as many
/// mm as q² needs to change at 2 * S * A per mm ([`Ramp`]). As in a
/// motion planner, a pass forwards gives each path the flow it can have at
/// its start, coming from the paths before, and a pass backwards the flow
/// at its end, going down to the paths after; in between the flow follows
/// the lower of the two lines, capped by the path's own. A travel, a tool
/// change or the end of the layer ends a chain: the printer stops
/// extruding there, and the next path starts at its own speed. With
/// `extrusion_rate_smoothing_external_perimeter_only` only outer and
/// overhang walls ramp; the other paths keep their speed and set the flow
/// the walls next to them ramp from and to.
// Scarf joints and the rising loops of vase mode take no part in chains:
// both are whole closed loops, which the nozzle travels to, so no chain
// runs into or out of them (Benchy with `overhang_speed = 15` and a slope
// of 2 takes 56 s longer with scarf joints on all walls as without).
// ponytail: the preview colours by speed show paths at their own speed.
fn ramps(
    settings: &Settings,
    (layer, index): (&Layer, usize),
    context: &Context,
    slow: f64,
) -> Vec<Option<Ramp>> {
    let slope = settings.max_volumetric_extrusion_rate_slope;
    if slope <= 0.0 {
        return Vec::new();
    }
    // What the chains need of each path that can ramp.
    struct Link {
        full: f64,
        rise: f64,
        length: f64,
        area: f64,
        ends: [Point; 2],
        extruder: u32,
    }
    let links: Vec<Option<Link>> = layer
        .paths
        .iter()
        .map(|path| {
            let &first = path.points.first()?;
            let own = context.toolpaths.settings_on(path, layer, settings);
            if Scarf::of(own, path, layer, index).is_some() {
                return None;
            }
            let (filament_per_mm, speed) = path_feed(
                (settings, own),
                path,
                (layer, index),
                context.filament_area,
                slow,
            );
            let area = filament_per_mm * context.filament_area;
            // The length the writer extrudes: it skips moves under 1e-4 mm.
            let (mut at, mut length) = (first, 0.0);
            for p in path_points(path, own.seam_gap) {
                let d = distance(at, p);
                if d >= 1e-4 {
                    length += d;
                    at = p;
                }
            }
            (area > 0.0 && speed > 0.0).then(|| Link {
                full: (speed * area).powi(2),
                rise: 2.0 * slope * area,
                length,
                area,
                ends: [first, at],
                extruder: path.extruder,
            })
        })
        .collect();
    // Whether path i follows path i - 1 without a move in between: the way
    // from the end of one over the corners of the travel to the start of
    // the next is shorter than the shortest move the writer makes.
    let joined = |i: usize| {
        if i == 0 || i >= links.len() {
            return false;
        }
        let (Some(a), Some(b)) = (&links[i - 1], &links[i]) else {
            return false;
        };
        let mut way = 0.0;
        let mut at = a.ends[1];
        for &p in layer.paths[i].travel.iter().chain([&b.ends[0]]) {
            way += distance(at, p);
            at = p;
        }
        a.extruder == b.extruder && way < 1e-4
    };
    let n = links.len();
    let mut start = vec![f64::INFINITY; n];
    let mut end = vec![f64::INFINITY; n];
    let mut carried = f64::INFINITY;
    for i in 0..n {
        let Some(link) = &links[i] else { continue };
        let from = if joined(i) { carried } else { f64::INFINITY };
        start[i] = from.min(link.full);
        carried = (start[i] + link.rise * link.length).min(link.full);
    }
    let mut carried = f64::INFINITY;
    for i in (0..n).rev() {
        let Some(link) = &links[i] else { continue };
        let to = if joined(i + 1) {
            carried
        } else {
            f64::INFINITY
        };
        end[i] = to.min(link.full);
        carried = (end[i] + link.rise * link.length).min(link.full);
    }
    let external = |kind: PathKind| {
        matches!(
            kind,
            PathKind::OuterWall | PathKind::OverhangWall | PathKind::OverhangWallFull
        )
    };
    let only_external = settings.extrusion_rate_smoothing_external_perimeter_only;
    links
        .iter()
        .enumerate()
        .map(|(i, link)| {
            let link = link.as_ref()?;
            if only_external && !external(layer.paths[i].kind) {
                return None;
            }
            (start[i] < link.full || end[i] < link.full).then_some(Ramp {
                full: link.full,
                ends: [start[i], end[i]],
                rise: link.rise,
                length: link.length,
                area: link.area,
                piece: settings.max_volumetric_extrusion_rate_slope_segment_length,
            })
        })
        .collect()
}

/// The extruders `layer` uses, ascending: those of its paths with more
/// than one extruder (`several`), otherwise the first.
fn layer_extruders(layer: &Layer, several: bool) -> Vec<u32> {
    if !several {
        return vec![0];
    }
    let mut used: Vec<u32> = layer
        .paths
        .iter()
        .filter(|p| !p.points.is_empty())
        .map(|p| p.extruder)
        .collect();
    used.sort_unstable();
    used.dedup();
    used
}

/// Name of object `object` (counted from 0) in the labels of the G-code.
fn object_name(object: u32) -> String {
    format!("object_{}", u64::from(object) + 1)
}

/// Starts the paths of `object` for the firmware to leave out on request.
fn start_label(out: &mut String, settings: &Settings, object: u32) {
    if settings.dialect == Dialect::Repetier {
        return;
    }
    let _ = match settings.flavor {
        Flavor::Klipper => writeln!(out, "EXCLUDE_OBJECT_START NAME={}", object_name(object)),
        Flavor::Marlin => writeln!(out, "M486 S{object}"),
    };
}

/// Ends the paths of `object` started with [`start_label`].
fn end_label(out: &mut String, settings: &Settings, object: u32) {
    if settings.dialect == Dialect::Repetier {
        return;
    }
    let _ = match settings.flavor {
        Flavor::Klipper => writeln!(out, "EXCLUDE_OBJECT_END NAME={}", object_name(object)),
        Flavor::Marlin => writeln!(out, "M486 S-1"),
    };
}

/// Announces the objects of the print to the firmware, for
/// `label_objects`: for Klipper every object with the convex hull of its
/// paths on the first layer it is printed on and the middle of that hull's
/// bounding box, for Marlin how many objects there are.
fn define_objects(out: &mut String, toolpaths: &Toolpaths, settings: &Settings) {
    let mut first: BTreeMap<u32, Vec<Point>> = BTreeMap::new();
    for layer in &toolpaths.layers {
        let mut here: BTreeMap<u32, Vec<Point>> = BTreeMap::new();
        for path in layer.paths.iter().filter(|p| p.object != NO_OBJECT) {
            if !first.contains_key(&path.object) {
                here.entry(path.object)
                    .or_default()
                    .extend_from_slice(&path.points);
            }
        }
        first.extend(here);
    }
    let origin = [settings.bed_origin_x, settings.bed_origin_y];
    match settings.flavor {
        Flavor::Marlin if settings.dialect == Dialect::Repetier => {}
        Flavor::Marlin => {
            if let Some(&last) = first.keys().next_back() {
                let _ = writeln!(out, "M486 T{}", u64::from(last) + 1);
            }
        }
        Flavor::Klipper => {
            for (object, points) in first {
                let hull = convex_hull(&points);
                let (lo, hi) = hull.iter().fold(
                    ([f64::INFINITY; 2], [f64::NEG_INFINITY; 2]),
                    |(lo, hi), p| {
                        (
                            [lo[0].min(p[0]), lo[1].min(p[1])],
                            [hi[0].max(p[0]), hi[1].max(p[1])],
                        )
                    },
                );
                let polygon: Vec<String> = hull
                    .iter()
                    .map(|p| format!("[{:.3},{:.3}]", p[0] + origin[0], p[1] + origin[1]))
                    .collect();
                let _ = writeln!(
                    out,
                    "EXCLUDE_OBJECT_DEFINE NAME={} CENTER={:.3},{:.3} POLYGON=[{}]",
                    object_name(object),
                    (lo[0] + hi[0]) / 2.0 + origin[0],
                    (lo[1] + hi[1]) / 2.0 + origin[1],
                    polygon.join(",")
                );
            }
        }
    }
}

/// The command that sets the pressure advance to `value`.
fn pressure_advance(settings: &Settings, value: f64) -> String {
    match (settings.flavor, settings.dialect) {
        (Flavor::Klipper, _) => format!("SET_PRESSURE_ADVANCE ADVANCE={value}\n"),
        (_, Dialect::RepRapFirmware) => format!("M572 D0 S{value}\n"),
        (_, Dialect::Repetier) => format!("M233 X{value} Y{value}\n"),
        (Flavor::Marlin, _) => format!("M900 K{value}\n"),
    }
}

/// The factor by which extrusion on `layer` slows down so that the layer
/// takes at least `min_layer_time`, 1 if it takes that long anyway or the
/// setting is off, and the time in seconds the layer then takes (0 when
/// neither `min_layer_time` nor `fan_layer_time` needs it). The layer is
/// tried out on copies of the writer: the time spent extruding is
/// stretched to fill the gap, and as acceleration makes slower moves gain
/// less than their speed says, the stretch is repeated a few times.
// ponytail: up to five trial runs of the layer; `min_print_speed` can keep
// a layer shorter than asked.
fn slowdown(
    w: &Writer,
    carry: Carry,
    layer: &Layer,
    index: usize,
    context: &Context,
) -> Result<(f64, f64), GcodeError> {
    let settings = w.settings;
    // A layer of several filaments cools as long as the slowest needs.
    let goal = if settings.filament_min_layer_time.trim().is_empty() {
        settings.min_layer_time
    } else {
        (layer.paths.iter())
            .map(|path| settings.for_filament(path.extruder).min_layer_time)
            .fold(0.0, f64::max)
    };
    let fan_by_time = std::iter::once(settings)
        .chain(context.toolpaths.own_settings())
        .any(|s| s.fan_layer_time > 0.0);
    if goal <= 0.0 && !fan_by_time {
        return Ok((1.0, 0.0));
    }
    let mut slow = 1.0;
    for tries in 1.. {
        let mut trial = w.fork();
        let mut carry = carry;
        // What the templates of a preset remember is taken back after the
        // trial.
        let remembered = context.preset.map(Preset::remember);
        // The fan takes no time; any layer time will do.
        let tried = write_layer(&mut trial, &mut carry, layer, index, context, (slow, 0.0));
        if let (Some(preset), Some(remembered)) = (context.preset, remembered) {
            preset.restore(remembered);
        }
        tried?;
        let times = timed(&trial.moves, &w.machine, &trial.machines);
        let total: f64 = times.iter().sum();
        let extruding: f64 = trial
            .moves
            .iter()
            .zip(&times)
            .filter(|(m, _)| m.kind.is_some())
            .map(|(_, t)| t)
            .sum();
        if total >= goal * 0.99 || extruding <= 0.0 || tries > 4 {
            return Ok((slow, total));
        }
        slow *= extruding / (goal - (total - extruding));
    }
    Ok((slow, 0.0))
}

/// Fan speed in percent of layer `index`, which takes `time` seconds: off
/// for the first `fan_off_layers`, then `fan_speed`, and for layers shorter
/// than `fan_layer_time` rising in proportion up to `fan_max_speed` at
/// `min_layer_time`. Below `full_fan_speed_layer` that much less as the
/// layer is short of it.
fn layer_fan(settings: &Settings, index: usize, time: f64) -> f64 {
    let limit = settings.fan_layer_time;
    let off = settings.fan_off_layers as usize;
    let fan = if index < off {
        0.0
    } else if limit <= 0.0 || time >= limit {
        settings.fan_speed
    } else {
        let shortest = settings.min_layer_time.min(limit);
        let t = ((limit - time) / (limit - shortest).max(1e-9)).clamp(0.0, 1.0);
        settings.fan_speed + (settings.fan_max_speed - settings.fan_speed) * t
    };
    // Layer `full` (counted from 1) is the first at full speed.
    let full = settings.full_fan_speed_layer as usize;
    if index >= off && index + 1 < full {
        fan * (index + 1 - off) as f64 / (full - off) as f64
    } else {
        fan
    }
}

/// `speed` slowed by `slow`, but not below `min_print_speed` unless it was
/// slower already.
fn slowed(speed: f64, slow: f64, settings: &Settings) -> f64 {
    if slow >= 1.0 {
        speed
    } else {
        (speed * slow).max(settings.min_print_speed.min(speed))
    }
}

/// The name of the output file for a model named `input_base` (without
/// its extension), as `filename_format` says; characters that no file name
/// may hold become `_`.
pub fn output_filename(
    settings: &Settings,
    input_base: &str,
    stats: &Stats,
) -> Result<String, GcodeError> {
    let mut values = settings.placeholder_values();
    values.insert("input_filename_base".to_owned(), input_base.to_owned());
    let total = stats.print_time_s.round().max(0.0) as u64;
    let time = format!("{}h{:02}m{:02}s", total / 3600, total / 60 % 60, total % 60);
    values.insert("print_time".to_owned(), time);
    let used = format!("{:.2}", stats.filament_length_mm);
    values.insert("used_filament_length".to_owned(), used);
    let name = expand(&settings.filename_format, "filename_format", &values)?;
    let name: String = (name.trim().chars())
        .map(|c| match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
            c if c.is_control() => '_',
            c => c,
        })
        .collect();
    Ok(name)
}

/// Converts toolpaths into a G-code file.
///
/// Extrusion is relative (`M83`) unless the settings ask for absolute
/// values (`M82`, reset with `G92 E0` on every layer). Every millimetre of path deposits a volume
/// of line width times layer height, so parallel lines one line width apart
/// fill a layer completely.
///
/// With more than one extruder (`extruder_count`) every path prints with its
/// own extruder. The first one is selected with `T<n>` before the first
/// move; at every later change the old extruder retracts, `toolchange_gcode`
/// follows, then `T<n>`, the travel to the next path and the move back to
/// the height of the layer (the custom G-code may have moved the nozzle).
///
/// On the layers of vase mode that rise ([`Layer::rises`]) the outer wall
/// of every island climbs from the height where the layer below ended to
/// that of its own layer, in proportion to the length gone round, without
/// a move of Z alone. With several islands the nozzle travels to the next
/// one as between any two paths (retracting and lifting as the settings
/// say), comes down to that starting height again there and climbs along
/// that loop as well.
///
/// With `max_volumetric_speed` every extruding move is slowed down so
/// that its line takes at most that much filament volume per second
/// ([`print_speed`]); the slowdown for `min_layer_time` only slows down
/// further.
///
/// The paths of objects with settings of their own
/// ([`Toolpaths::object_settings`]) print with their speeds (except on the
/// first layer), accelerations per line type (except on a first layer
/// with `first_layer_acceleration`), fan (`M106` only where the value
/// changes) and flow ratio, and the travel after one of their paths
/// retracts, wipes and lifts as its object says; the filament then goes
/// forward again by as much and as fast as it was pulled back. On the layers of a height range of an
/// object with values of its own ([`Toolpaths::range_settings`]) those of
/// the range count instead ([`Toolpaths::settings_on`]). Everything else
/// prints with `settings`.
// ponytail: the slowdown for `min_layer_time`, the shortest travel that
// retracts, bridge and ironing flow, the speed of travel and wipe and the
// acceleration of travel (also from one object to the next) stay the
// plate's; `fan_layer_time` of an object goes by the time of the whole
// layer, not of the object's part of it.
pub fn write_gcode(toolpaths: &Toolpaths, settings: &Settings) -> Result<Output, GcodeError> {
    write_gcode_with_progress(toolpaths, settings, &Progress::new())
}

/// Speed in mm/s at which a path of `kind` is printed on layer `layer`
/// (counted from 0).
pub fn path_speed(settings: &Settings, kind: PathKind, layer: usize) -> f64 {
    if layer == 0 {
        return settings.first_layer_speed;
    }
    match kind {
        PathKind::OuterWall => settings.outer_wall_speed,
        PathKind::OverhangWall => settings.overhang_speed,
        PathKind::OverhangWallFull if settings.overhang_speed_full > 0.0 => {
            settings.overhang_speed_full
        }
        PathKind::OverhangWallFull => settings.overhang_speed,
        PathKind::GapFill if settings.gap_infill_speed > 0.0 => settings.gap_infill_speed,
        PathKind::InnerWall | PathKind::GapFill => settings.inner_wall_speed,
        PathKind::TopSurface if settings.top_surface_speed > 0.0 => settings.top_surface_speed,
        PathKind::SupportInterface if settings.support_interface_speed > 0.0 => {
            settings.support_interface_speed
        }
        PathKind::Support | PathKind::SupportInterface if settings.support_speed > 0.0 => {
            settings.support_speed
        }
        PathKind::SolidInfill
        | PathKind::TopSurface
        | PathKind::BottomSurface
        | PathKind::SparseInfill
        | PathKind::Support
        | PathKind::SupportInterface
        | PathKind::PrimeTower => settings.infill_speed,
        PathKind::Bridge => settings.bridge_speed,
        PathKind::Ironing => settings.ironing_speed,
        // Above the first layer: the skirt of `skirt_height` or a draft shield.
        PathKind::Skirt | PathKind::Brim => settings.outer_wall_speed,
    }
}

/// Whether `settings` ask for accelerations per line type. If the plate's
/// or those of some object or height range do, accelerations are written
/// to the G-code for every path and travel, by the settings of the path
/// ([`path_acceleration`]) and the plate's for travel
/// ([`travel_acceleration`]).
fn accelerations_set(settings: &Settings) -> bool {
    [
        settings.outer_wall_acceleration,
        settings.inner_wall_acceleration,
        settings.top_surface_acceleration,
        settings.infill_acceleration,
        settings.bridge_acceleration,
        settings.travel_acceleration,
        settings.first_layer_acceleration,
    ]
    .iter()
    .any(|&a| a > 0.0)
}

/// `value`, or `acceleration` for 0.
fn or_default(settings: &Settings, value: f64) -> f64 {
    if value > 0.0 {
        value
    } else {
        settings.acceleration
    }
}

/// Acceleration in mm/s² a path of `kind` is printed with on layer `layer`
/// (counted from 0) by `settings`, the settings of the path's object and
/// height range ([`Toolpaths::settings_on`]): `first_layer_acceleration`
/// on the first layer if set, otherwise that of its line type, or
/// `acceleration` for 0. `first_layer_acceleration` and `acceleration`
/// are the plate's, as no object sets them.
pub fn path_acceleration(settings: &Settings, kind: PathKind, layer: usize) -> f64 {
    if layer == 0 && settings.first_layer_acceleration > 0.0 {
        return settings.first_layer_acceleration;
    }
    let value = match kind {
        PathKind::OuterWall | PathKind::OverhangWall | PathKind::OverhangWallFull => {
            settings.outer_wall_acceleration
        }
        PathKind::InnerWall | PathKind::GapFill => settings.inner_wall_acceleration,
        PathKind::TopSurface => settings.top_surface_acceleration,
        PathKind::SolidInfill | PathKind::SparseInfill | PathKind::BottomSurface => {
            settings.infill_acceleration
        }
        PathKind::Bridge => settings.bridge_acceleration,
        _ => 0.0,
    };
    or_default(settings, value)
}

/// Acceleration of travel moves in mm/s² by the plate's `settings`, for
/// every travel alike, also from one object to the next: travel belongs
/// to no object.
fn travel_acceleration(settings: &Settings) -> f64 {
    or_default(settings, settings.travel_acceleration)
}

/// Speed in mm/s at which `path` is printed on layer `layer` (counted
/// from 0): that of its overhang band ([`Path::overhang`]) where that has
/// a speed, otherwise that of its kind ([`path_speed`]); for a small wall
/// loop no faster than `small_perimeter_speed`. The pieces that overhang
/// speeds cut a loop into count as that loop ([`Path::loop_length`]),
/// overhanging ones too, and keep their overhang speed where it is slower.
pub fn speed_of(settings: &Settings, path: &Path, layer: usize) -> f64 {
    let band = settings.overhang_band_speed(path.overhang);
    let speed = if band > 0.0 && layer > 0 {
        band
    } else {
        path_speed(settings, path.kind, layer)
    };
    let wall = matches!(
        path.kind,
        PathKind::OuterWall
            | PathKind::InnerWall
            | PathKind::OverhangWall
            | PathKind::OverhangWallFull
    );
    let length = match path.closed {
        true => Some(path.length()),
        false => path.loop_length,
    };
    let small = settings.small_perimeter_speed > 0.0
        && wall
        && length.is_some_and(|l| l <= 2.0 * PI * settings.small_perimeter_threshold);
    if small {
        speed.min(settings.small_perimeter_speed)
    } else {
        speed
    }
}

/// Filament in mm that every mm of `path` on `layer` takes, for a filament
/// of cross-section `filament_area` in mm²: line width times layer height
/// times `flow_ratio` (that of the path's object, `own`), times
/// `bridge_flow` for bridges and `ironing_flow` for ironing, in
/// proportion to the path's own width and height where it has them.
fn filament_per_mm(
    settings: &Settings,
    own: &Settings,
    path: &Path,
    layer: &Layer,
    filament_area: f64,
) -> f64 {
    let flow_ratio = settings
        .filament_flow(path.extruder)
        .unwrap_or(own.flow_ratio);
    let filament_per_mm = settings.line_width * layer.height * flow_ratio / filament_area;
    let filament_per_mm = if path.kind == PathKind::Bridge {
        filament_per_mm * settings.bridge_flow
    } else {
        filament_per_mm
    };
    let filament_per_mm = if path.kind == PathKind::Ironing {
        filament_per_mm * settings.ironing_flow / 100.0
    } else {
        filament_per_mm
    };
    // Lines of their own width get material in proportion to it.
    let filament_per_mm = match path.width {
        Some(width) => filament_per_mm * width / settings.line_width,
        None => filament_per_mm,
    };
    // So do lines as thick as several layers (combined sparse infill).
    match path.height {
        Some(height) => filament_per_mm * height / layer.height,
        None => filament_per_mm,
    }
}

/// `speed` in mm/s, no faster than `limit` in mm³/s (0: no limit, see
/// `Settings::max_volumetric_speed_of`) allows for a line that takes
/// `volume_per_mm` mm³ of filament per mm. The volume is the one actually
/// extruded, flow ratio and bridge or ironing flow included, since the
/// limit is how fast the hot end can melt filament.
fn volume_limited(speed: f64, limit: f64, volume_per_mm: f64) -> f64 {
    if limit > 0.0 && volume_per_mm > 0.0 {
        speed.min(limit / volume_per_mm)
    } else {
        speed
    }
}

/// Speed in mm/s at which `path` on layer `layer` (counted from 0) prints
/// before any slowdown for `min_layer_time`: [`speed_of`], no faster than
/// the volumetric limit of its extruder allows for the filament the path
/// takes. The
/// writer prints at this speed; `settings` are those of the path's
/// object and layer ([`Toolpaths::settings_on`]).
pub fn print_speed(settings: &Settings, path: &Path, layer: &Layer, index: usize) -> f64 {
    let filament_area = PI * (settings.filament_diameter / 2.0).powi(2);
    let filament_per_mm = filament_per_mm(settings, settings, path, layer, filament_area);
    volume_limited(
        speed_of(settings, path, index),
        volume_limit(settings, path, layer),
        filament_per_mm * filament_area,
    )
}

/// The most filament in mm³/s `path` on `layer` may take (0: no limit):
/// the volumetric limit of its extruder, and on the visible outside
/// ([`is_external`]) at most the external one.
fn volume_limit(settings: &Settings, path: &Path, layer: &Layer) -> f64 {
    let limit = settings.max_volumetric_speed_of(path.extruder);
    let external = settings.max_external_volumetric_speed_of(path.extruder);
    if external <= 0.0 || !is_external(path, layer) {
        limit
    } else if limit > 0.0 {
        limit.min(external)
    } else {
        external
    }
}

/// Whether `path` on `layer` is part of the visible outside, for
/// `max_external_volumetric_speed`: outer and overhanging walls, bridges
/// (all bridges here span air) and top surfaces that are not ironed, as
/// Orca's user documentation lists them. A top surface counts as ironed
/// where its layer has ironing of the same object.
fn is_external(path: &Path, layer: &Layer) -> bool {
    match path.kind {
        PathKind::OuterWall
        | PathKind::OverhangWall
        | PathKind::OverhangWallFull
        | PathKind::Bridge => true,
        PathKind::TopSurface => !layer
            .paths
            .iter()
            .any(|p| p.kind == PathKind::Ironing && p.object == path.object),
        _ => false,
    }
}

/// Like [`write_gcode`], and reports how far it has got in `progress`,
/// which is finished at the end.
pub fn write_gcode_with_progress(
    toolpaths: &Toolpaths,
    settings: &Settings,
    progress: &Progress,
) -> Result<Output, GcodeError> {
    write(toolpaths, settings, progress, None).map(|(output, _)| output)
}

/// Like [`write_gcode_with_progress`], and gives up with
/// [`GcodeError::Cancelled`] (`slicing.cancelled`) once `stop` is set:
/// it looks at the flag before every path, so no later than one path
/// after it is set.
pub fn write_gcode_cancellable(
    toolpaths: &Toolpaths,
    settings: &Settings,
    stop: &AtomicBool,
    progress: &Progress,
) -> Result<Output, GcodeError> {
    write(toolpaths, settings, progress, Some(stop)).map(|(output, _)| output)
}

/// Like [`write_gcode_cancellable`], and also says where every path is in
/// the G-code and what it prints with. The G-code is the same as from
/// [`write_gcode`].
pub fn write_gcode_mapped(
    toolpaths: &Toolpaths,
    settings: &Settings,
    stop: &AtomicBool,
    progress: &Progress,
) -> Result<(Output, GcodeMap), GcodeError> {
    write(toolpaths, settings, progress, Some(stop))
}

/// Like [`write_gcode_mapped`], writing the G-code to `sink` instead of
/// returning it: the same bytes, with only one layer of it in memory at a
/// time. The header, which needs the statistics of all layers, comes
/// first, so the layers wait in a temporary file until it is written.
///
/// # Errors
///
/// Those of [`write_gcode_mapped`], and [`GcodeError::Write`]
/// (`gcode.write_failed`) when the temporary file or `sink` fails.
pub fn write_gcode_to(
    toolpaths: &Toolpaths,
    settings: &Settings,
    stop: &AtomicBool,
    progress: &Progress,
    sink: &mut dyn std::io::Write,
) -> Result<(Stats, GcodeMap), GcodeError> {
    write_gcode_with_pictures_to(toolpaths, settings, stop, progress, &[], sink)
}

/// [`write_gcode_to`] with the comment blocks of `pictures` in the header,
/// where [`thumbnails::insert_thumbnails`] puts them: the same bytes as
/// writing the file whole and inserting them. The returned map is that of
/// the file without them; shift it by [`thumbnails::lines_of`] `pictures`.
///
/// # Errors
///
/// Those of [`write_gcode_to`].
pub fn write_gcode_with_pictures_to(
    toolpaths: &Toolpaths,
    settings: &Settings,
    stop: &AtomicBool,
    progress: &Progress,
    pictures: &[thumbnails::Thumbnail],
    sink: &mut dyn std::io::Write,
) -> Result<(Stats, GcodeMap), GcodeError> {
    let spill = Spill::to_file()?;
    let (mut parts, map) = write_parts(toolpaths, settings, progress, Some(stop), Some(spill))?;
    thumbnails::insert_thumbnails(&mut parts.head, pictures);
    sink.write_all(parts.head.as_bytes()).map_err(failed)?;
    if let Some(spill) = &mut parts.spilled {
        spill.copy_to(sink)?;
    }
    for part in [&parts.body, &parts.tail] {
        sink.write_all(part.as_bytes()).map_err(failed)?;
    }
    sink.flush().map_err(failed)?;
    Ok((parts.stats, map))
}

/// The error of a failed write.
fn failed(e: std::io::Error) -> GcodeError {
    GcodeError::Write {
        message: e.to_string(),
    }
}

/// Where the writer puts every finished layer of G-code, so that only the
/// layer being written is kept: a temporary file, removed when this is
/// dropped, or nowhere for a preview.
struct Spill {
    file: Option<(std::io::BufWriter<std::fs::File>, std::path::PathBuf)>,
    /// Lines given away so far.
    lines: usize,
    /// The paths of those lines, counted from the first line given away
    /// as line 1.
    records: Vec<PathRecord>,
}

impl Spill {
    fn to_file() -> Result<Spill, GcodeError> {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let number = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "spaghetti-slicer-{}-{number}.gcode.part",
            std::process::id()
        ));
        let file = std::fs::File::options()
            .read(true)
            .write(true)
            .create_new(true)
            .open(&path)
            .map_err(failed)?;
        Ok(Spill {
            file: Some((std::io::BufWriter::new(file), path)),
            lines: 0,
            records: Vec::new(),
        })
    }

    fn discard() -> Spill {
        Spill {
            file: None,
            lines: 0,
            records: Vec::new(),
        }
    }

    /// Takes the G-code `out` written so far and its `paths`.
    fn take(
        &mut self,
        out: &mut String,
        paths: &mut Vec<(usize, usize, usize, usize, PathPreview)>,
    ) -> Result<(), GcodeError> {
        self.records.extend(lines_of(paths, out, 1 + self.lines));
        self.lines += out.matches('\n').count();
        if let Some((file, _)) = &mut self.file {
            std::io::Write::write_all(file, out.as_bytes()).map_err(failed)?;
        }
        out.clear();
        paths.clear();
        Ok(())
    }

    /// Writes what was given away to `sink`.
    fn copy_to(&mut self, sink: &mut dyn std::io::Write) -> Result<(), GcodeError> {
        use std::io::Seek;
        if let Some((file, _)) = &mut self.file {
            std::io::Write::flush(file).map_err(failed)?;
            let file = file.get_mut();
            file.seek(std::io::SeekFrom::Start(0)).map_err(failed)?;
            std::io::copy(file, sink).map_err(failed)?;
        }
        Ok(())
    }
}

impl Drop for Spill {
    fn drop(&mut self) {
        if let Some((_, path)) = self.file.take() {
            let _ = std::fs::remove_file(path);
        }
    }
}

/// Like [`write_gcode_mapped`] for a preview: the statistics and where
/// every path would be in the G-code and what it prints with, without
/// keeping the G-code.
///
/// # Errors
///
/// Those of [`write_gcode_mapped`].
pub fn preview_gcode(
    toolpaths: &Toolpaths,
    settings: &Settings,
    stop: &AtomicBool,
    progress: &Progress,
) -> Result<(Stats, GcodeMap), GcodeError> {
    let spill = Some(Spill::discard());
    write_parts(toolpaths, settings, progress, Some(stop), spill)
        .map(|(parts, map)| (parts.stats, map))
}

/// A G-code file in parts: the header with the statistics, the moves (the
/// layers given to a [`Spill`], if there was one, then the rest) and the
/// list of settings at the end.
struct Parts {
    head: String,
    spilled: Option<Spill>,
    body: String,
    tail: String,
    stats: Stats,
}

fn write(
    toolpaths: &Toolpaths,
    settings: &Settings,
    progress: &Progress,
    stop: Option<&AtomicBool>,
) -> Result<(Output, GcodeMap), GcodeError> {
    let (parts, map) = write_parts(toolpaths, settings, progress, stop, None)?;
    let Parts {
        mut head,
        body,
        tail,
        stats,
        ..
    } = parts;
    head.reserve(body.len() + tail.len());
    head.push_str(&body);
    drop(body);
    head.push_str(&tail);
    Ok((Output { gcode: head, stats }, map))
}

fn write_parts(
    toolpaths: &Toolpaths,
    settings: &Settings,
    progress: &Progress,
    stop: Option<&AtomicBool>,
    mut spill: Option<Spill>,
) -> Result<(Parts, GcodeMap), GcodeError> {
    // One part per layer and one for the time estimate.
    progress.start(Step::Gcode, toolpaths.layers.len() + 1);
    let values = settings.placeholder_values();
    // The extruder the print starts with, for start G-code that loads its
    // filament.
    let mut start_values = values.clone();
    let initial = (toolpaths.layers.iter().flat_map(|layer| &layer.paths))
        .find(|path| !path.points.is_empty())
        .map_or(0, |path| path.extruder);
    // The print starts with the temperatures of its first filament, on a
    // bed warm enough for all of them.
    let mut begin = settings.for_filament(initial);
    let mut bed = [settings.bed_temp_first_layer, settings.bed_temp];
    if settings.has_filament_values() {
        let used: BTreeSet<u32> = (toolpaths.layers.iter().flat_map(|layer| &layer.paths))
            .map(|path| path.extruder)
            .chain([initial])
            .collect();
        bed = used.iter().fold([0.0, 0.0], |[first, later], &tool| {
            let own = settings.for_filament(tool);
            [
                f64::max(first, own.bed_temp_first_layer),
                f64::max(later, own.bed_temp),
            ]
        });
        let begin = begin.to_mut();
        [begin.bed_temp_first_layer, begin.bed_temp] = bed;
        start_values = begin.placeholder_values();
    }
    start_values.insert("initial_extruder".to_owned(), initial.to_string());
    check_round_bed(toolpaths, settings)?;
    let preset = Preset::new(settings, toolpaths, initial)?;
    let preset = preset.as_ref();
    let template = &settings.start_gcode;
    let mut start = fill(preset, template, "start_gcode", &start_values, initial)?;
    let start_selects = match preset {
        Some(_) => Preset::selects(&start, initial),
        None => selects_tool(template, "initial_extruder"),
    };
    // Klipper's start macros heat themselves; Orca adds nothing there.
    if let Some(preset) = preset
        && settings.flavor != Flavor::Klipper
    {
        // Every nozzle that prints, or the one that all filaments share.
        let mut tools: Vec<u32> = vec![initial];
        if preset.nozzles() > 1 {
            tools.extend(
                (toolpaths.layers.iter().flat_map(|layer| &layer.paths)).map(|path| path.extruder),
            );
            tools.sort_unstable();
            tools.dedup();
        }
        start = with_temperatures(start, &begin, (preset.nozzles() > 1, &tools));
    }
    // The height of the top layer, for end G-code that moves clear of it.
    let mut end_values = values.clone();
    let top = toolpaths.layers.last().map_or(0.0, |layer| layer.z);
    end_values.insert("max_layer_z".to_owned(), top.to_string());
    let several = settings.extruder_count > 1;
    // The templates of a preset are only filled in where they are used: they
    // ask for values that the print has there alone.
    if several && preset.is_none() {
        // Mistakes in the tool change G-code show up even without a change.
        let mut check = toolchange_values(&values, 0, 1);
        insert_flush_lengths(&mut check, settings, (0, 1), 0.0);
        expand(&settings.toolchange_gcode, "toolchange_gcode", &check)?;
    }
    let filament_area = PI * (settings.filament_diameter / 2.0).powi(2);

    let machine = estimate::machine_after(&start, settings);
    let mut w = Writer {
        settings,
        out: String::new(),
        position: None,
        z: 0.0,
        feed: 0.0,
        tool: 0,
        retraction: Retraction::of(settings),
        retracted: vec![None],
        filament: vec![0.0],
        tower: 0.0,
        e: 0.0,
        moves: Vec::new(),
        nozzle_z: None,
        land: None,
        trail: Vec::new(),
        commands: Vec::new(),
        accel: None,
        accelerations: std::iter::once(settings)
            .chain(toolpaths.own_settings())
            .any(accelerations_set),
        lead_in: (None, None),
        machine,
        machines: Vec::new(),
        custom_accel: false,
        paths: Vec::new(),
        layer: 0,
        object: NO_OBJECT,
        object_filament: BTreeMap::new(),
        densities: settings.density_factors(),
        mass: 0.0,
        tower_mass: 0.0,
        object_mass: BTreeMap::new(),
        offsets: settings.extruder_offset_list().unwrap_or_default(),
    };
    if settings.emit_machine_limits {
        w.out.push_str(&machine_limits(settings));
    }
    w.out.push_str(&start);
    let absolute = settings.extrusion_mode == ExtrusionMode::Absolute;
    w.out.push_str(if absolute {
        "G21\nG90\nM82\n"
    } else {
        "G21\nG90\nM83\n"
    });

    let advance = settings.for_filament(initial).pressure_advance;
    if advance > 0.0 {
        w.out.push_str(&pressure_advance(settings, advance));
    }

    if settings.label_objects {
        define_objects(&mut w.out, toolpaths, settings);
    }
    // Mistakes in the hooks show up even where they are not used.
    let mut check = values.clone();
    check.insert("extruder".to_owned(), "0".to_owned());
    check.insert("extrusion_role".to_owned(), "Outer wall".to_owned());
    check.insert("max_layer_z".to_owned(), "0".to_owned());
    for (template, name) in [
        (&settings.filament_start_gcode, "filament_start_gcode"),
        (&settings.filament_end_gcode, "filament_end_gcode"),
        (
            &settings.change_extrusion_role_gcode,
            "change_extrusion_role_gcode",
        ),
        (
            &settings.printing_by_object_gcode,
            "printing_by_object_gcode",
        ),
    ] {
        if preset.is_none() {
            expand(template, name, &check)?;
        }
    }
    filament_gcode(&mut w, "filament_start_gcode", initial, &values, preset)?;

    let last_use = (toolpaths.layers.iter().enumerate())
        .flat_map(|(number, layer)| layer.paths.iter().map(move |p| (p.extruder, number)))
        .collect();
    let context = Context {
        last_use,
        values: &values,
        filament_area,
        several,
        absolute,
        toolpaths,
        machine,
        // Settings are checked when they are read.
        pauses: settings.pause_height_list().unwrap_or_default(),
        colour_changes: settings.colour_change_height_list().unwrap_or_default(),
        stop,
        preset,
        initial,
        start_selects,
        bed,
    };
    let mut carry = Carry {
        nozzle: begin.nozzle_temp_first_layer,
        ..Carry::default()
    };
    // Layers are counted within their object: a layer no higher than the
    // one before starts the next object of a sequential print, which gets
    // the speed and fan of a first layer again.
    let mut index = 0;
    let mut below = f64::NEG_INFINITY;
    let mut layer_filament = Vec::with_capacity(toolpaths.layers.len());
    let mut layer_mass = Vec::with_capacity(toolpaths.layers.len());
    for (number, layer) in toolpaths.layers.iter().enumerate() {
        if layer.z <= below + 1e-9 {
            index = 0;
        }
        below = layer.z;
        carry.number = number;
        context.check()?;
        w.layer = number;
        let before: f64 = w.filament.iter().sum();
        let mass_before = w.mass;
        let (slow, time) = slowdown(&w, carry, layer, index, &context)?;
        write_layer(&mut w, &mut carry, layer, index, &context, (slow, time))?;
        if let Some(spill) = &mut spill {
            spill.take(&mut w.out, &mut w.paths)?;
        }
        layer_filament.push(w.filament.iter().sum::<f64>() - before);
        layer_mass.push(w.mass - mass_before);
        progress.advance();
        index += 1;
    }
    context.check()?;
    let after_layers: f64 = w.filament.iter().sum();
    let mass_after_layers = w.mass;
    let last = carry.selected.unwrap_or(initial);
    if let Some(preset) = preset {
        preset.set_position(w.gcode_position());
    }
    filament_gcode(&mut w, "filament_end_gcode", last, &values, preset)?;
    let end = fill(preset, &settings.end_gcode, "end_gcode", &end_values, last)?;
    w.retract();
    w.out.push_str(&end);

    // The final retraction of every extruder is not consumed filament.
    let used: Vec<f64> = w
        .filament
        .iter()
        .zip(&w.retracted)
        .map(|(&filament, retracted)| filament + retracted.map_or(0.0, |r| r.length))
        .collect();
    let times = timed(&w.moves, &context.machine, &w.machines);
    let volume = |length: f64| length * filament_area / 1000.0;
    let extruders = if several {
        (0..used.len())
            .filter(|&tool| w.moves.iter().any(|m| m.tool == tool))
            .map(|tool| ExtruderStats {
                extruder: tool as u32,
                filament_length_mm: used[tool],
                filament_volume_cm3: volume(used[tool]),
                filament_weight_g: volume(used[tool] * w.density_factor(tool))
                    * settings.filament_density,
                print_time_s: (w.moves.iter().zip(&times))
                    .filter(|(m, _)| m.tool == tool)
                    .map(|(_, t)| t)
                    .sum(),
            })
            .collect()
    } else {
        Vec::new()
    };
    let mut by_kind: Vec<(Option<PathKind>, f64)> = Vec::new();
    for (m, &time) in w.moves.iter().zip(&times) {
        match by_kind.iter_mut().find(|(kind, _)| *kind == m.kind) {
            Some((_, sum)) => *sum += time,
            None => by_kind.push((m.kind, time)),
        }
    }
    // The start and end G-code, and the heaters through the whole print.
    let mut estimate = estimate::Estimator::new(settings);
    estimate.run(&start, estimate::Part::StartEnd);
    estimate.lead_in(w.lead_in);
    let mut before = 0;
    for command in &w.commands {
        estimate.pass(times[before..command.at].iter().sum());
        before = command.at;
        match command.toolchange {
            Some((at, z, feed)) => {
                estimate.resume(at, z);
                estimate.set_feed(feed);
                estimate.writer_accel(command.accel);
                estimate.run(&command.text, estimate::Part::ToolChange);
                if let Some((to, z, accel)) = command.back {
                    estimate.writer_accel(accel);
                    estimate.travel_back(to, z);
                }
            }
            None => estimate.run(&command.text, estimate::Part::Silent),
        }
    }
    estimate.pass(times[before..].iter().sum());
    estimate.resume(w.position, w.z);
    estimate.set_feed(if w.feed > 0.0 {
        w.feed / 60.0
    } else {
        settings.travel_speed
    });
    estimate.writer_accel(w.writer_accel());
    estimate.run(&end, estimate::Part::StartEnd);
    let layer_filaments = slicer_formats::layer_filament_ranges(
        &toolpaths
            .layers
            .iter()
            .map(|layer| layer_extruders(layer, several))
            .collect::<Vec<_>>(),
    );
    let total: f64 = used.iter().sum();
    let total_mass: f64 = (used.iter().enumerate())
        .map(|(tool, length)| length * w.density_factor(tool))
        .sum();
    let moving: f64 = times.iter().sum();
    // What the last layer left pulled back is not consumed: given back to
    // the last layer and object.
    if let Some(last) = layer_filament.last_mut() {
        *last += total - after_layers;
    }
    let given_back = total - w.filament.iter().sum::<f64>();
    *w.object_filament.entry(w.object).or_default() += given_back;
    if let Some(last) = layer_mass.last_mut() {
        *last += total_mass - mass_after_layers;
    }
    *w.object_mass.entry(w.object).or_default() += total_mass - w.mass;
    let usage = |time: f64, length: f64, mass: f64| Usage {
        print_time_s: time,
        filament_length_mm: length,
        filament_weight_g: volume(mass) * settings.filament_density,
    };
    let mut layer_times = vec![0.0; layer_filament.len()];
    let mut object_times: BTreeMap<u32, f64> = BTreeMap::new();
    for (m, &time) in w.moves.iter().zip(&times) {
        if let Some(sum) = layer_times.get_mut(m.layer) {
            *sum += time;
        }
        *object_times.entry(m.object).or_default() += time;
    }
    let layer_stats = (layer_times.iter().zip(&layer_filament).zip(&layer_mass))
        .map(|((&time, &length), &mass)| usage(time, length, mass))
        .collect();
    let mut objects: BTreeMap<u32, ObjectUsage> = BTreeMap::new();
    for (&object, &time) in &object_times {
        objects
            .entry(object)
            .or_insert(ObjectUsage {
                object: Some(object).filter(|&o| o != NO_OBJECT),
                usage: usage(0.0, 0.0, 0.0),
            })
            .usage
            .print_time_s = time;
    }
    for (&object, &length) in &w.object_filament {
        let entry = objects.entry(object).or_insert(ObjectUsage {
            object: Some(object).filter(|&o| o != NO_OBJECT),
            usage: usage(0.0, 0.0, 0.0),
        });
        let mass = w.object_mass.get(&object).copied().unwrap_or(length);
        entry.usage = usage(entry.usage.print_time_s, length, mass);
    }
    let stats = Stats {
        layers: toolpaths.layers.len(),
        filament_length_mm: total,
        filament_volume_cm3: volume(total),
        filament_weight_g: volume(total_mass) * settings.filament_density,
        print_time_s: moving + estimate.motion + estimate.toolchange + estimate.heating,
        time_start_end_s: estimate.motion,
        time_heating_s: estimate.heating,
        time_toolchange_s: estimate.toolchange,
        extruders,
        flush_volume_cm3: volume(w.tower),
        flush_weight_g: volume(w.tower_mass) * settings.filament_density,
        times: by_kind,
        layer_filaments,
        layer_stats,
        objects: objects.into_values().collect(),
    };

    let flavor = match (settings.flavor, settings.dialect) {
        (Flavor::Klipper, _) => "klipper",
        (_, Dialect::Marlin2) => "marlin2",
        (_, Dialect::RepRapFirmware) => "reprapfirmware",
        (_, Dialect::Repetier) => "repetier",
        (Flavor::Marlin, Dialect::Standard) => "marlin",
    };
    let mut gcode = String::new();
    if !settings.file_start_gcode.is_empty() {
        let mut values = values.clone();
        let total = stats.print_time_s.round().max(0.0) as u64;
        for (name, value) in [
            ("print_time_total_sec", total),
            ("print_time_day", total / 86_400),
            ("print_time_hour", total / 3600 % 24),
            ("print_time_minute", total / 60 % 60),
            ("print_time_sec", total % 60),
        ] {
            values.insert(name.to_owned(), value.to_string());
        }
        let used = format!("{:.2}", stats.filament_length_mm);
        values.insert("used_filament_length".to_owned(), used);
        let template = &settings.file_start_gcode;
        gcode.push_str(&fill(
            preset,
            template,
            "file_start_gcode",
            &values,
            initial,
        )?);
    }
    let _ = writeln!(
        gcode,
        "; generated by spaghetti-slicer {}",
        env!("CARGO_PKG_VERSION")
    );
    let _ = writeln!(gcode, "; flavor: {flavor}");
    let _ = writeln!(gcode, "; layers: {}", stats.layers);
    let _ = writeln!(
        gcode,
        "; filament used [mm]: {:.2}",
        stats.filament_length_mm
    );
    let _ = writeln!(
        gcode,
        "; filament used [cm3]: {:.2}",
        stats.filament_volume_cm3
    );
    let _ = writeln!(gcode, "; filament used [g]: {:.2}", stats.filament_weight_g);
    let toolchanges = if stats.time_toolchange_s > 0.0 {
        format!(", tool changes {:.0} s", stats.time_toolchange_s)
    } else {
        String::new()
    };
    let _ = writeln!(
        gcode,
        "; estimated printing time [s]: {:.0} (with acceleration; of that start and end G-code {:.0} s{toolchanges}, heating {:.0} s)",
        stats.print_time_s, stats.time_start_end_s, stats.time_heating_s
    );
    for e in &stats.extruders {
        let _ = writeln!(
            gcode,
            "; extruder T{}: filament {:.2} mm, {:.2} g, {:.0} s",
            e.extruder, e.filament_length_mm, e.filament_weight_g, e.print_time_s
        );
    }
    let head_lines = gcode.matches('\n').count();
    let map = match &mut spill {
        None => GcodeMap {
            paths: lines_of(&w.paths, &w.out, 1 + head_lines),
        },
        Some(spill) => {
            let mut paths = std::mem::take(&mut spill.records);
            paths.extend(lines_of(&w.paths, &w.out, 1 + spill.lines));
            let mut map = GcodeMap { paths };
            map.shift(head_lines);
            map
        }
    };
    let mut tail = String::from("; settings\n");
    for (key, value) in settings.placeholder_values() {
        let _ = writeln!(tail, "; {key} = {value}");
    }
    progress.finish();
    let parts = Parts {
        head: gcode,
        spilled: spill,
        body: w.out,
        tail,
        stats,
    };
    Ok((parts, map))
}

/// The paths the writer recorded with their lines: where `out` starts at
/// line `first` of the file. One pass over `out`, as the paths come in the
/// order they were written.
fn lines_of(
    paths: &[(usize, usize, usize, usize, PathPreview)],
    out: &str,
    first: usize,
) -> Vec<PathRecord> {
    let bytes = out.as_bytes();
    let (mut at, mut line) = (0, first);
    let mut line_at = |offset: usize| {
        line += bytes[at..offset].iter().filter(|&&b| b == b'\n').count();
        at = offset;
        line
    };
    paths
        .iter()
        .map(|&(layer, path, begin, end, preview)| PathRecord {
            layer,
            path,
            first_line: line_at(begin),
            // The last byte is the line break of its last line.
            last_line: line_at(end - 1),
            preview,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::field_reassign_with_default)]
    use super::*;
    use slicer_core::Mesh;

    #[test]
    fn each_filament_has_its_own_pressure_advance_and_retraction() {
        let mut settings = Settings::default();
        settings.set("extruder_count", "2").unwrap();
        settings.set("retraction_length", "0.8").unwrap();
        settings
            .set("filament_pressure_advance", "0,0.025")
            .unwrap();
        settings
            .set("filament_retraction_length", "0.8,0.5")
            .unwrap();
        assert_eq!(settings.for_filament(0).pressure_advance, 0.0);
        assert_eq!(settings.for_filament(1).pressure_advance, 0.025);
        assert_eq!(settings.for_filament(1).retraction_length, 0.5);
        assert_eq!(pressure_advance(&settings, 0.025), "M900 K0.025\n");
    }

    #[test]
    fn each_filament_cools_as_its_own_lists_say() {
        let mut settings = Settings::default();
        settings.set("extruder_count", "2").unwrap();
        settings.set("filament_fan_speed", "40,100").unwrap();
        settings.set("filament_fan_off_layers", "3,1").unwrap();
        let second = settings.for_filament(1);
        assert_eq!(second.fan_speed, 100.0);
        assert_eq!(second.fan_off_layers, 1);
        assert_eq!(layer_fan(&second, 2, 100.0), 100.0);
        assert_eq!(layer_fan(&settings.for_filament(0), 2, 100.0), 0.0);
    }

    #[test]
    fn a_sink_gets_the_same_gcode_and_a_preview_the_same_map() {
        let settings = Settings {
            file_start_gcode: "; time {print_time_total_sec}".to_owned(),
            ..Settings::default()
        };
        let toolpaths = slicer_fdm::generate(&Mesh::cuboid(20.0, 20.0, 2.0), &settings).unwrap();
        let go = AtomicBool::new(false);
        let (output, map) =
            write_gcode_mapped(&toolpaths, &settings, &go, &Progress::new()).unwrap();
        let mut sink = Vec::new();
        let (stats, streamed_map) =
            write_gcode_to(&toolpaths, &settings, &go, &Progress::new(), &mut sink).unwrap();
        assert_eq!(sink, output.gcode.as_bytes());
        assert_eq!((stats, streamed_map), (output.stats.clone(), map.clone()));
        let preview = preview_gcode(&toolpaths, &settings, &go, &Progress::new()).unwrap();
        assert_eq!(preview, (output.stats.clone(), map.clone()));
        // With pictures: the same bytes as inserting them afterwards, and
        // the number of lines they add is known beforehand.
        let pictures = [thumbnails::Thumbnail {
            width: 2,
            height: 2,
            png: vec![1, 2, 3, 4, 5, 6, 7],
        }];
        let mut with = Vec::new();
        let (_, plain_map) = write_gcode_with_pictures_to(
            &toolpaths,
            &settings,
            &go,
            &Progress::new(),
            &pictures,
            &mut with,
        )
        .unwrap();
        let mut whole = output.gcode.clone();
        thumbnails::insert_thumbnails(&mut whole, &pictures);
        assert_eq!(with, whole.as_bytes());
        assert_eq!(plain_map, map);
        assert_eq!(
            whole.lines().count() - output.gcode.lines().count(),
            thumbnails::lines_of(&pictures)
        );
        assert_eq!(thumbnails::lines_of(&[]), 0);
        // A sink that fails says so.
        struct Full;
        impl std::io::Write for Full {
            fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
                Err(std::io::Error::other("disk full"))
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let error = write_gcode_to(&toolpaths, &settings, &go, &Progress::new(), &mut Full);
        let error = error.unwrap_err();
        assert_eq!(slicer_core::Diagnose::code(&error), "gcode.write_failed");
        assert!(error.to_string().contains("disk full"));
        // The layers went through a temporary file, which is gone again.
        assert!(stats_layers_written(&output.gcode) > 2);
        let prefix = format!("spaghetti-slicer-{}-", std::process::id());
        let left = std::fs::read_dir(std::env::temp_dir())
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with(&prefix))
            .count();
        assert_eq!(left, 0);
    }

    /// The number of layer changes in `gcode`.
    fn stats_layers_written(gcode: &str) -> usize {
        gcode.matches(";LAYER_CHANGE").count()
    }

    #[test]
    fn writing_gives_up_once_the_stop_flag_is_set() {
        let settings = Settings::default();
        let toolpaths = slicer_fdm::generate(&Mesh::cuboid(20.0, 20.0, 2.0), &settings).unwrap();
        let stop = AtomicBool::new(true);
        let error = write_gcode_cancellable(&toolpaths, &settings, &stop, &Progress::new());
        assert_eq!(error, Err(GcodeError::Cancelled));
        let code = slicer_core::Diagnose::code(&GcodeError::Cancelled);
        assert_eq!(code, "slicing.cancelled");
        // Not set: the same G-code as without a flag.
        stop.store(false, Ordering::Relaxed);
        let plain = write_gcode(&toolpaths, &settings).unwrap();
        let progress = Progress::new();
        let (mapped, _) = write_gcode_mapped(&toolpaths, &settings, &stop, &progress).unwrap();
        assert_eq!(mapped, plain);
        let cancellable = write_gcode_cancellable(&toolpaths, &settings, &stop, &progress);
        assert_eq!(cancellable.unwrap(), plain);
    }

    #[test]
    fn the_map_finds_every_path_with_its_lines_and_values() {
        let settings = Settings {
            min_layer_time: 30.0,
            fan_off_layers: 1,
            fan_speed: 80.0,
            nozzle_temp_first_layer: 215.0,
            nozzle_temp: 205.0,
            ..Settings::default()
        };
        let toolpaths = slicer_fdm::generate(&Mesh::cuboid(10.0, 10.0, 2.0), &settings).unwrap();
        let stop = AtomicBool::new(false);
        let (output, map) =
            write_gcode_mapped(&toolpaths, &settings, &stop, &Progress::new()).unwrap();
        let lines: Vec<&str> = output.gcode.lines().collect();
        let printed = (toolpaths.layers.iter().flat_map(|l| &l.paths))
            .filter(|p| !p.points.is_empty())
            .count();
        assert_eq!(map.paths.len(), printed);
        let extrudes = |line: &str| {
            ["G1 X", "G2 X", "G3 X"].iter().any(|g| line.starts_with(g)) && line.contains(" E")
        };
        let mut slowed = 0;
        for record in &map.paths {
            assert_eq!(map.find(record.layer, record.path), Some(record));
            assert!(record.first_line <= record.last_line, "{record:?}");
            let range = &lines[record.first_line - 1..record.last_line];
            assert!(extrudes(range[0]), "{record:?}: {}", range[0]);
            assert!(extrudes(range[range.len() - 1]), "{record:?}");
            let preview = record.preview;
            // Every feed rate set along the path is the path's speed.
            for line in range.iter().filter(|line| line.contains(['X', 'Y'])) {
                if let Some(feed) = line.split_whitespace().find_map(|w| w.strip_prefix('F')) {
                    let feed: f64 = feed.parse().unwrap();
                    assert!(
                        (feed / 60.0 - preview.speed_mm_s).abs() < 0.05,
                        "{line} {preview:?}"
                    );
                }
            }
            let layer = &toolpaths.layers[record.layer];
            let full = print_speed(&settings, &layer.paths[record.path], layer, record.layer);
            assert!(preview.speed_mm_s <= full + 1e-9, "{preview:?} {full}");
            if preview.speed_mm_s < full * 0.99 {
                slowed += 1;
            }
            assert!(preview.flow_mm3_s > 0.0);
            let (temperature, fan) = match record.layer {
                0 => (215.0, 0.0),
                _ => (205.0, preview.fan_percent.max(80.0)),
            };
            assert_eq!(
                (preview.temperature_c, preview.fan_percent),
                (temperature, fan)
            );
        }
        // The small layers are slowed down for `min_layer_time`.
        assert!(slowed > 0);
        // Arcs, vase mode and scarf joints: the lines still begin and end
        // with moves along the path.
        for variant in [
            Settings {
                arc_fitting: true,
                ..settings.clone()
            },
            Settings {
                spiral_vase: true,
                ..settings.clone()
            },
            Settings {
                seam_slope_type: SeamSlopeType::All,
                ..settings.clone()
            },
        ] {
            let mesh = slicer_core::primitives::cylinder(8.0, 4.0, 48);
            let toolpaths = slicer_fdm::generate(&mesh, &variant).unwrap();
            let (output, map) =
                write_gcode_mapped(&toolpaths, &variant, &stop, &Progress::new()).unwrap();
            assert_eq!(output, write_gcode(&toolpaths, &variant).unwrap());
            let lines: Vec<&str> = output.gcode.lines().collect();
            assert!(!map.paths.is_empty());
            for record in &map.paths {
                assert!(extrudes(lines[record.first_line - 1]), "{record:?}");
                assert!(extrudes(lines[record.last_line - 1]), "{record:?}");
            }
        }
        let mut shifted = map.clone();
        shifted.shift(3);
        assert_eq!(shifted.paths[0].first_line, map.paths[0].first_line + 3);
        assert_eq!(shifted.paths[0].last_line, map.paths[0].last_line + 3);
    }

    #[test]
    fn the_fan_rises_up_to_its_full_layer() {
        let mut settings = Settings {
            fan_off_layers: 1,
            fan_speed: 90.0,
            ..Settings::default()
        };
        let fans = |s: &Settings| -> Vec<f64> { (0..6).map(|i| layer_fan(s, i, 100.0)).collect() };
        assert_eq!(fans(&settings), [0.0, 90.0, 90.0, 90.0, 90.0, 90.0]);
        // Full from layer 4 on: a third more on every layer before it.
        settings.full_fan_speed_layer = 4;
        let ramp = fans(&settings);
        for (got, want) in ramp.iter().zip([0.0, 30.0, 60.0, 90.0, 90.0, 90.0]) {
            assert!((got - want).abs() < 1e-9, "{ramp:?}");
        }
    }

    #[test]
    fn unretraction_may_be_slower_and_push_more() {
        let mesh = Mesh::cuboid(20.0, 20.0, 2.0);
        let plain = Settings::default();
        let tuned = Settings {
            deretraction_speed: 20.0,
            retract_restart_extra: 0.2,
            ..Settings::default()
        };
        let (a, b) = (slice(&mesh, &plain), slice(&mesh, &tuned));
        // Filament pushed forward without moving, and the feed rate.
        let pushes = |gcode: &str| -> Vec<(f64, Option<f64>)> {
            gcode
                .lines()
                .filter(|l| l.starts_with("G1") && word(l, 'X').is_none() && word(l, 'Y').is_none())
                .filter_map(|l| word(l, 'E').filter(|&e| e > 0.0).map(|e| (e, word(l, 'F'))))
                .collect()
        };
        let restarts: Vec<_> = pushes(&a.gcode)
            .into_iter()
            .zip(pushes(&b.gcode))
            .filter(|((e, _), _)| (e - plain.retraction_length).abs() < 1e-6)
            .collect();
        assert!(restarts.len() > 3, "{}", restarts.len());
        for ((e, f), (tuned_e, tuned_f)) in &restarts {
            assert!((tuned_e - e - 0.2).abs() < 1e-6, "{tuned_e}");
            assert_eq!(*f, Some(plain.retraction_speed * 60.0));
            assert_eq!(*tuned_f, Some(1200.0));
        }
        let more = b.stats.filament_length_mm - a.stats.filament_length_mm;
        assert!((more - 0.2 * restarts.len() as f64).abs() < 1e-3, "{more}");
    }

    #[test]
    fn scarf_joints_rise_into_the_loop_and_cover_the_ramp_again() {
        let mesh = Mesh::cuboid(20.0, 20.0, 2.0);
        let plain = Settings::default();
        let scarf = Settings {
            seam_slope_type: SeamSlopeType::External,
            seam_slope_start_height: 0.05,
            seam_slope_min_length: 20.0,
            seam_slope_steps: 10,
            ..Settings::default()
        };
        let (a, b) = (slice(&mesh, &plain), slice(&mesh, &scarf));
        // The moves of the first outer wall of every layer: length, the Z
        // they rise to if they do, the filament; and the nozzle's height
        // before the first of them.
        let walls = |gcode: &str| {
            // Height of the layer and of the nozzle before its first outer
            // wall, the moves, and whether that loop is over.
            type Moves = Vec<(f64, Option<f64>, f64)>;
            let mut layers: Vec<(f64, f64, Moves, bool)> = Vec::new();
            let (mut at, mut z, mut kind) = ([0.0, 0.0], 0.0, "");
            for line in gcode.lines() {
                if let Some(rest) = line.strip_prefix(";Z:") {
                    layers.push((rest.parse().unwrap(), 0.0, Vec::new(), false));
                }
                if let Some(rest) = line.strip_prefix(";TYPE:") {
                    kind = rest;
                    if let Some(layer) = layers.last_mut() {
                        layer.3 = !layer.2.is_empty();
                    }
                }
                let (x, y) = (word(line, 'X'), word(line, 'Y'));
                let next = [x.unwrap_or(at[0]), y.unwrap_or(at[1])];
                let e = word(line, 'E').unwrap_or(0.0);
                if let Some(layer) = layers.last_mut()
                    && !layer.3
                    && kind == "Outer wall"
                    && line.starts_with("G1")
                    && x.is_some()
                    && e > 0.0
                {
                    if layer.2.is_empty() {
                        layer.1 = z;
                    }
                    layer.2.push((distance(at, next), word(line, 'Z'), e));
                }
                at = next;
                z = word(line, 'Z').unwrap_or(z);
            }
            layers
        };
        let (flat, scarfed) = (walls(&a.gcode), walls(&b.gcode));
        // Off by default; on the first layer never.
        assert!(flat.iter().all(|l| l.2.iter().all(|m| m.1.is_none())));
        assert!(scarfed[0].2.iter().all(|m| m.1.is_none()));
        let height = scarf.layer_height;
        for (layer_z, start_z, moves, _) in &scarfed[1..] {
            // Down to 0.05 mm above the layer below, then rising in steps
            // to the layer over 20 mm.
            let below = layer_z - height;
            assert!(
                (start_z - (below + 0.05)).abs() < 1e-3,
                "{start_z} {layer_z}"
            );
            let ramp: Vec<_> = moves.iter().take_while(|m| m.1.is_some()).collect();
            let up: f64 = ramp.iter().map(|m| m.0).sum();
            assert!((up - 20.0).abs() < 1e-2, "{up}");
            assert!(ramp.len() >= 10, "{}", ramp.len());
            let heights: Vec<f64> = ramp.iter().map(|m| m.1.unwrap()).collect();
            assert!(heights.windows(2).all(|h| h[1] > h[0]), "{heights:?}");
            assert!((heights[heights.len() - 1] - layer_z).abs() < 1e-9);
            // Full flow round the rest of the loop.
            let rest = &moves[ramp.len()..];
            let full = rest[0].2 / rest[0].0;
            // The flow follows the height above the layer below.
            let mut low = *start_z;
            for m in &ramp {
                let high = m.1.unwrap();
                let share = ((low + high) / 2.0 - below) / height;
                assert!((m.2 / m.0 - full * share).abs() < 5e-3 * full, "{share}");
                low = high;
            }
            // The end goes over the ramp again with what is missing there:
            // each step of the ramp and its cover add up to a full line.
            let cover = &rest[rest.len() - ramp.len()..];
            for (up, over) in ramp.iter().zip(cover) {
                assert!((up.0 - over.0).abs() < 2e-3);
                assert!(over.1.is_none());
                assert!(
                    (up.2 + over.2 - full * up.0).abs() < 1e-4,
                    "{up:?} {over:?}"
                );
            }
            let flows: Vec<f64> = cover.iter().map(|m| m.2 / m.0).collect();
            assert!(flows.windows(2).all(|f| f[1] < f[0]), "{flows:?}");
        }
        // The same filament; the ramp and its cover take longer.
        let (fa, fb) = (a.stats.filament_length_mm, b.stats.filament_length_mm);
        assert!((fa - fb).abs() < 1e-6 * fa, "{fa} {fb}");
        assert!(b.stats.print_time_s > a.stats.print_time_s);
    }

    #[test]
    fn scarf_joints_can_ramp_round_the_whole_loop_with_less_material() {
        let mesh = Mesh::cuboid(20.0, 20.0, 2.0);
        let plain = Settings::default();
        let scarf = Settings {
            seam_slope_type: SeamSlopeType::External,
            seam_slope_entire_loop: true,
            scarf_joint_flow_ratio: 0.8,
            ..Settings::default()
        };
        // Per layer: the length of the outer wall's moves, of those that
        // rise, and their filament.
        let walls = |gcode: &str| {
            let mut layers: Vec<[f64; 3]> = Vec::new();
            let (mut at, mut kind) = ([0.0, 0.0], "");
            for line in gcode.lines() {
                if line.starts_with(";Z:") {
                    layers.push([0.0; 3]);
                }
                if let Some(rest) = line.strip_prefix(";TYPE:") {
                    kind = rest;
                }
                let (x, y) = (word(line, 'X'), word(line, 'Y'));
                let next = [x.unwrap_or(at[0]), y.unwrap_or(at[1])];
                let e = word(line, 'E').unwrap_or(0.0);
                if let Some(layer) = layers.last_mut()
                    && kind == "Outer wall"
                    && line.starts_with("G1")
                    && x.is_some()
                    && e > 0.0
                {
                    let d = distance(at, next);
                    layer[0] += d;
                    if word(line, 'Z').is_some() {
                        layer[1] += d;
                    }
                    layer[2] += e;
                }
                at = next;
            }
            layers
        };
        let (flat, scarfed) = (
            walls(&slice(&mesh, &plain).gcode),
            walls(&slice(&mesh, &scarf).gcode),
        );
        assert_eq!(flat.len(), scarfed.len());
        assert_eq!(flat[0], scarfed[0]);
        for (a, b) in flat.iter().zip(&scarfed).skip(1) {
            // The ramp is the whole loop, which the cover goes round again.
            assert!((b[1] - a[0]).abs() < 1e-2, "{a:?} {b:?}");
            assert!((b[0] - 2.0 * a[0]).abs() < 2e-2, "{a:?} {b:?}");
            // Ramp and cover together take 0.8 of the loop's material.
            assert!((b[2] - 0.8 * a[2]).abs() < 1e-3 * a[2], "{a:?} {b:?}");
        }
    }

    #[test]
    fn conditional_scarf_joints_go_only_on_loops_without_sharp_corners() {
        let settings = Settings {
            seam_slope_type: SeamSlopeType::External,
            seam_slope_conditional: true,
            ..Settings::default()
        };
        // Moves that extrude while rising.
        let rising = |mesh: &Mesh, settings: &Settings| {
            (slice(mesh, settings).gcode.lines())
                .filter(|l| l.starts_with("G1") && word(l, 'X').is_some())
                .filter(|l| word(l, 'Z').is_some() && word(l, 'E').unwrap_or(0.0) > 0.0)
                .count()
        };
        let round = slicer_core::primitives::cylinder(10.0, 2.0, 64);
        let square = Mesh::cuboid(20.0, 20.0, 2.0);
        assert!(rising(&round, &settings) > 0);
        assert_eq!(rising(&square, &settings), 0);
        // Corners of 90° are smooth enough below a threshold of 85°.
        let blunt = Settings {
            scarf_angle_threshold: 85.0,
            ..settings.clone()
        };
        assert!(rising(&square, &blunt) > 0);
        let sharp = |points: &[Point], threshold: f64| has_sharp_corner(points, threshold, 0.45);
        // Long sides keep the angles of their own corners.
        let corners = [[0.0, 0.0], [2.0, 0.0], [2.0, 2.0], [0.0, 2.0]];
        assert!(sharp(&corners, 90.1) && !sharp(&corners, 89.9));
        let hexagon = slicer_core::primitives::regular_polygon(5.0, 6);
        assert!(sharp(&hexagon, 120.1) && !sharp(&hexagon, 119.9));
        // A square of 10 mm whose corners are cut into three sides of
        // 0.05 mm, turning by 22.5° at a time, is still sharp; corner by
        // corner (a reach shorter than the sides) it would be 157.5°.
        let mut cut = vec![[0.0, 0.0]];
        for k in 0..16 {
            let (sin, cos) = sin_cos_degrees(22.5 * f64::from(k));
            let length = if k % 4 == 0 { 10.0 } else { 0.05 };
            let [x, y] = cut[cut.len() - 1];
            cut.push([x + length * cos, y + length * sin]);
        }
        assert!(sharp(&cut, 155.0));
        assert!(!sharp(&cut, 89.0));
        assert!(!has_sharp_corner(&cut, 155.0, 1e-3));
        assert!(has_sharp_corner(&cut, 157.6, 1e-3));
        // Round loops stay smooth: a cylinder of radius 10 with 64 facets
        // and one of radius 50 with 1000, whose sides are shorter than the
        // reach.
        let round = slicer_core::primitives::regular_polygon(10.0, 64);
        assert!(!sharp(&round, 155.0));
        let large = slicer_core::primitives::regular_polygon(50.0, 1000);
        assert!(!sharp(&large, 179.0) && sharp(&large, 179.9));
        // A tiny loop turns sharply within the quarter of its length.
        let tiny = slicer_core::primitives::regular_polygon(0.2, 64);
        assert!(sharp(&tiny, 91.0));
    }

    #[test]
    fn firmware_retraction() {
        let mut settings = Settings::default();
        settings.wipe_distance = 1.0;
        let toolpaths = slicer_fdm::generate(&two_cubes(), &settings).unwrap();
        let plain = write_gcode(&toolpaths, &settings).unwrap();
        settings.firmware_retraction = true;
        let firmware = write_gcode(&toolpaths, &settings).unwrap();
        let count = |gcode: &str, word: &str| gcode.lines().filter(|l| *l == word).count();
        let pulls = count(&firmware.gcode, "G10");
        assert!(pulls > 10, "{pulls}");
        // Every pull is undone, no filament moves on its own, no wipe.
        assert!((pulls - count(&firmware.gcode, "G11")) <= 1);
        let alone = |l: &&str| l.starts_with("G1 E") || l.starts_with("G1 X") && l.contains("E-");
        assert!(plain.gcode.lines().any(|l| alone(&l)));
        assert!(!firmware.gcode.lines().any(|l| alone(&l)));
        assert!((firmware.stats.filament_length_mm - plain.stats.filament_length_mm).abs() < 1.0);
    }

    #[test]
    fn wall_loops_end_with_a_move_into_the_part() {
        let mesh = slicer_core::primitives::tube(10.0, 5.0, 2.0, 64);
        let mut settings = Settings::default();
        let toolpaths = slicer_fdm::generate(&mesh, &settings).unwrap();
        let plain = write_gcode(&toolpaths, &settings).unwrap().gcode;
        settings.wipe_on_loops = true;
        let moved = write_gcode(&toolpaths, &settings).unwrap().gcode;
        // The same G-code with one travel more after every wall loop.
        let bare = |line: &str| {
            (line.split_whitespace())
                .filter(|w| !w.starts_with('F'))
                .collect::<Vec<_>>()
                .join(" ")
        };
        let (a, b): (Vec<String>, Vec<String>) = (
            plain.lines().map(bare).collect(),
            moved.lines().map(bare).collect(),
        );
        let (mut i, mut added) = (0, Vec::new());
        for line in &b {
            // The settings at the end differ in the one setting, and the
            // extra travels may round the time to another second.
            if a.get(i) == Some(line)
                || line.starts_with("; wipe_on_loops")
                || line.starts_with("; estimated printing time")
            {
                i += 1;
            } else {
                assert!(line.starts_with("G0 X"), "{line}");
                added.push([word(line, 'X').unwrap(), word(line, 'Y').unwrap()]);
            }
        }
        assert_eq!(i, a.len());
        let loops = (toolpaths.layers.iter().flat_map(|l| &l.paths))
            .filter(|p| p.closed && matches!(p.kind, PathKind::OuterWall | PathKind::InnerWall))
            .count();
        assert!(
            added.len() >= loops - 2 && added.len() <= loops,
            "{} {loops}",
            added.len()
        );
        // Into the ring: never out of the tube nor into its hole.
        let all = toolpaths.layers[1].paths.iter().flat_map(|p| &p.points);
        let (mut low, mut high) = ([f64::MAX; 2], [f64::MIN; 2]);
        for p in all {
            low = [low[0].min(p[0]), low[1].min(p[1])];
            high = [high[0].max(p[0]), high[1].max(p[1])];
        }
        let centre = [(low[0] + high[0]) / 2.0, (low[1] + high[1]) / 2.0];
        for p in added {
            let r = distance(p, centre);
            assert!((5.3..9.7).contains(&r), "{r}");
        }
    }

    #[test]
    fn outer_walls_start_after_pushing_forward_inside() {
        let mesh = slicer_core::primitives::tube(10.0, 5.0, 2.0, 64);
        let mut settings = Settings::default();
        settings.wipe_before_external_loop = true;
        // Outer walls first: they start after travels that retract.
        settings.wall_order = slicer_profiles::WallOrder::OuterInner;
        let toolpaths = slicer_fdm::generate(&mesh, &settings).unwrap();
        let gcode = write_gcode(&toolpaths, &settings).unwrap().gcode;
        let lines: Vec<&str> = gcode.lines().collect();
        // Travel inside, push forward if retracted, travel to the start,
        // the outer wall.
        let at = |l: &str| [word(l, 'X').unwrap(), word(l, 'Y').unwrap()];
        let (mut walls, mut pushed) = (0, 0);
        for (i, line) in lines.iter().enumerate() {
            if *line != ";TYPE:Outer wall" {
                continue;
            }
            walls += 1;
            let before: Vec<&str> = (lines[..i].iter().rev())
                .filter(|l| !l.starts_with(';') && !l.starts_with("M10"))
                .take(3)
                .copied()
                .collect();
            assert!(before[0].starts_with("G0 X"), "{}", before[0]);
            let other = match before[1].starts_with("G1 E") {
                true => {
                    pushed += 1;
                    before[2]
                }
                false => before[1],
            };
            assert!(other.starts_with("G0 X"), "{other}");
            let d = distance(at(before[0]), at(other));
            assert!((d - settings.nozzle_diameter).abs() < 2e-3, "{d}");
        }
        assert!(walls > 5 && pushed >= 1, "{walls} {pushed}");
    }

    #[test]
    fn wall_loops_stop_short_of_the_seam() {
        let square = |kind: PathKind, side: f64| Path {
            kind,
            points: vec![[0.0, 0.0], [side, 0.0], [side, side], [0.0, side]],
            closed: true,
            travel_inside: false,
            extruder: 0,
            object: NO_OBJECT,
            width: None,
            height: None,
            travel: Vec::new(),
            hanging: false,
            overhang: 0,
            loop_length: None,
        };
        let wall = square(PathKind::OuterWall, 10.0);
        assert_eq!(path_points(&wall, 0.0).last(), Some(&[0.0, 0.0]));
        let end = *path_points(&wall, 0.5).last().unwrap();
        assert!(distance(end, [0.0, 0.5]) < 1e-9, "{end:?}");
        // Over a corner: the short last side is gone.
        let strip = Path {
            points: vec![[0.0, 0.0], [30.0, 0.0], [30.0, 2.0], [0.0, 2.0]],
            ..wall.clone()
        };
        let points = path_points(&strip, 15.0);
        assert_eq!(points.len(), 3);
        assert!(distance(points[2], [13.0, 2.0]) < 1e-9, "{points:?}");
        // Not for other loops, nor for loops too short for the gap.
        let fill = square(PathKind::SolidInfill, 10.0);
        assert_eq!(path_points(&fill, 0.5).last(), Some(&[0.0, 0.0]));
        let tiny = square(PathKind::InnerWall, 0.4);
        assert_eq!(path_points(&tiny, 0.5).last(), Some(&[0.0, 0.0]));
    }

    #[test]
    fn small_wall_loops_print_slower() {
        let square = |side: f64, kind: PathKind, closed: bool| Path {
            kind,
            points: vec![[0.0, 0.0], [side, 0.0], [side, side], [0.0, side]],
            closed,
            travel_inside: false,
            extruder: 0,
            object: NO_OBJECT,
            width: None,
            height: None,
            travel: Vec::new(),
            hanging: false,
            overhang: 0,
            loop_length: None,
        };
        let mut settings = Settings::default();
        let small = square(5.0, PathKind::OuterWall, true);
        // Off by default.
        assert_eq!(speed_of(&settings, &small, 3), settings.outer_wall_speed);
        settings.small_perimeter_speed = 15.0;
        // 20 mm round, within a circle of 5 mm radius (31.4 mm).
        assert_eq!(speed_of(&settings, &small, 3), 15.0);
        let inner = square(5.0, PathKind::InnerWall, true);
        assert_eq!(speed_of(&settings, &inner, 3), 15.0);
        // 40 mm round is not small; open lines and infill are no loops.
        let large = square(10.0, PathKind::OuterWall, true);
        assert_eq!(speed_of(&settings, &large, 3), settings.outer_wall_speed);
        let open = square(5.0, PathKind::OuterWall, false);
        assert_eq!(speed_of(&settings, &open, 3), settings.outer_wall_speed);
        let infill = square(5.0, PathKind::SolidInfill, true);
        assert_eq!(speed_of(&settings, &infill, 3), settings.infill_speed);
        // Never faster than the wall's own speed.
        settings.small_perimeter_speed = 500.0;
        assert_eq!(speed_of(&settings, &small, 3), settings.outer_wall_speed);

        // The pieces an overhang cuts a small loop into still count as
        // small, overhanging ones too; those of a large loop do not.
        settings.small_perimeter_speed = 15.0;
        settings.overhang_speed = 10.0;
        let piece = |kind: PathKind, loop_length: f64| Path {
            loop_length: Some(loop_length),
            ..square(5.0, kind, false)
        };
        assert_eq!(
            speed_of(&settings, &piece(PathKind::OuterWall, 20.0), 3),
            15.0
        );
        assert_eq!(
            speed_of(&settings, &piece(PathKind::InnerWall, 20.0), 3),
            15.0
        );
        let large = piece(PathKind::OuterWall, 40.0);
        assert_eq!(speed_of(&settings, &large, 3), settings.outer_wall_speed);
        // The overhang speed stays where it is slower, and the small speed
        // where that is.
        let hanging = piece(PathKind::OverhangWall, 20.0);
        assert_eq!(speed_of(&settings, &hanging, 3), 10.0);
        settings.overhang_speed = 25.0;
        assert_eq!(speed_of(&settings, &hanging, 3), 15.0);
        // Likewise with the speed of an overhang band.
        settings.overhang_3_4_speed = 8.0;
        let band = Path {
            overhang: 3,
            ..piece(PathKind::OuterWall, 20.0)
        };
        assert_eq!(speed_of(&settings, &band, 3), 8.0);
        settings.overhang_3_4_speed = 40.0;
        assert_eq!(speed_of(&settings, &band, 3), 15.0);
    }

    #[test]
    fn top_surfaces_and_gap_infill_have_speeds_of_their_own() {
        let mut settings = Settings::default();
        // Unset, they keep the speeds of solid infill and inner walls.
        let top = |s: &Settings| path_speed(s, PathKind::TopSurface, 3);
        let gap = |s: &Settings| path_speed(s, PathKind::GapFill, 3);
        assert_eq!(top(&settings), settings.infill_speed);
        assert_eq!(gap(&settings), settings.inner_wall_speed);
        settings.top_surface_speed = 35.0;
        settings.gap_infill_speed = 25.0;
        assert_eq!(top(&settings), 35.0);
        assert_eq!(gap(&settings), 25.0);
        // The first layer keeps its own speed.
        let first = path_speed(&settings, PathKind::TopSurface, 0);
        assert_eq!(first, settings.first_layer_speed);
        assert_eq!(label(PathKind::TopSurface), "Top surface");
    }

    fn slice(mesh: &Mesh, settings: &Settings) -> Output {
        write_gcode(&slicer_fdm::generate(mesh, settings).unwrap(), settings).unwrap()
    }

    #[test]
    fn max_volumetric_speed_slows_thick_lines_in_proportion() {
        let mesh = Mesh::cuboid(20.0, 20.0, 6.0);
        // The feed rates of the sparse infill above the first layer, and
        // the print time.
        let infill = |settings: &Settings| {
            let output = slice(&mesh, settings);
            let (mut feeds, mut z, mut feed, mut this) = (Vec::new(), 0.0, 0.0, false);
            for line in output.gcode.lines() {
                if let Some(height) = line.strip_prefix(";Z:") {
                    z = height.parse().unwrap();
                }
                if let Some(name) = line.strip_prefix(";TYPE:") {
                    this = name == "Sparse infill";
                }
                if let Some(f) = word(line, 'F') {
                    feed = f;
                }
                let moving = word(line, 'X').is_some() || word(line, 'Y').is_some();
                if this && moving && word(line, 'E').is_some_and(|e| e > 0.0) && z > 0.3 {
                    feeds.push(feed);
                }
            }
            feeds.sort_by(f64::total_cmp);
            feeds.dedup();
            (feeds, output.stats.print_time_s)
        };
        let plain = Settings {
            min_layer_time: 0.0,
            fan_layer_time: 0.0,
            ..Settings::default()
        };
        let (feeds, time) = infill(&plain);
        assert_eq!(feeds, [plain.infill_speed * 60.0]);
        // 3 mm³/s through lines of 0.45 × 0.2 mm: 33.3 mm/s.
        let limited = Settings {
            max_volumetric_speed: 3.0,
            ..plain.clone()
        };
        let (slow, slow_time) = infill(&limited);
        assert_eq!(slow, [2000.0]);
        assert!(slow_time > time, "{slow_time} {time}");
        // The extruder's own limit comes first; 0 lifts it.
        let own = Settings {
            filament_max_volumetric_speed: "1.5".into(),
            ..limited.clone()
        };
        assert_eq!(infill(&own).0, [1000.0]);
        let free = Settings {
            extruder_count: 2,
            filament_max_volumetric_speed: "0, 1.5".into(),
            ..limited.clone()
        };
        assert_eq!(infill(&free).0, [plain.infill_speed * 60.0]);
        // Combined over two layers the lines are twice as thick and half as
        // fast; what stays sparse on one layer only keeps its speed.
        let combined = Settings {
            infill_combination: true,
            ..limited.clone()
        };
        assert_eq!(infill(&combined).0, [1000.0, 2000.0]);
        let unlimited = Settings {
            max_volumetric_speed: 0.0,
            ..combined
        };
        assert_eq!(infill(&unlimited).0, [plain.infill_speed * 60.0]);
    }

    #[test]
    fn outside_lines_keep_to_the_external_volumetric_speed() {
        let mesh = Mesh::cuboid(20.0, 20.0, 6.0);
        // The feed rates of each line type above the first layer.
        let feeds = |settings: &Settings| {
            let output = slice(&mesh, settings);
            let mut feeds: BTreeMap<String, Vec<f64>> = BTreeMap::new();
            let (mut z, mut feed, mut kind) = (0.0, 0.0, String::new());
            for line in output.gcode.lines() {
                if let Some(height) = line.strip_prefix(";Z:") {
                    z = height.parse().unwrap();
                }
                if let Some(name) = line.strip_prefix(";TYPE:") {
                    kind = name.to_string();
                }
                if let Some(f) = word(line, 'F') {
                    feed = f;
                }
                let moving = word(line, 'X').is_some() || word(line, 'Y').is_some();
                if moving && word(line, 'E').is_some_and(|e| e > 0.0) && z > 0.3 {
                    let list = feeds.entry(kind.clone()).or_default();
                    if !list.contains(&feed) {
                        list.push(feed);
                    }
                }
            }
            feeds
        };
        let plain = Settings {
            min_layer_time: 0.0,
            fan_layer_time: 0.0,
            ..Settings::default()
        };
        let free = feeds(&plain);
        let external = Settings {
            max_external_volumetric_speed: 1.5,
            ..plain.clone()
        };
        let everywhere = Settings {
            max_volumetric_speed: 1.5,
            ..plain.clone()
        };
        let (outside, all) = (feeds(&external), feeds(&everywhere));
        // Outer walls and top surfaces as with the limit for all lines, the
        // others at their own speed.
        for kind in ["Outer wall", "Top surface"] {
            assert_eq!(outside[kind], all[kind], "{kind}");
            assert!(outside[kind][0] < free[kind][0], "{kind}");
        }
        for kind in ["Inner wall", "Sparse infill"] {
            assert_eq!(outside[kind], free[kind], "{kind}");
        }
        // The lower of both limits counts.
        let lower = Settings {
            max_volumetric_speed: 1.0,
            ..plain.clone()
        };
        let both = Settings {
            max_volumetric_speed: 1.0,
            ..external.clone()
        };
        assert_eq!(feeds(&both)["Outer wall"], feeds(&lower)["Outer wall"]);
        // Ironed top surfaces keep the higher limit.
        let ironed = Settings {
            ironing: true,
            ..external.clone()
        };
        assert_eq!(feeds(&ironed)["Top surface"], free["Top surface"]);
        // The extruder's own limit comes first; 0 lifts it.
        let own = Settings {
            filament_max_external_volumetric_speed: "0".into(),
            ..external.clone()
        };
        assert_eq!(feeds(&own)["Outer wall"], free["Outer wall"]);
    }

    /// For extruding moves that follow each other without anything else
    /// moving in between: how many change the flow q (mm³/s) by more than
    /// a slope of `slope` mm³/s² allows over the longer of the two (q²
    /// changes by at most 2 * slope * A * l for a move of l mm taking A
    /// mm³ per mm), and how many change it at all.
    fn flow_changes(gcode: &str, slope: f64, filament_diameter: f64) -> (usize, usize) {
        let area = PI * (filament_diameter / 2.0).powi(2);
        let (mut too_fast, mut changes) = (0, 0);
        let (mut at, mut feed) = ([0.0, 0.0], 0.0);
        let mut last: Option<(f64, f64)> = None;
        for line in gcode.lines() {
            if let Some(f) = word(line, 'F') {
                feed = f / 60.0;
            }
            let (x, y) = (word(line, 'X'), word(line, 'Y'));
            if x.is_none() && y.is_none() {
                if line.starts_with('G') {
                    last = None;
                }
                continue;
            }
            let to = [x.unwrap_or(at[0]), y.unwrap_or(at[1])];
            let length = distance(at, to);
            at = to;
            let e = word(line, 'E').filter(|&e| e > 0.0 && line.starts_with("G1 "));
            let Some(e) = e.filter(|_| length > 0.0 && word(line, 'Z').is_none()) else {
                last = None;
                continue;
            };
            let volume = e * area;
            let q2 = (feed * volume / length).powi(2);
            if let Some((before, before_volume)) = last {
                let allowed = 2.0 * slope * volume.max(before_volume);
                if (q2 - before).abs() > allowed * 1.05 + 0.005 * q2.max(before) {
                    too_fast += 1;
                }
                if (q2 - before).abs() > 0.01 * q2 {
                    changes += 1;
                }
            }
            last = Some((q2, volume));
        }
        (too_fast, changes)
    }

    #[test]
    fn extrusion_rate_smoothing_ramps_the_flow_between_lines() {
        // A slab over a block: its outer walls turn into overhangs and back
        // without a travel.
        let mut mesh = Mesh::cuboid(10.0, 10.0, 4.0);
        let mut slab = Mesh::cuboid(20.0, 10.0, 2.0);
        slab.translate([-5.0, 0.0, 4.0]);
        mesh.merge(&slab);
        let plain = Settings {
            overhang_speed: 10.0,
            outer_wall_speed: 100.0,
            min_layer_time: 0.0,
            fan_layer_time: 0.0,
            arc_fitting: true,
            ..Settings::default()
        };
        let slope = 2.0;
        let smooth = Settings {
            max_volumetric_extrusion_rate_slope: slope,
            max_volumetric_extrusion_rate_slope_segment_length: 1.0,
            ..plain.clone()
        };
        let (before, after) = (slice(&mesh, &plain), slice(&mesh, &smooth));
        let d = plain.filament_diameter;
        let (too_fast, _) = flow_changes(&before.gcode, slope, d);
        assert!(too_fast > 4, "{too_fast}");
        let (too_fast, changes) = flow_changes(&after.gcode, slope, d);
        assert_eq!(too_fast, 0);
        assert!(changes > 20, "{changes}");
        // It only slows down, with the same filament, and fits no arcs.
        let (b, a) = (&before.stats, &after.stats);
        assert!(a.print_time_s > b.print_time_s + 1.0, "{a:?} {b:?}");
        assert!((a.filament_length_mm - b.filament_length_mm).abs() < 1e-3);
        assert!(
            after
                .gcode
                .lines()
                .all(|l| !l.starts_with("G2 ") && !l.starts_with("G3 "))
        );
        // The overhangs keep their own speed, the outer walls ramp down to
        // it before them.
        let mut kind = "";
        let mut feeds = Vec::new();
        for line in after.gcode.lines() {
            if let Some(name) = line.strip_prefix(";TYPE:") {
                kind = name;
            } else if let Some(f) = word(line, 'F')
                .filter(|_| line.starts_with("G1 X") && word(line, 'E').is_some_and(|e| e > 0.0))
            {
                feeds.push((kind, f));
            }
        }
        assert!(
            feeds
                .iter()
                .all(|&(k, f)| k != "Overhang wall" || f == 600.0)
        );
        let ramped = feeds
            .iter()
            .filter(|&&(k, f)| k == "Outer wall" && f > 600.0 && f < 6000.0)
            .count();
        assert!(ramped > 10, "{ramped}");
        // Only on external walls: the other lines keep their own speeds.
        let external = Settings {
            extrusion_rate_smoothing_external_perimeter_only: true,
            ..smooth.clone()
        };
        let inner_feeds = |gcode: &str| {
            let mut kind = String::new();
            let mut seen = std::collections::BTreeSet::new();
            for line in gcode.lines() {
                if let Some(name) = line.strip_prefix(";TYPE:") {
                    kind = name.to_string();
                } else if let Some(f) = word(line, 'F').filter(|_| {
                    line.starts_with("G1 X") && word(line, 'E').is_some_and(|e| e > 0.0)
                }) && !matches!(kind.as_str(), "Outer wall" | "Overhang wall")
                {
                    seen.insert((kind.clone(), f.to_bits()));
                }
            }
            seen
        };
        let straight_plain = Settings {
            arc_fitting: false,
            ..plain.clone()
        };
        let only = slice(&mesh, &external).gcode;
        assert_eq!(
            inner_feeds(&only),
            inner_feeds(&slice(&mesh, &straight_plain).gcode)
        );
        let mut kind = "";
        let mut ramped_outer = 0;
        for line in only.lines() {
            if let Some(name) = line.strip_prefix(";TYPE:") {
                kind = name;
            } else if let Some(f) = word(line, 'F')
                .filter(|_| line.starts_with("G1 X") && word(line, 'E').is_some_and(|e| e > 0.0))
                && kind == "Outer wall"
                && f > 600.0
                && f < 6000.0
            {
                ramped_outer += 1;
            }
        }
        assert!(ramped_outer > 10, "{ramped_outer}");
        // A steep slope changes nothing but the arcs.
        let steep = Settings {
            max_volumetric_extrusion_rate_slope: 100_000.0,
            arc_fitting: false,
            ..smooth.clone()
        };
        let straight = Settings {
            arc_fitting: false,
            ..plain.clone()
        };
        let moves = |s: &Settings| moves_only(&slice(&mesh, s).gcode).to_string();
        assert_eq!(moves(&steep), moves(&straight));
    }

    #[test]
    fn line_types_may_accelerate_differently() {
        let mesh = Mesh::cuboid(20.0, 20.0, 2.0);
        let plain = Settings::default();
        let tuned = Settings {
            outer_wall_acceleration: 500.0,
            infill_acceleration: 3000.0,
            travel_acceleration: 5000.0,
            ..Settings::default()
        };
        let (a, b) = (slice(&mesh, &plain), slice(&mesh, &tuned));
        assert!(!a.gcode.contains("M204") && !a.gcode.contains("ACCEL="));
        // The acceleration in force for every move, by line type.
        let mut accel = None;
        let mut kind = String::new();
        let mut seen = std::collections::BTreeMap::new();
        for line in b.gcode.lines() {
            if let Some(rest) = line.strip_prefix("M204 S") {
                accel = rest.parse::<f64>().ok();
            } else if let Some(rest) = line.strip_prefix(";TYPE:") {
                kind = rest.to_owned();
            } else if line.starts_with("G1 X") || line.starts_with("G0 X") {
                let what = if word(line, 'E').is_some_and(|e| e > 0.0) {
                    kind.clone()
                } else {
                    "travel".to_owned()
                };
                seen.entry(what).or_insert_with(Vec::new).push(accel);
            }
        }
        let all = |what: &str, want: f64| {
            let got = &seen[what];
            assert!(got.iter().all(|&a| a == Some(want)), "{what}: {got:?}");
        };
        all("Outer wall", 500.0);
        all("Sparse infill", 3000.0);
        all("travel", 5000.0);
        // Unset types take `acceleration`.
        all("Inner wall", tuned.acceleration);
        // Slower walls, faster infill and travel: the estimate follows.
        let walls_only = Settings {
            outer_wall_acceleration: 200.0,
            ..Settings::default()
        };
        let c = slice(&mesh, &walls_only);
        let time = |o: &Output| o.stats.print_time_s;
        assert!(
            time(&c) > time(&a) && time(&b) < time(&c),
            "{} {} {}",
            time(&a),
            time(&b),
            time(&c)
        );
        // Klipper sets it with its own command.
        let klipper = Settings {
            flavor: Flavor::Klipper,
            ..tuned
        };
        let k = slice(&mesh, &klipper);
        assert!(k.gcode.contains(
            "SET_VELOCITY_LIMIT ACCEL=500
"
        ));
        assert!(!k.gcode.contains("M204"));
    }

    #[test]
    fn times_per_line_type_add_up() {
        let output = slice(&Mesh::cuboid(20.0, 20.0, 4.0), &Settings::default());
        let stats = &output.stats;
        let sum: f64 = stats.times.iter().map(|(_, t)| t).sum();
        let layers = stats.print_time_s - stats.time_start_end_s - stats.time_heating_s;
        assert!((sum - layers).abs() < 1e-6, "{sum}");
        let kinds: Vec<Option<PathKind>> = stats.times.iter().map(|(k, _)| *k).collect();
        for kind in [
            None,
            Some(PathKind::Skirt),
            Some(PathKind::OuterWall),
            Some(PathKind::SparseInfill),
        ] {
            assert!(kinds.contains(&kind), "{kind:?} in {kinds:?}");
        }
        assert!(stats.times.iter().all(|(_, t)| *t > 0.0));
    }

    /// Value of the word starting with `letter` in a G-code line.
    fn word(line: &str, letter: char) -> Option<f64> {
        line.split(';')
            .next()?
            .split_whitespace()
            .skip(1)
            .find_map(|w| w.strip_prefix(letter).and_then(|v| v.parse().ok()))
    }

    #[test]
    fn progress_grows_to_the_end_and_leaves_the_output_alone() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let mesh = Mesh::cuboid(20.0, 20.0, 30.0);
        let mut settings = Settings::default();
        settings.layer_height = 0.1;
        let progress = Progress::new();
        let finished = AtomicBool::new(false);
        let (output, samples) = std::thread::scope(|scope| {
            let watcher = scope.spawn(|| {
                let mut samples = vec![progress.fraction()];
                while !finished.load(Ordering::Relaxed) {
                    samples.push(progress.fraction());
                    std::thread::yield_now();
                }
                samples.push(progress.fraction());
                samples
            });
            let stop = AtomicBool::new(false);
            let mut warnings = slicer_core::Diagnostics::new();
            let toolpaths = slicer_fdm::generate_with_progress(
                &mesh,
                &settings,
                &mut warnings,
                &stop,
                &progress,
            )
            .unwrap();
            assert_eq!(progress.step(), Step::Ordering);
            assert_eq!(progress.fraction(), 0.91);
            let output = write_gcode_with_progress(&toolpaths, &settings, &progress).unwrap();
            finished.store(true, Ordering::Relaxed);
            (output, watcher.join().unwrap())
        });
        assert!(samples.windows(2).all(|w| w[0] <= w[1]), "{samples:?}");
        assert_eq!(samples.last(), Some(&1.0));
        assert!(samples.iter().any(|&s| s > 0.0 && s < 1.0));
        assert_eq!(progress.step(), Step::Done);
        assert_eq!(output, slice(&mesh, &settings));
    }

    #[test]
    fn each_filament_is_weighed_with_its_own_density() {
        let mesh = Mesh::cuboid(10.0, 10.0, 2.0);
        let mut settings = Settings::default();
        settings.set("extruder_count", "2").unwrap();
        // The second extruder prints the walls.
        settings.set("outer_wall_extruder", "2").unwrap();
        settings.set("filament_density", "1.2").unwrap();
        let single = slice(&mesh, &settings).stats;
        settings.set("filament_densities", "1.2,2.4").unwrap();
        let both = slice(&mesh, &settings).stats;
        assert_eq!(single.filament_length_mm, both.filament_length_mm);
        // What the second extruder used counts twice.
        let second = |stats: &Stats| stats.extruders[1].filament_weight_g;
        assert!((second(&both) - 2.0 * second(&single)).abs() < 1e-9);
        let grown = both.filament_weight_g - single.filament_weight_g;
        assert!((grown - second(&single)).abs() < 1e-9);
        assert_eq!(
            both.extruders[0].filament_weight_g,
            single.extruders[0].filament_weight_g
        );
        // Layers and objects add up to the same weight.
        let layers: f64 = both.layer_stats.iter().map(|u| u.filament_weight_g).sum();
        let objects: f64 = both.objects.iter().map(|o| o.usage.filament_weight_g).sum();
        assert!((layers - objects).abs() < 1e-9, "{layers} {objects}");
        assert!(layers > single.filament_weight_g);
    }

    #[test]
    fn pressure_advance_is_set_for_the_firmware() {
        let mesh = Mesh::cuboid(10.0, 10.0, 2.0);
        let set = Settings {
            pressure_advance: 0.04,
            ..Settings::default()
        };
        assert!(slice(&mesh, &set).gcode.contains(
            "
M83
M900 K0.04
"
        ));
        let klipper = Settings {
            flavor: Flavor::Klipper,
            ..set
        };
        let gcode = slice(&mesh, &klipper).gcode;
        assert!(gcode.contains(
            "
SET_PRESSURE_ADVANCE ADVANCE=0.04
"
        ));
        let off = slice(&mesh, &Settings::default()).gcode;
        assert!(!off.contains("M900") && !off.contains("PRESSURE_ADVANCE"));
    }

    #[test]
    fn small_layers_slow_down_to_the_minimum_layer_time() {
        let mesh = Mesh::cuboid(15.0, 15.0, 3.0);
        let fast = slice(&mesh, &Settings::default());
        let set = Settings {
            min_layer_time: 25.0,
            ..Settings::default()
        };
        let slow = slice(&mesh, &set);
        let layers = slow.stats.layers as f64;
        let per_layer = fast.stats.print_time_s / layers;
        assert!(per_layer < 25.0 * 0.6, "{per_layer}");
        // Close to 25 seconds a layer; acceleration makes it inexact.
        let time = slow.stats.print_time_s;
        assert!(
            time > layers * 25.0 * 0.85 && time < layers * 25.0 * 1.2,
            "{time}"
        );
        // The same material, and extrusion never slower than the minimum.
        assert!((slow.stats.filament_length_mm - fast.stats.filament_length_mm).abs() < 1e-6);
        let mut feed = 0.0;
        for line in slow.gcode.lines() {
            if let Some(f) = word(line, 'F') {
                feed = f;
            }
            if line.starts_with("G1 X") && word(line, 'E').is_some_and(|e| e > 0.0) {
                assert!(feed >= set.min_print_speed * 60.0 - 1e-9, "{line}");
            }
        }
        // A floor of 30 mm/s keeps the layers shorter.
        let floor = Settings {
            min_print_speed: 35.0,
            ..set
        };
        assert!(slice(&mesh, &floor).stats.print_time_s < time);
    }

    #[test]
    fn vase_mode_rises_in_one_line() {
        let mesh = Mesh::cuboid(20.0, 20.0, 5.0);
        let settings = Settings {
            spiral_vase: true,
            ..Settings::default()
        };
        let toolpaths = slicer_fdm::generate(&mesh, &settings).unwrap();
        let bottom = settings.bottom_layers as usize;
        for layer in &toolpaths.layers[bottom..] {
            assert!(layer.spiral);
            assert_eq!(layer.paths.len(), 1, "one wall, nothing inside");
        }
        assert!(!toolpaths.layers[bottom - 1].spiral);
        let gcode = write_gcode(&toolpaths, &settings).unwrap().gcode;
        // From the first spiral layer on, no move of Z alone, and Z never
        // goes down while extruding up to the top.
        let start = gcode
            .split(";LAYER_CHANGE")
            .take(bottom + 1)
            .map(|part| part.len() + ";LAYER_CHANGE".len())
            .sum::<usize>()
            - ";LAYER_CHANGE".len();
        let spiral = &gcode[start..gcode.rfind(settings.end_gcode.as_str()).unwrap()];
        let mut z = 0.0;
        let mut rising = 0;
        for line in spiral.lines() {
            if line.starts_with("G1 Z") {
                panic!("separate Z move in vase mode: {line}");
            }
            if let (true, Some(next)) = (line.starts_with("G1 X"), word(line, 'Z')) {
                assert!(next >= z - 1e-9, "{line}");
                z = next;
                rising += 1;
            }
        }
        // Four sides a layer, each climbing on its way.
        assert_eq!(rising, 4 * (toolpaths.layers.len() - bottom));
        assert!((z - 5.0).abs() < 1e-6, "{z}");
    }

    /// One loop of vase mode in the G-code: where the nozzle was before its
    /// first rising move, how high it was then, and the height of every
    /// rising move.
    struct Rising {
        start: Point,
        before: f64,
        heights: Vec<f64>,
    }

    /// The rising loops of every layer of `gcode` and the number of moves
    /// of Z alone on it.
    fn rising_loops(gcode: &str) -> Vec<(Vec<Rising>, usize)> {
        let mut layers: Vec<(Vec<Rising>, usize)> = Vec::new();
        let (mut at, mut z, mut rising) = ([0.0, 0.0], 0.0, false);
        for line in gcode.lines() {
            if line.starts_with(";LAYER_CHANGE") {
                layers.push((Vec::new(), 0));
                rising = false;
                continue;
            }
            if !(line.starts_with("G0") || line.starts_with("G1")) {
                continue;
            }
            let (x, y, to) = (word(line, 'X'), word(line, 'Y'), word(line, 'Z'));
            let climbs = x.is_some() && to.is_some() && word(line, 'E').is_some();
            if let Some(layer) = layers.last_mut() {
                if climbs && !rising {
                    layer.0.push(Rising {
                        start: at,
                        before: z,
                        heights: Vec::new(),
                    });
                }
                if let (true, Some(to), Some(last)) = (climbs, to, layer.0.last_mut()) {
                    last.heights.push(to);
                }
                if x.is_none() && to.is_some() {
                    layer.1 += 1;
                }
            }
            rising = climbs;
            at = [x.unwrap_or(at[0]), y.unwrap_or(at[1])];
            z = to.unwrap_or(z);
        }
        layers
    }

    /// Checks that every rising loop of the layers of `toolpaths` from
    /// `first` on climbs steadily from the height of the layer below to its
    /// own, and returns the starts of the loops of every such layer.
    fn check_rising(gcode: &str, toolpaths: &Toolpaths, first: usize) -> Vec<Vec<Point>> {
        let layers = rising_loops(gcode);
        assert_eq!(layers.len(), toolpaths.layers.len());
        let mut starts = Vec::new();
        for (index, (loops, _)) in layers.iter().enumerate().skip(first) {
            let (z, below) = (toolpaths.layers[index].z, toolpaths.layers[index - 1].z);
            assert_eq!(loops.len(), toolpaths.layers[index].paths.len(), "{index}");
            for l in loops {
                assert!(
                    (l.before - below).abs() < 1e-6,
                    "{index}: from {}",
                    l.before
                );
                assert!(l.heights[0] > below && l.heights[0] < z, "{index}");
                assert!(l.heights.windows(2).all(|w| w[1] >= w[0]), "{index}");
                let top = l.heights[l.heights.len() - 1];
                assert!((top - z).abs() < 1e-6, "{index}: to {top}");
            }
            starts.push(loops.iter().map(|l| l.start).collect());
        }
        starts
    }

    /// Two cylinders 16 mm across, 6 mm high, side by side.
    fn two_cylinders() -> [Mesh; 2] {
        [80.0, 110.0].map(|x| {
            let mut mesh = slicer_core::primitives::cylinder(8.0, 6.0, 64);
            mesh.translate([x, 100.0, 0.0]);
            mesh
        })
    }

    #[test]
    fn vase_mode_spirals_every_island() {
        let settings = Settings {
            spiral_vase: true,
            ..Settings::default()
        };
        let toolpaths = plate(&two_cylinders(), &[], &settings);
        let bottom = settings.bottom_layers as usize;
        for layer in &toolpaths.layers[bottom..] {
            assert!(layer.rises());
            assert_eq!(layer.paths.len(), 2);
        }
        let gcode = write_gcode(&toolpaths, &settings).unwrap().gcode;
        let starts = check_rising(&gcode, &toolpaths, bottom);
        // Every island goes on where it started on the layer below, and the
        // layer starts with the island the layer below ended with.
        let mut last: [Option<Point>; 2] = [None, None];
        let mut end: Option<Point> = None;
        for (layer, loops) in starts.iter().enumerate() {
            assert_eq!(loops.len(), 2);
            if let Some(end) = end {
                assert!(distance(end, loops[0]) < 0.5, "{layer}: {end:?} {loops:?}");
            }
            assert!(distance(loops[0], loops[1]) > 20.0, "a travel between them");
            for &start in loops {
                let island = usize::from(start[0] > 100.0);
                if let Some(before) = last[island] {
                    assert!(
                        distance(before, start) < 0.5,
                        "{layer}: {before:?} {start:?}"
                    );
                }
                last[island] = Some(start);
            }
            assert!(last.iter().all(Option::is_some));
            end = Some(loops[1]);
        }
        // Between them the nozzle retracts, travels and goes down again:
        // one move of Z alone a layer.
        let body =
            |gcode: &str| gcode[..gcode.rfind(settings.end_gcode.as_str()).unwrap()].to_string();
        let layers = rising_loops(&body(&gcode));
        assert!(layers[bottom..].iter().all(|(_, z_moves)| *z_moves == 1));
        let retractions: Vec<usize> = body(&gcode)
            .split(";LAYER_CHANGE")
            .skip(bottom + 1)
            .map(|layer| layer.lines().filter(|l| l.starts_with("G1 E-")).count())
            .collect();
        // The first spiral layer also comes from the infill of the bottom,
        // the last retracts at the end.
        let inner = &retractions[1..retractions.len() - 1];
        assert!(inner.iter().all(|&count| count == 1), "{retractions:?}");
        // With a lift the travel comes down where the next loop starts.
        let lifted = Settings {
            z_hop: 0.4,
            ..settings.clone()
        };
        let toolpaths = plate(&two_cylinders(), &[], &lifted);
        let gcode = write_gcode(&toolpaths, &lifted).unwrap().gcode;
        check_rising(&gcode, &toolpaths, bottom);
        let layers = rising_loops(&body(&gcode));
        let moves: Vec<usize> = layers.iter().map(|(_, z_moves)| *z_moves).collect();
        assert!(moves[bottom + 1..].iter().all(|&n| n == 2), "{moves:?}");
    }

    #[test]
    fn vase_mode_follows_a_model_into_two_branches() {
        // A block 3 mm high with two legs on it, 10 mm apart.
        let mut mesh = Mesh::cuboid(30.0, 10.0, 3.0);
        for x in [0.0, 20.0] {
            let mut leg = Mesh::cuboid(10.0, 10.0, 3.0);
            leg.translate([x, 0.0, 3.0]);
            mesh.merge(&leg);
        }
        let settings = Settings {
            spiral_vase: true,
            ..Settings::default()
        };
        let toolpaths = slicer_fdm::generate(&mesh, &settings).unwrap();
        let bottom = settings.bottom_layers as usize;
        let counts: Vec<usize> = toolpaths.layers[bottom..]
            .iter()
            .map(|layer| {
                assert!(layer.rises());
                layer.paths.len()
            })
            .collect();
        let split = counts.iter().position(|&n| n == 2).unwrap();
        assert!(split > 0);
        assert!(counts[..split].iter().all(|&n| n == 1));
        assert!(counts[split..].iter().all(|&n| n == 2));
        let gcode = write_gcode(&toolpaths, &settings).unwrap().gcode;
        let starts = check_rising(&gcode, &toolpaths, bottom);
        // The first layer of the legs goes on where the block ended, and
        // every leg where it started on the layer below.
        let end = starts[split - 1][0];
        assert!(distance(end, starts[split][0]) < 0.5, "{end:?}");
        let right = (toolpaths.layers[bottom].paths[0].points.iter())
            .map(|p| p[0])
            .fold(0.0, f64::max);
        let mut last: [Option<Point>; 2] = [None, None];
        for loops in &starts[split..] {
            for &start in loops {
                let leg = usize::from(start[0] > right - 15.0);
                if let Some(before) = last[leg] {
                    assert!(distance(before, start) < 0.5, "{before:?} {start:?}");
                }
                last[leg] = Some(start);
            }
        }
        assert!(last.iter().all(Option::is_some));
    }

    #[test]
    fn vase_islands_slow_down_to_the_minimum_layer_time() {
        let settings = Settings {
            spiral_vase: true,
            bottom_layers: 1,
            ..Settings::default()
        };
        let slow = Settings {
            min_layer_time: 6.0,
            ..settings.clone()
        };
        let layers_time = |settings: &Settings| {
            let toolpaths = plate(&two_cylinders(), &[], settings);
            let stats = write_gcode(&toolpaths, settings).unwrap().stats;
            (
                stats.print_time_s - stats.time_start_end_s,
                stats.layers as f64,
            )
        };
        let (fast, layers) = layers_time(&settings);
        let (time, _) = layers_time(&slow);
        // Both islands and the travel between them make up the layer time.
        assert!(fast < 0.85 * 6.0 * layers, "{fast}");
        assert!(time > 0.85 * 6.0 * layers, "{time}");
    }

    #[test]
    fn top_surfaces_are_ironed_with_little_material() {
        // A step: the lower block's top shows beside the upper one.
        let mut mesh = Mesh::cuboid(30.0, 20.0, 2.0);
        let mut upper = Mesh::cuboid(10.0, 20.0, 2.0);
        upper.translate([0.0, 0.0, 2.0]);
        mesh.merge(&upper);
        let settings = Settings {
            ironing: true,
            ..Settings::default()
        };
        let toolpaths = slicer_fdm::generate(&mesh, &settings).unwrap();
        let ironed: Vec<usize> = (0..toolpaths.layers.len())
            .filter(|&i| {
                toolpaths.layers[i]
                    .paths
                    .iter()
                    .any(|p| p.kind == PathKind::Ironing)
            })
            .collect();
        // The top of the step and the top of the tower, nothing else.
        assert_eq!(ironed.len(), 2, "{ironed:?}");
        assert_eq!(*ironed.last().unwrap(), toolpaths.layers.len() - 1);
        let gcode = write_gcode(&toolpaths, &settings).unwrap().gcode;
        let filament_area = PI * (settings.filament_diameter / 2.0).powi(2);
        let full = settings.line_width * settings.layer_height / filament_area;
        let mut ironing = false;
        let (mut checked, mut feed) = (0, 0.0);
        for line in gcode.lines() {
            if let Some(kind) = line.strip_prefix(";TYPE:") {
                ironing = kind == "Ironing";
            }
            if let Some(f) = word(line, 'F') {
                feed = f;
            }
            let (Some(_), Some(e)) = (word(line, 'X'), word(line, 'E')) else {
                continue;
            };
            if ironing && line.starts_with("G1") && e > 0.0 {
                assert_eq!(feed, settings.ironing_speed * 60.0, "{line}");
                checked += 1;
            }
        }
        assert!(checked > 10);
        let without = slicer_fdm::generate(
            &mesh,
            &Settings {
                ironing: false,
                ..settings.clone()
            },
        )
        .unwrap();
        let with_gcode = write_gcode(&toolpaths, &settings).unwrap();
        let without_gcode = write_gcode(&without, &settings).unwrap();
        // A tenth of the material of a normal line, per millimetre.
        let extra = with_gcode.stats.filament_length_mm - without_gcode.stats.filament_length_mm;
        let ironed_length: f64 = ironed
            .iter()
            .flat_map(|&i| &toolpaths.layers[i].paths)
            .filter(|p| p.kind == PathKind::Ironing)
            .map(slicer_fdm::Path::length)
            .sum();
        assert!((extra - ironed_length * full * 0.1).abs() < 1e-3, "{extra}");
    }

    #[test]
    fn travels_go_round_the_hole_of_a_tube() {
        let mut tube = Mesh::cuboid(30.0, 30.0, 2.0);
        let mut hole = Mesh::cuboid(10.0, 10.0, 2.0);
        hole.translate([10.0, 10.0, 0.0]);
        hole.flip();
        tube.merge(&hole);
        // Travels that pass over the hole, more than a line width inside it,
        // and retractions; the tube sits in the middle of the bed.
        let over_the_hole = |gcode: &str| {
            let (mut crossing, mut retractions) = (0, 0);
            let mut at: Option<Point> = None;
            let lo = 110.0 - 15.0 + 10.0 + 0.5;
            let hi = 110.0 - 15.0 + 20.0 - 0.5;
            for line in gcode.lines() {
                let (Some(x), Some(y)) = (word(line, 'X'), word(line, 'Y')) else {
                    if line.starts_with("G1 E-") {
                        retractions += 1;
                    }
                    continue;
                };
                if let (true, Some(from)) = (line.starts_with("G0"), at) {
                    let over = (1..20).any(|k| {
                        let t = f64::from(k) / 20.0;
                        let p = [from[0] + (x - from[0]) * t, from[1] + (y - from[1]) * t];
                        p[0] > lo && p[0] < hi && p[1] > lo && p[1] < hi
                    });
                    crossing += usize::from(over);
                }
                at = Some([x, y]);
            }
            (crossing, retractions)
        };
        let plain = Settings::default();
        let combing = Settings {
            avoid_crossing_walls: true,
            ..Settings::default()
        };
        let (crossed, retracted) = over_the_hole(&slice(&tube, &plain).gcode);
        assert!(crossed > 0, "the test needs travels over the hole");
        let output = slice(&tube, &combing);
        let (crossed_now, retracted_now) = over_the_hole(&output.gcode);
        assert_eq!(crossed_now, 0);
        assert!(retracted_now < retracted, "{retracted_now} {retracted}");
        // Same material.
        assert!(
            (output.stats.filament_length_mm - slice(&tube, &plain).stats.filament_length_mm).abs()
                < 1e-6
        );
    }

    #[test]
    fn travels_between_pins_in_a_hole_leave_the_part_once() {
        // A 40 mm square tube with a 30 mm hole and nine pins standing in
        // it, in the middle of the bed.
        let mut mesh = Mesh::cuboid(40.0, 40.0, 2.0);
        let mut hole = Mesh::cuboid(30.0, 30.0, 2.0);
        hole.translate([5.0, 5.0, 0.0]);
        hole.flip();
        mesh.merge(&hole);
        let mut pins = Vec::new();
        for i in 0..3 {
            for j in 0..3 {
                let (x, y) = (10.0 + 10.0 * f64::from(i), 10.0 + 10.0 * f64::from(j));
                let mut pin = slicer_core::primitives::cylinder(2.5, 2.0, 32);
                pin.translate([x, y, 0.0]);
                mesh.merge(&pin);
                pins.push([90.0 + x, 90.0 + y]);
            }
        }
        // Whether a point lies on the part, a little inside its outline.
        let on_part = |p: Point| {
            let (x, y) = (p[0] - 90.0, p[1] - 90.0);
            let inner = (4.95..35.05).contains(&x) && (4.95..35.05).contains(&y);
            let tube = (0.05..39.95).contains(&x) && (0.05..39.95).contains(&y) && !inner;
            tube || pins.iter().any(|&c| distance(p, c) < 2.45)
        };
        // Travels within a layer that leave the part more than once on
        // their way, and retractions.
        let count = |gcode: &str| {
            let (mut crossing, mut retractions) = (0, 0);
            let mut at: Option<Point> = None;
            let mut left = 0;
            for line in gcode.lines() {
                if line.starts_with(";LAYER_CHANGE") {
                    at = None;
                }
                if line.starts_with("G1 E-") {
                    retractions += 1;
                }
                let (Some(x), Some(y)) = (word(line, 'X'), word(line, 'Y')) else {
                    continue;
                };
                if line.starts_with("G0") {
                    if let Some(from) = at {
                        let steps = (distance(from, [x, y]) / 0.02).ceil().max(1.0) as usize;
                        let mut on = on_part(from);
                        for k in 1..=steps {
                            let t = k as f64 / steps as f64;
                            let p = [from[0] + (x - from[0]) * t, from[1] + (y - from[1]) * t];
                            if on && !on_part(p) {
                                left += 1;
                            }
                            on = on_part(p);
                        }
                    }
                } else {
                    crossing += usize::from(left > 1);
                    left = 0;
                }
                at = Some([x, y]);
            }
            (crossing, retractions)
        };
        let plain = Settings {
            skirt_loops: 0,
            ..Settings::default()
        };
        let combing = Settings {
            avoid_crossing_walls: true,
            ..plain.clone()
        };
        let (crossed, retracted) = count(&slice(&mesh, &plain).gcode);
        assert!(crossed > 0, "the test needs travels over several gaps");
        let output = slice(&mesh, &combing);
        let (crossed_now, retracted_now) = count(&output.gcode);
        assert_eq!(crossed_now, 0);
        assert!(retracted_now < retracted, "{retracted_now} {retracted}");
        assert!(
            (output.stats.filament_length_mm - slice(&mesh, &plain).stats.filament_length_mm).abs()
                < 1e-6
        );
    }

    #[test]
    fn wiping_retracts_along_the_last_line() {
        let mesh = Mesh::cuboid(20.0, 20.0, 1.0);
        let plain = Settings::default();
        let wiping = Settings {
            wipe_distance: 2.0,
            ..plain.clone()
        };
        let (a, b) = (slice(&mesh, &plain), slice(&mesh, &wiping));
        assert!((a.stats.filament_length_mm - b.stats.filament_length_mm).abs() < 1e-6);
        // Every retraction moves the nozzle now, pulling back the whole
        // length on its way.
        let retractions = |gcode: &str| {
            let mut found = Vec::new();
            let mut current: Option<(bool, f64)> = None;
            for line in gcode.lines() {
                match (word(line, 'E'), word(line, 'X')) {
                    (Some(e), x) if e < 0.0 => {
                        let entry = current.get_or_insert((x.is_some(), 0.0));
                        entry.1 += e;
                    }
                    _ => found.extend(current.take()),
                }
            }
            found.extend(current);
            found
        };
        let without = retractions(&a.gcode);
        let with = retractions(&b.gcode);
        assert!(!without.is_empty() && without.iter().all(|&(moving, _)| !moving));
        assert!(with.iter().filter(|&&(moving, _)| moving).count() + 1 >= with.len());
        for (_, pulled) in with {
            assert!((pulled + plain.retraction_length).abs() < 1e-4, "{pulled}");
        }
        // A share pulled back in place before the wipe, the rest on its way.
        let first = Settings {
            retract_before_wipe: 75.0,
            ..wiping
        };
        let c = slice(&mesh, &first);
        assert!((a.stats.filament_length_mm - c.stats.filament_length_mm).abs() < 1e-6);
        let lines: Vec<&str> = c.gcode.lines().collect();
        let mut split = 0;
        for pair in lines.windows(2) {
            if let (Some(e), None) = (word(pair[0], 'E'), word(pair[0], 'X'))
                && e < 0.0
                && word(pair[1], 'X').is_some()
            {
                let rest = word(pair[1], 'E').unwrap();
                assert!((e + 0.75 * plain.retraction_length).abs() < 1e-4, "{e}");
                assert!(rest < 0.0 && rest > -0.25 * plain.retraction_length - 1e-4);
                split += 1;
            }
        }
        assert!(split > 0);
    }

    #[test]
    fn cube_gcode_is_well_formed() {
        let settings = Settings::default();
        let output = slice(&Mesh::cuboid(20.0, 20.0, 20.0), &settings);
        let mut e_sum = 0.0;
        let mut last_z = 0.0;
        for line in output.gcode.lines() {
            if line.starts_with("G0 ") || line.starts_with("G1 ") {
                assert!(!line.contains("NaN") && !line.contains("inf"), "{line}");
                for (axis, max) in [('X', settings.bed_size_x), ('Y', settings.bed_size_y)] {
                    if let Some(v) = word(line, axis) {
                        assert!((0.0..=max).contains(&v), "{line}");
                    }
                }
                if let Some(z) = word(line, 'Z') {
                    // The end G-code lifts the nozzle with a relative move.
                    assert!(z >= last_z || z == 10.0, "{line}");
                    last_z = z;
                }
                e_sum += word(line, 'E').unwrap_or(0.0);
            }
        }
        assert_eq!(output.stats.layers, 100);
        // Net extrusion in the file is the filament used minus the final retraction.
        let expected = output.stats.filament_length_mm - settings.retraction_length;
        assert!((e_sum - expected).abs() < 0.05, "{e_sum} vs {expected}");
        assert_eq!(output.gcode.matches(";LAYER_CHANGE").count(), 100);
        assert!(output.gcode.contains("M109 S215\n"));
        assert!(output.gcode.contains("M104 S210\n"));
        assert!(output.gcode.contains("M106 S255\n"));
        assert!(output.gcode.contains(";TYPE:Outer wall\n"));
        assert!(output.gcode.starts_with("; generated by spaghetti-slicer"));
    }

    #[test]
    fn bridges_get_their_own_fan_and_flow() {
        // A deck on two pillars.
        let mut mesh = Mesh::cuboid(5.0, 20.0, 5.0);
        let mut pillar = Mesh::cuboid(5.0, 20.0, 5.0);
        pillar.translate([25.0, 0.0, 0.0]);
        mesh.merge(&pillar);
        let mut deck = Mesh::cuboid(30.0, 20.0, 2.0);
        deck.translate([0.0, 0.0, 5.0]);
        mesh.merge(&deck);

        let mut settings = Settings::default();
        let toolpaths = slicer_fdm::generate(&mesh, &settings).unwrap();
        let plain = write_gcode(&toolpaths, &settings).unwrap();
        assert!(plain.gcode.contains(";TYPE:Bridge\n"));
        assert_eq!(plain.gcode.matches("M106").count(), 1);

        settings.fan_speed = 40.0;
        settings.bridge_fan_speed = 100.0;
        settings.bridge_flow = 0.8;
        let output = write_gcode(&toolpaths, &settings).unwrap();
        // Up for the bridge, back down after it.
        let up = output.gcode.find("M106 S255\n").unwrap();
        let bridge = output.gcode.find(";TYPE:Bridge\n").unwrap();
        let down = up + output.gcode[up..].find("M106 S102\n").unwrap();
        assert!(up < bridge && bridge < down);
        assert_eq!(output.gcode.matches("M106").count(), 3);
        assert!(output.stats.filament_length_mm < plain.stats.filament_length_mm - 1.0);
    }

    #[test]
    fn filament_matches_model_volume_for_solid_part() {
        let mut settings = Settings::default();
        settings.infill_density = 100.0;
        settings.skirt_loops = 0;
        settings.infill_overlap = 0.0;
        let output = slice(&Mesh::cuboid(20.0, 20.0, 10.0), &settings);
        let ratio = output.stats.filament_volume_cm3 / 4.0;
        assert!((ratio - 1.0).abs() < 0.03, "{ratio}");
        assert!((output.stats.filament_weight_g - 4.0 * 1.24 * ratio).abs() < 1e-9);
    }

    #[test]
    fn time_estimate_follows_acceleration_and_corners() {
        let go = |direction: Point, length, speed| Move {
            direction,
            axes: [direction[0], direction[1], 0.0, 0.0],
            length,
            speed,
            tool: 0,
            kind: None,
            accel: None,
            layer: 0,
            object: NO_OBJECT,
        };
        let machine = Machine::of(&Settings::default());
        let close = |a: f64, b: f64| (a - b).abs() < 1e-9;
        // 100 mm at 50 mm/s with 1000 mm/s²: 0.05 s and 1.25 mm for each
        // ramp, 97.5 mm of cruising.
        let straight = planned_time(&[go([1.0, 0.0], 100.0, 50.0)], &machine);
        assert!(close(straight, 0.05 + 0.05 + 97.5 / 50.0), "{straight}");
        // Too short to reach the speed: accelerate half way, then brake.
        let short = planned_time(&[go([1.0, 0.0], 1.0, 50.0)], &machine);
        assert!(close(short, 2.0 * (0.5_f64 / 500.0).sqrt()), "{short}");
        // Cutting a straight line in two changes nothing.
        let halves = [go([1.0, 0.0], 50.0, 50.0), go([1.0, 0.0], 50.0, 50.0)];
        assert!(close(planned_time(&halves, &machine), straight));
        // A right angle is taken at jerk / sqrt(2), which costs time; a
        // full stop costs more.
        let corner = [go([1.0, 0.0], 50.0, 50.0), go([0.0, 1.0], 50.0, 50.0)];
        let stop = [go([1.0, 0.0], 50.0, 50.0), go([-1.0, 0.0], 50.0, 50.0)];
        let (corner, stop) = (
            planned_time(&corner, &machine),
            planned_time(&stop, &machine),
        );
        let slow = 8.0 / 2.0_f64.sqrt();
        let expected = straight + 2.0 * (50.0 - slow) / 1000.0
            - 2.0 * (50.0 * 50.0 - slow * slow) / 2000.0 / 50.0;
        assert!(close(corner, expected), "{corner} {expected}");
        assert!(straight < corner && corner < stop);
        assert!(close(planned_time(&[], &machine), 0.0));

        // The estimate of a real slice is longer than distance over speed.
        let mut settings = Settings::default();
        let fast = slice(&Mesh::cuboid(20.0, 20.0, 2.0), &settings)
            .stats
            .print_time_s;
        settings.acceleration = 100.0;
        let slow = slice(&Mesh::cuboid(20.0, 20.0, 2.0), &settings)
            .stats
            .print_time_s;
        assert!(fast.is_finite() && slow > fast, "{fast} {slow}");
    }

    fn shift(axes: [f64; 4], length: f64, speed: f64, kind: Option<PathKind>) -> Move {
        Move {
            direction: [axes[0], axes[1]],
            axes,
            length,
            speed,
            tool: 0,
            kind,
            accel: None,
            layer: 0,
            object: NO_OBJECT,
        }
    }

    #[test]
    fn axis_limits_slow_moves_down() {
        let close = |a: f64, b: f64| (a - b).abs() < 1e-6;
        // Nearly without acceleration a move takes its length over its speed.
        let mut settings = Settings {
            acceleration: 1.0e9,
            ..Settings::default()
        };
        let up = [shift([0.0, 0.0, 1.0, 0.0], 10.0, 50.0, None)];
        assert!(close(planned_time(&up, &Machine::of(&settings)), 0.2));
        // A Z move limited by `max_speed_z` takes length / limit.
        settings.max_speed_z = 5.0;
        let machine = Machine::of(&settings);
        assert!(close(planned_time(&up, &machine), 2.0));
        // X and Y moves are not affected by the limit of Z.
        let across = [shift([0.6, 0.8, 0.0, 0.0], 10.0, 50.0, None)];
        assert!(close(planned_time(&across, &machine), 0.2));
        // The most limiting axis counts: 0.6 of the move along X at 10 mm/s
        // allows 16.7 mm/s.
        settings.max_speed_x = 10.0;
        settings.max_speed_y = 100.0;
        let machine = Machine::of(&settings);
        assert!(close(planned_time(&across, &machine), 10.0 / (10.0 / 0.6)));
        // A retraction is a move of the filament alone.
        settings.max_speed_e = 25.0;
        let retract = [shift([0.0, 0.0, 0.0, -1.0], 1.0, 35.0, None)];
        assert!(close(planned_time(&retract, &Machine::of(&settings)), 0.04));

        // Acceleration: 1 mm from rest to rest takes 2 * sqrt(1 / a).
        let settings = Settings::default();
        let along_x = [shift([1.0, 0.0, 0.0, 0.0], 1.0, 1000.0, None)];
        let along_y = [shift([0.0, 1.0, 0.0, 0.0], 1.0, 1000.0, None)];
        let ramp = |a: f64| 2.0 * (1.0 / a).sqrt();
        assert!(close(
            planned_time(&along_x, &Machine::of(&settings)),
            ramp(1000.0)
        ));
        let limited = Settings {
            max_accel_x: 100.0,
            ..settings.clone()
        };
        let machine = Machine::of(&limited);
        assert!(close(planned_time(&along_x, &machine), ramp(100.0)));
        assert!(close(planned_time(&along_y, &machine), ramp(1000.0)));
        // Half of the move along X accelerates twice as hard as X may.
        let diagonal = [shift([0.5, 0.75_f64.sqrt(), 0.0, 0.0], 1.0, 1000.0, None)];
        assert!(close(planned_time(&diagonal, &machine), ramp(200.0)));
        // Printing and travel have accelerations of their own.
        let split = Settings {
            max_accel_extruding: 250.0,
            max_accel_travel: 400.0,
            ..settings.clone()
        };
        let machine = Machine::of(&split);
        let print = [shift(
            [1.0, 0.0, 0.0, 0.05],
            1.0,
            1000.0,
            Some(PathKind::InnerWall),
        )];
        assert!(close(planned_time(&print, &machine), ramp(250.0)));
        assert!(close(planned_time(&along_x, &machine), ramp(400.0)));
    }

    #[test]
    fn klipper_takes_corners_at_the_square_corner_velocity() {
        let klipper = Settings {
            flavor: Flavor::Klipper,
            acceleration: 1000.0,
            square_corner_velocity: 5.0,
            ..Settings::default()
        };
        let machine = Machine::of(&klipper);
        let go = |x: f64, y: f64| shift([x, y, 0.0, 0.0], 10.0, 100.0, None);
        let close = |a: f64, b: f64| (a - b).abs() < 1e-9;
        // A 90° corner at the acceleration: the square corner velocity.
        let square = machine.corner(&go(1.0, 0.0), &go(0.0, 1.0), [1000.0; 2]);
        assert!(close(square, 5.0), "{square}");
        // Also at another acceleration of the printer.
        let fast = Settings {
            acceleration: 4000.0,
            ..klipper.clone()
        };
        let square = Machine::of(&fast).corner(&go(1.0, 0.0), &go(0.0, -1.0), [4000.0; 2]);
        assert!(close(square, 5.0), "{square}");
        // Wider corners are faster, sharper ones slower; straight on does not
        // slow down, turning back stops.
        let half = 0.5_f64.sqrt();
        let wide = machine.corner(&go(1.0, 0.0), &go(half, half), [1000.0; 2]);
        let sharp = machine.corner(&go(1.0, 0.0), &go(-half, half), [1000.0; 2]);
        assert!(wide > 5.0 && sharp < 5.0, "{wide} {sharp}");
        assert_eq!(
            machine.corner(&go(1.0, 0.0), &go(1.0, 0.0), [1000.0; 2]),
            f64::INFINITY
        );
        assert_eq!(
            machine.corner(&go(1.0, 0.0), &go(-1.0, 0.0), [1000.0; 2]),
            0.0
        );
        // 45° off straight on: sin(67.5°) in r = d * s / (1 - s).
        let d = 25.0 * (2.0_f64.sqrt() - 1.0) / 1000.0;
        let s = ((1.0 + half) / 2.0).sqrt();
        assert!(close(wide, (1000.0 * d * s / (1.0 - s)).sqrt()), "{wide}");
        // Marlin with junction deviation: v² = a * d / (sqrt(2) - 1) at 90°.
        let marlin = Settings {
            junction_deviation: 0.02,
            ..Settings::default()
        };
        let square = Machine::of(&marlin).corner(&go(1.0, 0.0), &go(0.0, 1.0), [1000.0; 2]);
        let expected = (1000.0 * 0.02 / (2.0_f64.sqrt() - 1.0)).sqrt();
        assert!(close(square, expected), "{square} {expected}");
        // A corner with the square corner velocity is slower than one with
        // a jerk of 8 mm/s (taken at 8 / sqrt(2) = 5.7 mm/s).
        let corner = [go(1.0, 0.0), go(0.0, 1.0)];
        let jerk = planned_time(&corner, &Machine::of(&Settings::default()));
        let no_cruise = Settings {
            minimum_cruise_ratio: 0.0,
            ..klipper.clone()
        };
        assert!(planned_time(&corner, &Machine::of(&no_cruise)) > jerk);
    }

    #[test]
    fn klipper_corners_follow_the_acceleration_of_the_moves() {
        let klipper = Settings {
            flavor: Flavor::Klipper,
            acceleration: 1000.0,
            square_corner_velocity: 5.0,
            ..Settings::default()
        };
        let machine = Machine::of(&klipper);
        let close = |a: f64, b: f64| (a - b).abs() < 1e-9;
        let wall = |x: f64, y: f64, accel: f64| Move {
            accel: Some(accel),
            ..shift([x, y, 0.0, 0.05], 10.0, 100.0, Some(PathKind::OuterWall))
        };
        let (along, across) = (wall(1.0, 0.0, 500.0), wall(0.0, 1.0, 500.0));
        let limits = [machine.limits(&along).1, machine.limits(&across).1];
        assert_eq!(limits, [500.0; 2]);
        // An outer wall at 500 mm/s² takes a 90° corner at the square corner
        // velocity, not at that of the printer's 1000 mm/s² scaled down to
        // 500 (5 * sqrt(0.5) = 3.5 mm/s).
        let square = machine.corner(&along, &across, limits);
        assert!(close(square, 5.0), "{square}");
        // Also where the acceleration changes at the corner.
        let faster = wall(0.0, 1.0, 3000.0);
        let square = machine.corner(&along, &faster, [500.0, 3000.0]);
        assert!(close(square, 5.0), "{square}");
        // A limit per axis that lowers a move's acceleration below the one
        // set slows the corner: v² shrinks with it.
        let slow_x = Machine::of(&Settings {
            max_accel_x: 250.0,
            ..klipper.clone()
        });
        let limits = [slow_x.limits(&along).1, slow_x.limits(&across).1];
        assert_eq!(limits, [250.0, 500.0]);
        let square = slow_x.corner(&along, &across, limits);
        assert!(close(square, 5.0 * 0.5_f64.sqrt()), "{square}");
        // So the outer wall takes less time than with one deviation for all
        // moves, that of the printer's acceleration (the estimate before;
        // Marlin's junction deviation still works that way).
        let moves = [along.clone(), across.clone(), along.clone()];
        let before = Machine {
            klipper: false,
            ..machine
        };
        assert!(planned_time(&moves, &machine) < planned_time(&moves, &before));
    }

    #[test]
    fn klipper_keeps_a_share_of_short_moves_for_cruising() {
        let close = |a: f64, b: f64| (a - b).abs() < 1e-9;
        let klipper = Settings {
            flavor: Flavor::Klipper,
            acceleration: 1000.0,
            minimum_cruise_ratio: 0.5,
            ..Settings::default()
        };
        // A standalone 1.5 mm move cruises for 0.75 mm, as Klipper's
        // documentation describes the ratio of 0.5: its top speed is what
        // it reaches at half the acceleration.
        let short = [shift([1.0, 0.0, 0.0, 0.0], 1.5, 100.0, None)];
        let peak = (500.0_f64 * 1.5).sqrt();
        let expected = 2.0 * peak / 1000.0 + 0.75 / peak;
        let time = planned_time(&short, &Machine::of(&klipper));
        assert!(close(time, expected), "{time} {expected}");
        // Without the ratio it accelerates and brakes at once.
        let off = Settings {
            minimum_cruise_ratio: 0.0,
            ..klipper.clone()
        };
        let time = planned_time(&short, &Machine::of(&off));
        assert!(close(time, 2.0 * (1.5_f64 / 1000.0).sqrt()), "{time}");
        // A long move reaches its speed anyway.
        let long = [shift([1.0, 0.0, 0.0, 0.0], 100.0, 50.0, None)];
        let a = planned_time(&long, &Machine::of(&klipper));
        let b = planned_time(&long, &Machine::of(&off));
        assert!(close(a, b), "{a} {b}");
    }

    #[test]
    fn tool_change_gcode_moves_and_dwells_take_time() {
        let mut settings = Settings::default();
        settings.extruder_count = 2;
        let plain = slice(&two_cubes(), &settings);
        let changes =
            plain.gcode.matches("\nT1\n").count() + plain.gcode.matches("\nT0\n").count() - 1;
        assert!(changes > 0);
        // Without tool change G-code only the travel to the next path counts.
        let back = plain.stats.time_toolchange_s;
        assert!(back > 0.0 && back < changes as f64, "{back}");
        // Each change: 5 mm up and down at 10 mm/s from rest to rest with
        // 1000 mm/s² (0.01 s for each ramp of 0.05 mm, 4.9 mm cruising) and
        // a dwell of half a second.
        settings.toolchange_gcode = "G91\nG1 Z5 F600\nG4 P500\nG1 Z-5\nG90".into();
        let output = slice(&two_cubes(), &settings);
        let stats = &output.stats;
        let each = 2.0 * (0.02 + 4.9 / 10.0) + 0.5;
        assert!(
            (stats.time_toolchange_s - back - changes as f64 * each).abs() < 1e-6,
            "{} {changes}",
            stats.time_toolchange_s
        );
        let layers: f64 = stats.times.iter().map(|(_, t)| t).sum();
        let total =
            layers + stats.time_start_end_s + stats.time_toolchange_s + stats.time_heating_s;
        assert!((stats.print_time_s - total).abs() < 1e-6);
        assert!(
            (stats.print_time_s - plain.stats.print_time_s - stats.time_toolchange_s + back).abs()
                < 1e-6
        );
        assert!(output.gcode.contains(&format!(
            "tool changes {:.0} s, heating",
            stats.time_toolchange_s
        )));
    }

    #[test]
    fn the_way_back_from_tool_change_gcode_takes_time() {
        let mut settings = Settings::default();
        settings.extruder_count = 2;
        // The feed rate of the travel back is written even where it is the
        // one the writer used last: the tool change G-code changed it.
        settings.retraction_speed = settings.travel_speed;
        settings.toolchange_gcode = "G1 X0 Y0 F6000".into();
        let output = slice(&two_cubes(), &settings);
        let lines: Vec<&str> = output.gcode.lines().collect();
        let mut changes = 0;
        for (at, line) in lines.iter().enumerate() {
            if *line == "G1 X0 Y0 F6000" {
                changes += 1;
                let next = lines[at + 2];
                assert!(next.starts_with("G0 X") && next.contains(" F"), "{next}");
            }
        }
        assert!(changes > 0);
        // The cubes lie at least 140 mm from the corner of the bed: every
        // change goes there at 100 mm/s and back at `travel_speed`.
        let least = 140.0 / 100.0 + 140.0 / settings.travel_speed;
        let time = output.stats.time_toolchange_s;
        assert!(time > changes as f64 * least, "{time} {changes}");
        assert!(time < changes as f64 * 2.0 * least, "{time} {changes}");
    }

    #[test]
    fn limits_in_the_start_gcode_hold_for_the_print() {
        let mesh = Mesh::cuboid(20.0, 20.0, 4.0);
        let layers = |settings: &Settings| -> f64 {
            let stats = slice(&mesh, settings).stats;
            stats.times.iter().map(|(_, t)| t).sum()
        };
        let with_start = |base: &Settings, gcode: &str| Settings {
            start_gcode: format!("{}\n{gcode}", base.start_gcode),
            ..base.clone()
        };
        let marlin = Settings::default();
        let plain = layers(&marlin);
        // Marlin: the start G-code sets the same limits as the settings.
        let start = with_start(
            &marlin,
            "M201 X400 Y500 E3000 ; per axis\nM203 X40 Y50 Z3\nM204 P300 T600\nM205 J0.03",
        );
        let same = Settings {
            max_accel_x: 400.0,
            max_accel_y: 500.0,
            max_accel_e: 3000.0,
            max_speed_x: 40.0,
            max_speed_y: 50.0,
            max_speed_z: 3.0,
            max_accel_extruding: 300.0,
            max_accel_travel: 600.0,
            junction_deviation: 0.03,
            ..marlin.clone()
        };
        let limited = layers(&start);
        assert!(limited > plain * 1.1, "{limited} {plain}");
        assert!((limited - layers(&same)).abs() < 1e-9);
        // `M204 S` sets both accelerations, `M205 X`/`Y` the jerk of each
        // axis.
        let start = with_start(&marlin, "M204 S300\nM205 X4 Y5");
        let same = Settings {
            acceleration: 300.0,
            jerk: 5.0,
            max_jerk_x: 4.0,
            ..marlin.clone()
        };
        assert!((layers(&start) - layers(&same)).abs() < 1e-9);
        // Klipper's command does nothing on Marlin.
        let start = with_start(&marlin, "SET_VELOCITY_LIMIT VELOCITY=5 ACCEL=50");
        assert_eq!(layers(&start), plain);

        // Klipper: `SET_VELOCITY_LIMIT` and `M204`, not Marlin's limits.
        let klipper = Settings {
            flavor: Flavor::Klipper,
            ..Settings::default()
        };
        let plain = layers(&klipper);
        let start = with_start(
            &klipper,
            "set_velocity_limit VELOCITY=40 ACCEL=300 SQUARE_CORNER_VELOCITY=2 MINIMUM_CRUISE_RATIO=0.2",
        );
        let same = Settings {
            max_speed_x: 40.0,
            max_speed_y: 40.0,
            acceleration: 300.0,
            square_corner_velocity: 2.0,
            minimum_cruise_ratio: 0.2,
            ..klipper.clone()
        };
        let limited = layers(&start);
        assert!(limited > plain * 1.1, "{limited} {plain}");
        assert!((limited - layers(&same)).abs() < 1e-9);
        let start = with_start(&klipper, "M204 P500 T300");
        let same = Settings {
            acceleration: 300.0,
            ..klipper.clone()
        };
        assert!((layers(&start) - layers(&same)).abs() < 1e-9);
        let start = with_start(&klipper, "M203 X5 Y5\nM201 X10\nM204 P5\nM205 J1");
        assert_eq!(layers(&start), plain);
    }

    #[test]
    fn without_limits_the_estimate_stays_the_same() {
        let mesh = Mesh::cuboid(20.0, 20.0, 4.0);
        let plain = slice(&mesh, &Settings::default());
        // Klipper's settings do not touch a Marlin printer, and limits far
        // above the speeds and accelerations used change nothing.
        let settings = Settings {
            square_corner_velocity: 20.0,
            minimum_cruise_ratio: 0.9,
            max_speed_x: 2000.0,
            max_speed_y: 2000.0,
            max_speed_z: 2000.0,
            max_speed_e: 2000.0,
            max_accel_x: 100_000.0,
            max_accel_y: 100_000.0,
            max_accel_z: 100_000.0,
            max_accel_e: 100_000.0,
            max_accel_extruding: 100_000.0,
            max_accel_travel: 100_000.0,
            ..Settings::default()
        };
        let same = slice(&mesh, &settings);
        assert_eq!(same.stats, plain.stats);
        assert_eq!(
            Machine::of(&Settings::default()).corners,
            Corners::Jerk([8.0; 2])
        );
        // A limit that holds back the layer changes makes it longer.
        let slow_z = Settings {
            max_speed_z: 1.0,
            ..Settings::default()
        };
        let slow = slice(&mesh, &slow_z).stats;
        assert!(slow.print_time_s > plain.stats.print_time_s + 1.0);
    }

    #[test]
    fn machine_limits_are_written_on_request() {
        let mesh = Mesh::cuboid(10.0, 10.0, 1.0);
        let mut settings = Settings::default();
        let plain = slice(&mesh, &settings);
        assert!(!plain.gcode.contains("M201") && !plain.gcode.contains("M204"));
        settings.emit_machine_limits = true;
        settings.max_speed_z = 5.0;
        settings.max_speed_e = 25.0;
        settings.max_accel_x = 500.0;
        settings.max_accel_extruding = 800.0;
        let gcode = slice(&mesh, &settings).gcode;
        let start = gcode.find("M140").unwrap();
        for line in [
            "M201 X500 ",
            "M203 Z5 E25 ",
            "M204 P800 T1000 ",
            "M205 X8 Y8 ",
        ] {
            let at = gcode.find(line).unwrap_or(usize::MAX);
            assert!(at < start, "{line}");
        }
        // The jerk of Z and E where set; the estimate reads it back alike.
        let jerky = Settings {
            max_jerk_z: 0.4,
            max_jerk_e: 5.0,
            ..settings.clone()
        };
        let written = slice(&mesh, &jerky);
        assert!(written.gcode.contains("\nM205 X8 Y8 Z0.4 E5 "));
        let read = Settings {
            start_gcode: format!("M205 Z0.4 E5\n{}", settings.start_gcode),
            ..settings.clone()
        };
        let (a, b) = (written.stats.print_time_s, slice(&mesh, &read).stats);
        assert!((a - b.print_time_s).abs() < 1e-6, "{a} {b:?}");
        assert!(a > slice(&mesh, &settings).stats.print_time_s);
        settings.junction_deviation = 0.02;
        assert!(slice(&mesh, &settings).gcode.contains("\nM205 J0.02 "));
        // Klipper gets what `SET_VELOCITY_LIMIT` can set: one speed limit
        // and one acceleration of the nozzle and its corners.
        settings.flavor = Flavor::Klipper;
        settings.max_speed_x = 300.0;
        settings.max_speed_y = 250.0;
        settings.max_accel_travel = 900.0;
        let gcode = slice(&mesh, &settings).gcode;
        assert!(!gcode.contains("M201") && !gcode.contains("M204"));
        let line = "SET_VELOCITY_LIMIT VELOCITY=250 ACCEL=800 SQUARE_CORNER_VELOCITY=5 \
                    MINIMUM_CRUISE_RATIO=0.5 ;";
        let at = gcode.find(line).unwrap_or(usize::MAX);
        assert!(at < gcode.find("M140").unwrap(), "{gcode}");
        // The estimate assumes the same printer, set or read.
        let start = Settings {
            start_gcode: format!("{line}\n{}", settings.start_gcode),
            emit_machine_limits: false,
            max_speed_x: 0.0,
            max_speed_y: 0.0,
            max_accel_travel: 0.0,
            max_accel_extruding: 0.0,
            ..settings.clone()
        };
        let set = slice(&mesh, &settings).stats;
        let read = slice(&mesh, &start).stats;
        assert!((set.print_time_s - read.print_time_s).abs() < 1e-6);
    }

    #[test]
    fn lines_of_their_own_width_extrude_in_proportion() {
        let mut settings = Settings::default();
        settings.retraction_length = 0.0;
        let mut toolpaths =
            slicer_fdm::generate(&Mesh::cuboid(10.0, 10.0, 1.0), &settings).unwrap();
        let full = write_gcode(&toolpaths, &settings).unwrap();
        for path in toolpaths.layers.iter_mut().flat_map(|l| &mut l.paths) {
            path.width = Some(settings.line_width / 4.0);
        }
        let quarter = write_gcode(&toolpaths, &settings).unwrap();
        let ratio = quarter.stats.filament_length_mm / full.stats.filament_length_mm;
        assert!((ratio - 0.25).abs() < 1e-3, "{ratio}");
    }

    #[test]
    fn thin_fin_extrudes_its_volume() {
        // 0.3 mm thick, narrower than a line: one line of its own width.
        let mut settings = Settings::default();
        settings.skirt_loops = 0;
        let output = slice(&Mesh::cuboid(20.0, 0.3, 5.0), &settings);
        let ratio = output.stats.filament_volume_cm3 * 1000.0 / (20.0 * 0.3 * 5.0);
        assert!((ratio - 1.0).abs() < 0.25, "{ratio}");
        assert!(output.gcode.contains(";TYPE:Outer wall\n"));
    }

    #[test]
    fn output_is_reproducible() {
        let settings = Settings::default();
        let mesh = Mesh::cuboid(12.0, 17.0, 3.0);
        assert_eq!(slice(&mesh, &settings).gcode, slice(&mesh, &settings).gcode);
    }

    #[test]
    fn absolute_extrusion_adds_up_to_the_same_filament() {
        let mesh = Mesh::cuboid(10.0, 10.0, 1.0);
        let relative = slice(&mesh, &Settings::default());
        let mut settings = Settings::default();
        settings.extrusion_mode = ExtrusionMode::Absolute;
        let absolute = slice(&mesh, &settings);
        assert!(relative.gcode.contains("\nM83\n") && !relative.gcode.contains("G92 E0"));
        assert!(absolute.gcode.contains("\nM82\n"));
        assert_eq!(
            absolute.gcode.matches("G92 E0").count(),
            absolute.stats.layers
        );
        assert_eq!(
            absolute.stats.filament_length_mm,
            relative.stats.filament_length_mm
        );

        // Replay both files: the filament pushed through must be the same.
        let pushed = |gcode: &str, absolute: bool| {
            let (mut total, mut last) = (0.0, 0.0);
            for line in gcode.lines() {
                if line == "G92 E0" {
                    last = 0.0;
                } else if let Some(e) = word(line, 'E').filter(|_| line.starts_with("G1")) {
                    total += if absolute { e - last } else { e };
                    last = e;
                }
            }
            total
        };
        let (a, r) = (
            pushed(&absolute.gcode, true),
            pushed(&relative.gcode, false),
        );
        assert!((a - r).abs() < 1e-3, "{a} {r}");
        // Within a layer the value never jumps back by more than a retraction.
        let mut last = 0.0;
        for line in absolute.gcode.lines() {
            if line == "G92 E0" {
                last = 0.0;
            } else if let Some(e) = word(line, 'E').filter(|_| line.starts_with("G1")) {
                assert!(e >= last - settings.retraction_length - 1e-9, "{line}");
                last = e;
            }
        }
    }

    #[test]
    fn retraction_can_be_disabled_and_z_hop_lifts() {
        let mesh = Mesh::cuboid(10.0, 10.0, 1.0);
        let mut settings = Settings::default();
        settings.retraction_length = 0.0;
        assert!(!slice(&mesh, &settings).gcode.contains("E-"));

        let mut settings = Settings::default();
        settings.z_hop = 0.4;
        let gcode = slice(&mesh, &settings).gcode;
        assert!(gcode.contains("G1 Z0.600"), "first layer hop missing");
    }

    #[test]
    fn z_hop_on_a_slope_or_a_spiral() {
        let mut settings = Settings::default();
        settings.z_hop = 0.4;
        let toolpaths = slicer_fdm::generate(&two_cubes(), &settings).unwrap();
        let gcode = |settings: &Settings| write_gcode(&toolpaths, settings).unwrap();
        let normal = gcode(&settings);
        let up = |l: &str| l.starts_with("G1 Z") && word(l, 'X').is_none();
        let hops = normal.gcode.lines().filter(|l| up(l)).count();
        // Up on the way: X, Y and Z in one move, 0.4 mm over 7.6 mm at 3°.
        settings.z_hop_type = ZHopType::Slope;
        let slope = gcode(&settings);
        let mut sloped = 0;
        let mut at = [0.0, 0.0];
        for line in slope.gcode.lines() {
            let (x, y, z) = (word(line, 'X'), word(line, 'Y'), word(line, 'Z'));
            if let (Some(x), Some(y), Some(_)) = (x, y, z)
                && line.starts_with("G1")
                && word(line, 'E').is_none()
            {
                let along = distance(at, [x, y]);
                assert!(along <= 0.4 / 3f64.to_radians().tan() + 1e-3, "{line}");
                sloped += 1;
            }
            if let (Some(x), Some(y)) = (x, y) {
                at = [x, y];
            }
        }
        assert!(sloped > 10, "{sloped}");
        assert!(slope.gcode.lines().filter(|l| up(l)).count() < hops / 2 + 30);
        assert!(slope.stats.print_time_s > 0.0);
        // Up on a circle of 7.6 / 2π mm.
        settings.z_hop_type = ZHopType::Spiral;
        let spiral = gcode(&settings);
        let turns: Vec<&str> = spiral
            .gcode
            .lines()
            .filter(|l| l.starts_with("G2 Z"))
            .collect();
        assert!(turns.len() > 10, "{}", turns.len());
        let radius = word(turns[0], 'I')
            .unwrap()
            .hypot(word(turns[0], 'J').unwrap());
        assert!((radius - 0.4 / 3f64.to_radians().tan() / (2.0 * PI)).abs() < 2e-3);
        // Filament stays the same.
        for other in [&slope, &spiral] {
            assert!(
                (other.stats.filament_length_mm - normal.stats.filament_length_mm).abs() < 1e-6
            );
        }
    }

    #[test]
    fn retraction_on_layer_change_lift_range_and_wipe_speed() {
        let mut settings = Settings::default();
        settings.z_hop = 0.4;
        settings.z_hop_above = 1.0;
        settings.z_hop_below = 2.0;
        let gcode = slice(&two_cubes(), &settings).gcode;
        let layers: Vec<&str> = gcode.split(";LAYER_CHANGE").skip(1).collect();
        let z_of = |layer: &str| layer[4..9].parse::<f64>().unwrap();
        for layer in &layers {
            let z = z_of(layer);
            let lifted = (layer.lines())
                .filter(|l| l.starts_with("G1 Z"))
                .any(|l| (word(l, 'Z').unwrap() - (z + 0.4)).abs() < 1e-6);
            assert_eq!(lifted, (1.0..=2.0).contains(&z), "{z}");
        }

        // The last move before going up to a layer pulls the filament back.
        let retracted_before_each_layer = |gcode: &str| {
            let lines: Vec<&str> = gcode.lines().collect();
            let starts = (0..lines.len()).filter(|&i| lines[i] == ";LAYER_CHANGE");
            starts.skip(1).all(|start| {
                let up = (start..lines.len())
                    .find(|&i| lines[i].starts_with("G1 Z"))
                    .unwrap();
                let moves = lines[..up].iter().rev();
                let last = moves.filter(|l| l.starts_with("G0") || l.starts_with("G1"));
                last.take(1).any(|l| l.contains(" E-"))
            })
        };
        let mut settings = Settings::default();
        assert!(!retracted_before_each_layer(
            &slice(&two_cubes(), &settings).gcode
        ));
        settings.retract_on_layer_change = true;
        assert!(retracted_before_each_layer(
            &slice(&two_cubes(), &settings).gcode
        ));

        settings.wipe_distance = 1.0;
        settings.wipe_speed = 20.0;
        let gcode = slice(&two_cubes(), &settings).gcode;
        let wipes: Vec<&str> = (gcode.lines())
            .filter(|l| l.starts_with("G1 X") && l.contains(" E-"))
            .collect();
        assert!(!wipes.is_empty());
        // The feed rate is only written where it changes.
        let feeds = wipes.iter().filter_map(|l| word(l, 'F'));
        assert!(feeds.clone().count() > 0 && feeds.into_iter().all(|f| f == 1200.0));
    }

    /// Two 10 x 10 x 5 mm cubes 10 mm apart, the second one on extruder 2.
    #[test]
    fn start_and_end_gcode_take_their_time() {
        let mut settings = Settings::default();
        settings.start_gcode = String::new();
        settings.end_gcode = String::new();
        let mesh = Mesh::cuboid(10.0, 10.0, 2.0);
        let output = slice(&mesh, &settings);
        let bare = output.stats;
        // The first move up to the layer and the first travel go from the
        // origin, where the empty start G-code leaves the nozzle, at
        // `travel_speed`.
        let first = output
            .gcode
            .lines()
            .find(|l| l.starts_with("G0 X"))
            .unwrap();
        let (x, y) = (word(first, 'X').unwrap(), word(first, 'Y').unwrap());
        let z = settings.first_layer_height;
        let speed = settings.travel_speed;
        let lead = bare.time_start_end_s;
        let at_once = (z + x.hypot(y)) / speed;
        let ramps = 2.0 * speed / settings.acceleration;
        assert!(lead > at_once && lead < at_once + ramps, "{lead}");
        let mut sudden = settings.clone();
        sudden.acceleration = 1.0e9;
        let lead_sudden = slice(&mesh, &sudden).stats.time_start_end_s;
        assert!((lead_sudden - at_once).abs() < 1e-3, "{lead_sudden}");
        // 100 mm at 10 mm/s, speeding up and slowing down at 1000 mm/s²,
        // and two seconds of waiting; the first travel now starts at X100.
        settings.start_gcode = "G1 X100 F600\nG4 P2000".into();
        let with = slice(&mesh, &settings).stats;
        let expected = 10.01 + 2.0;
        let lead = with.time_start_end_s - expected;
        let at_once = (z + (x - 100.0).hypot(y)) / speed;
        assert!(lead > at_once && lead < at_once + ramps, "{lead}");
        let layers = |s: &Stats| s.print_time_s - s.time_start_end_s;
        assert!((layers(&with) - layers(&bare)).abs() < 1e-9);
        assert_eq!(with.times, bare.times);
        // The end G-code starts where the print ended: up 10 mm at 10 mm/s.
        settings.start_gcode = String::new();
        settings.end_gcode = "G91\nG1 Z10 F600\nG28 X".into();
        let end = slice(&mesh, &settings).stats;
        let expected = 1.01 + settings.homing_time;
        assert!((end.time_start_end_s - bare.time_start_end_s - expected).abs() < 1e-9);
        // The default start and end G-code home once and lift the nozzle;
        // homing leaves the nozzle at the origin as well.
        let output = slice(&mesh, &Settings::default());
        let defaults = &output.stats;
        let lead = defaults.time_start_end_s - 11.01;
        assert!((lead - bare.time_start_end_s).abs() < 1e-9, "{lead}");
        assert_eq!(defaults.time_heating_s, 0.0);
        assert!(output.gcode.contains(&format!(
            "\n; estimated printing time [s]: {:.0} (with acceleration; of that start and end G-code {:.0} s, heating 0 s)\n",
            defaults.print_time_s, defaults.time_start_end_s
        )));
    }

    #[test]
    fn heating_counts_when_it_is_waited_for() {
        let mesh = Mesh::cuboid(10.0, 10.0, 2.0);
        let mut settings = Settings::default();
        settings.start_gcode = "M190 S60".into();
        // Without heat rates heating is left out.
        assert_eq!(slice(&mesh, &settings).stats.time_heating_s, 0.0);
        // From 25 to 60 °C at 1 °C/s.
        settings.bed_heat_rate = 1.0;
        let stats = slice(&mesh, &settings).stats;
        assert!((stats.time_heating_s - 35.0).abs() < 1e-9);
        let layers: f64 = stats.times.iter().map(|(_, t)| t).sum();
        let total = layers + stats.time_start_end_s + stats.time_heating_s;
        assert!((stats.print_time_s - total).abs() < 1e-9);
        // The second layer sets the nozzle cooler without waiting.
        settings.nozzle_heat_rate = 1.0;
        settings.start_gcode = "M109 S{nozzle_temp_first_layer}".into();
        let output = slice(&mesh, &settings);
        assert!(output.gcode.contains("\nM104 S210\n"));
        assert!((output.stats.time_heating_s - 190.0).abs() < 1e-9);

        // A tool change waits for the next nozzle to heat: the first time
        // from cold, later it is still warm.
        let mut settings = Settings::default();
        settings.extruder_count = 2;
        settings.nozzle_heat_rate = 1.0;
        settings.start_gcode = "M109 S200".into();
        settings.toolchange_gcode = "M109 T{next_extruder} S200".into();
        let stats = slice(&two_cubes(), &settings).stats;
        assert!(
            (stats.time_heating_s - 350.0).abs() < 1e-9,
            "{}",
            stats.time_heating_s
        );
        // Without waiting it takes no time.
        settings.toolchange_gcode = "M104 T{next_extruder} S200".into();
        let stats = slice(&two_cubes(), &settings).stats;
        assert!((stats.time_heating_s - 175.0).abs() < 1e-9);
    }

    #[test]
    fn layers_list_the_extruders_they_use() {
        let run = |filaments: &[u32], first, last| slicer_formats::LayerFilaments {
            filaments: filaments.to_vec(),
            first,
            last,
        };
        // One extruder: all layers with the first, as before.
        let one = slice(&two_cubes(), &Settings::default()).stats;
        assert_eq!(one.layer_filaments, [run(&[0], 0, 24)]);
        // The second cube is lower: above it only the first extruder prints.
        let mut settings = Settings::default();
        settings.extruder_count = 2;
        settings.skirt_loops = 0;
        settings.prime_tower_width = 0.0;
        let mut mesh = Mesh::cuboid(10.0, 10.0, 5.0);
        let mut other = Mesh::cuboid(10.0, 10.0, 3.0);
        other.translate([20.0, 0.0, 0.0]);
        other.set_extruder(0, 1);
        mesh.merge(&other);
        let stats = slice(&mesh, &settings).stats;
        assert_eq!(
            stats.layer_filaments,
            [run(&[0, 1], 0, 14), run(&[0], 15, 24)]
        );
    }

    fn two_cubes() -> Mesh {
        let mut mesh = Mesh::cuboid(10.0, 10.0, 5.0);
        let mut other = Mesh::cuboid(10.0, 10.0, 5.0);
        other.translate([20.0, 0.0, 0.0]);
        other.set_extruder(0, 1);
        mesh.merge(&other);
        mesh
    }

    #[test]
    fn ooze_prevention_cools_the_extruder_that_waits() {
        let mut settings = Settings::default();
        settings.extruder_count = 2;
        settings.skirt_loops = 0;
        settings.prime_tower_width = 0.0;
        settings.nozzle_temp_first_layer = 215.0;
        settings.nozzle_temp = 210.0;
        settings.ooze_prevention = true;
        settings.nozzle_heat_rate = 2.0;
        // One nozzle for all filaments: nothing to put away.
        let single = slice(&two_cubes(), &settings);
        assert!(!single.gcode.contains("M104 T"));

        settings.single_extruder_multi_material = false;
        let output = slice(&two_cubes(), &settings);
        let gcode = &output.gcode;
        let at = |text: &str| gcode.find(text).unwrap_or_else(|| panic!("no {text}"));
        assert!(at("M104 T0 S210\n") < at("\nT1\n"));
        assert!(at("\nT1\n") < at("M109 T1 S215\n"));
        // Later layers print and wait colder.
        assert!(gcode.contains("M104 T1 S205\n"));
        assert!(gcode.contains("M109 T0 S210\n"));
        // Off once each, after the last use; the extruder that ends the
        // print is left to the end G-code.
        assert_eq!(gcode.matches("M104 T0 S0\n").count(), 1);
        assert!(!gcode.contains("M104 T1 S0\n"));
        assert!(at("M104 T0 S0\n") > gcode.rfind("M109 T0 ").unwrap_or(0));
        assert!(output.stats.time_heating_s > single.stats.time_heating_s);

        // Without a difference in temperature only the last use is left.
        settings.standby_temperature_delta = 0.0;
        let gcode = slice(&two_cubes(), &settings).gcode;
        assert_eq!(gcode.matches("M104 T").count(), 1);
        assert!(!gcode.contains("M109 T"));
    }

    #[test]
    fn two_extruders_change_tools_once_per_layer() {
        let mut settings = Settings::default();
        settings.extruder_count = 2;
        settings.toolchange_gcode = "; change {previous_extruder} to {next_extruder}".into();
        // Solid cubes without skirt and tower, so the filament of every
        // extruder is the volume of its cube.
        settings.infill_density = 100.0;
        settings.infill_overlap = 0.0;
        settings.skirt_loops = 0;
        settings.prime_tower_width = 0.0;
        let output = slice(&two_cubes(), &settings);
        let lines: Vec<&str> = output.gcode.lines().collect();
        let changes: Vec<(usize, &str)> = (lines.iter().enumerate())
            .filter(|(_, l)| l.starts_with('T'))
            .map(|(i, l)| (i, *l))
            .collect();
        // T0 to start with, then one change on each of the 25 layers.
        assert_eq!(changes.len(), 26);
        for (k, &(at, tool)) in changes.iter().enumerate() {
            assert_eq!(tool, if k % 2 == 0 { "T0" } else { "T1" });
            if k > 0 {
                let previous = if k % 2 == 0 { 1 } else { 0 };
                let block = format!("; change {previous} to {}", 1 - previous);
                assert_eq!(lines[at - 1], block);
                // Retracted before, travel to the next path after, then
                // back to the layer.
                assert!(lines[at - 2].starts_with("G1 E-0.8"), "{}", lines[at - 2]);
                assert!(lines[at + 1].starts_with("G0 X"), "{}", lines[at + 1]);
                assert!(lines[at + 2].starts_with("G1 Z"), "{}", lines[at + 2]);
            }
        }
        // Every layer holds exactly one change; the first one also selects
        // the first extruder.
        let layers: Vec<&str> = output.gcode.split(";LAYER_CHANGE").skip(1).collect();
        assert_eq!(layers.len(), 25);
        assert_eq!(layers[0].matches("\nT").count(), 2);
        assert!(layers[1..].iter().all(|l| l.matches("\nT").count() == 1));

        // Filament and time per extruder.
        let [first, second] = output.stats.extruders.as_slice() else {
            panic!("{:?}", output.stats.extruders)
        };
        assert_eq!((first.extruder, second.extruder), (0, 1));
        for e in [first, second] {
            let ratio = e.filament_volume_cm3 / 0.5;
            assert!((ratio - 1.0).abs() < 0.03, "T{}: {ratio}", e.extruder);
        }
        let sum = first.filament_length_mm + second.filament_length_mm;
        assert!((sum - output.stats.filament_length_mm).abs() < 1e-6);
        let time = first.print_time_s + second.print_time_s;
        let stats = &output.stats;
        let layers = stats.print_time_s
            - stats.time_start_end_s
            - stats.time_heating_s
            - stats.time_toolchange_s;
        assert!((time - layers).abs() < 1e-6);
        assert!(output.gcode.contains("\n; extruder T1: filament "));

        // The prime tower adds its volume on every layer, shared by both.
        settings.prime_tower_width = 15.0;
        let tower = slice(&two_cubes(), &settings);
        let added = tower.stats.filament_volume_cm3 - output.stats.filament_volume_cm3;
        let expected = 15.0 * 15.0 * 5.0 / 1000.0;
        assert!((added / expected - 1.0).abs() < 0.1, "{added} {expected}");
        assert!(tower.gcode.contains(";TYPE:Prime tower\n"));
        for e in &tower.stats.extruders {
            assert!(e.filament_volume_cm3 > 0.5 + 0.3 * expected, "{e:?}");
        }
    }

    #[test]
    fn tool_changes_purge_their_flush_volumes_into_the_tower() {
        let mut settings = Settings::default();
        settings.extruder_count = 2;
        // Without a skirt, which goes around the tower and would differ.
        settings.skirt_loops = 0;
        settings.prime_tower_width = 40.0;
        settings.prime_tower_x = 160.0;
        settings.prime_tower_y = 160.0;
        let solid = slice(&two_cubes(), &settings);
        settings.set("flush_volumes", "0,50;200,0").unwrap();
        let output = slice(&two_cubes(), &settings);
        settings.prime_tower_width = 0.0;
        let plain = slice(&two_cubes(), &settings);
        // Layer by layer: from extruder 0 to 1 on even layers, back on odd
        // ones, the tower gets the volume of that change.
        let area = PI * (settings.filament_diameter / 2.0).powi(2);
        let layers: Vec<&str> = output.gcode.split(";LAYER_CHANGE").skip(1).collect();
        assert_eq!(layers.len(), 25);
        for (index, layer) in layers.iter().enumerate() {
            let volume: f64 = (extrusions(layer).iter())
                .filter(|(kind, ..)| kind == "Prime tower")
                .map(|(_, _, e)| e * area)
                .sum();
            let wanted = if index % 2 == 0 { 50.0 } else { 200.0 };
            assert!(
                (volume / wanted - 1.0).abs() < 0.05,
                "layer {index}: {volume}"
            );
        }
        // The statistics count the purges with their extruders and on
        // their own: 13 changes of 50 mm³, 12 of 200 mm³.
        let stats = &output.stats;
        let expected = (13.0 * 50.0 + 12.0 * 200.0) / 1000.0;
        assert!(
            (stats.flush_volume_cm3 / expected - 1.0).abs() < 0.05,
            "{stats:?}"
        );
        let weight = stats.flush_volume_cm3 * settings.filament_density;
        assert!((stats.flush_weight_g - weight).abs() < 1e-9);
        let cubes = solid.stats.filament_volume_cm3 - solid.stats.flush_volume_cm3;
        let total = stats.filament_volume_cm3 - stats.flush_volume_cm3;
        assert!((total - cubes).abs() < 1e-6, "{total} {cubes}");
        assert!((total - plain.stats.filament_volume_cm3).abs() < 1e-6);
        let volumes = |output: &Output| -> Vec<f64> {
            (output.stats.extruders.iter())
                .map(|e| e.filament_volume_cm3)
                .collect()
        };
        let (with, without) = (volumes(&output), volumes(&plain));
        // Extruder 1 purges 13 × 50 mm³, extruder 0 12 × 200 mm³.
        let (one, zero) = (with[1] - without[1], with[0] - without[0]);
        assert!((one / 0.65 - 1.0).abs() < 0.08, "{one}");
        assert!((zero / 2.4 - 1.0).abs() < 0.08, "{zero}");
        assert!(stats.print_time_s > plain.stats.print_time_s);

        // Without a tower nothing is purged, and JSON leaves it out.
        assert!(is_zero(&plain.stats.flush_volume_cm3));
        assert!(is_zero(&plain.stats.flush_weight_g));
    }

    #[test]
    fn purges_come_from_the_colours_only_with_the_switch() {
        let mut settings = Settings::default();
        settings.extruder_count = 2;
        settings.prime_tower_width = 40.0;
        settings.prime_tower_x = 160.0;
        settings.prime_tower_y = 160.0;
        let before = slice(&two_cubes(), &settings);
        // Colours alone change nothing but the settings list at the end.
        settings.set("filament_colours", "#101010,#F0F0F0").unwrap();
        let coloured = slice(&two_cubes(), &settings);
        let body = |output: &Output| output.gcode.split("; settings\n").next().map(str::to_owned);
        assert_eq!(body(&coloured), body(&before));
        assert_eq!(coloured.stats, before.stats);
        // With the switch, the changes purge what the colours ask for: dark
        // to light more than back.
        settings.set("flush_from_colours", "true").unwrap();
        let derived = slice(&two_cubes(), &settings);
        let matrix = settings.flush_matrix().unwrap();
        let mut table = settings.clone();
        table.flush_from_colours = false;
        table
            .set(
                "flush_volumes",
                &format!("0,{};{},0", matrix[0][1], matrix[1][0]),
            )
            .unwrap();
        assert_eq!(derived.stats, slice(&two_cubes(), &table).stats);
        assert!(matrix[0][1] > matrix[1][0]);
        assert!(derived.stats.flush_volume_cm3 > 0.0);
    }

    #[test]
    fn filaments_carry_their_colours_and_use() {
        let mut settings = Settings::default();
        settings.extruder_count = 2;
        settings.prime_tower_width = 0.0;
        settings
            .set_all([
                ("filament_colours", "#FF8000,#202020"),
                ("filament_type", "PLA,PETG"),
            ])
            .unwrap();
        let output = slice(&two_cubes(), &settings);
        let list = filaments(&output.stats, &settings);
        assert_eq!(list.len(), 2);
        assert_eq!(
            (list[0].id, list[0].kind.as_str(), list[0].colour.as_str()),
            (1, "PLA", "#FF8000")
        );
        assert_eq!(
            (list[1].id, list[1].kind.as_str(), list[1].colour.as_str()),
            (2, "PETG", "#202020")
        );
        let e = &output.stats.extruders[1];
        assert_eq!(list[1].used_m, e.filament_length_mm / 1000.0);
        assert_eq!(list[1].used_g, e.filament_weight_g);
        // Several extruders without colours: those of the pictures.
        let mut two = settings.clone();
        two.filament_colours = String::new();
        let list = filaments(&output.stats, &two);
        assert_eq!(list[1].colour, "#2F7FD0");
        // One extruder without settings: the white PLA of before.
        let plain = slice(&two_cubes(), &Settings::default());
        let list = filaments(&plain.stats, &Settings::default());
        assert_eq!(list.len(), 1);
        assert_eq!(
            (list[0].id, list[0].kind.as_str(), list[0].colour.as_str()),
            (1, "PLA", "#FFFFFF")
        );
        assert_eq!(list[0].used_m, plain.stats.filament_length_mm / 1000.0);
    }

    #[test]
    fn one_extruder_ignores_the_extruders_of_the_model() {
        let settings = Settings::default();
        let mut plain = two_cubes();
        plain.extruders.clear();
        let output = slice(&two_cubes(), &settings);
        assert_eq!(output.gcode, slice(&plain, &settings).gcode);
        assert!(!output.gcode.lines().any(|l| l.starts_with('T')));
        assert!(output.stats.extruders.is_empty());
    }

    #[test]
    fn settings_files_flush_into_the_chute_with_flush_length() {
        let mut settings = Settings::default();
        settings.extruder_count = 2;
        settings.skirt_loops = 0;
        settings.prime_tower_width = 40.0;
        settings.prime_tower_x = 160.0;
        settings.prime_tower_y = 160.0;
        settings.set("flush_volumes", "0,50;200,0").unwrap();
        settings.flush_multiplier = 1.5;
        settings.toolchange_gcode =
            "; flush {flush_length} = {flush_length_1} + {flush_length_2} + {flush_length_3} + {flush_length_4}"
                .into();
        let output = slice(&two_cubes(), &settings);
        let area = PI * (settings.filament_diameter / 2.0).powi(2);
        let flushes: Vec<Vec<f64>> = (output.gcode.lines())
            .filter_map(|line| line.strip_prefix("; flush "))
            .map(|line| {
                (line.split(['=', '+']))
                    .map(|n| n.trim().parse().unwrap())
                    .collect()
            })
            .collect();
        assert_eq!(flushes.len(), 25, "one per change: 13 of 50 mm³, 12 of 200");
        for (index, flush) in flushes.iter().enumerate() {
            // 0 to 1 first: 50 mm³, then 200 mm³, both times 1.5.
            let volume = if index % 2 == 0 { 75.0 } else { 300.0 };
            assert!((flush[0] * area - volume).abs() < 0.01, "{flush:?}");
            // Parts of about 135 mm³: one for 75, two for 300.
            let parts = if index % 2 == 0 { 1 } else { 2 };
            assert_eq!(flush[1..].iter().filter(|&&p| p > 0.0).count(), parts);
            assert!((flush[1..].iter().sum::<f64>() - flush[0]).abs() < 0.01);
        }
        // The tower only primes: prime_volume, not the flush volumes.
        let layers: Vec<&str> = output.gcode.split(";LAYER_CHANGE").skip(1).collect();
        for (index, layer) in layers.iter().enumerate().skip(1).take(20) {
            let volume: f64 = (extrusions(layer).iter())
                .filter(|(kind, ..)| kind == "Prime tower")
                .map(|(_, _, e)| e * area)
                .sum();
            assert!(
                volume < 2.0 * settings.prime_volume,
                "layer {index}: {volume}"
            );
        }
    }

    #[test]
    fn tool_changes_restart_absolute_extrusion_and_check_placeholders() {
        let mut settings = Settings::default();
        settings.extruder_count = 2;
        settings.extrusion_mode = ExtrusionMode::Absolute;
        let toolpaths = slicer_fdm::generate(&two_cubes(), &settings).unwrap();
        let gcode = write_gcode(&toolpaths, &settings).unwrap().gcode;
        assert!(gcode.contains("\nT1\nG92 E0\n"));
        assert!(gcode.contains("\nT0\nG92 E0\n"));

        // Mistakes show up even where no tool changes.
        settings.toolchange_gcode = "M117 {next_extruder}\nM117 {next_extrudr}".into();
        let one = slicer_fdm::generate(&Mesh::cuboid(5.0, 5.0, 1.0), &settings).unwrap();
        assert_eq!(
            write_gcode(&one, &settings).unwrap_err().to_string(),
            "toolchange_gcode, line 2: unknown placeholder '{next_extrudr}'"
        );
    }

    #[test]
    fn layer_gcode_and_pauses() {
        let mut settings = Settings::default();
        settings.before_layer_change_gcode = "; before {layer_num}".into();
        settings.layer_change_gcode =
            "M73 L{layer_num+1}\n; at {layer_z} of {total_layer_count}".into();
        settings.timelapse_gcode = "TIMELAPSE_TAKE_FRAME".into();
        settings.pause_heights = "1, 0.5".into();
        let gcode = slice(&two_cubes(), &settings).gcode;
        let layers: Vec<&str> = gcode.split(";LAYER_CHANGE").skip(1).collect();
        let count = layers.len();
        assert!(layers[0].starts_with(&format!(
            "\n;Z:0.200\n;HEIGHT:0.200\n; before 0\nM73 L1\n; at 0.200 of {count}\nTIMELAPSE_TAKE_FRAME\n"
        )), "{}", layers[0]);
        assert!(layers[1].contains("M73 L2\n"));
        // One pause before the layer reaching each height, Marlin's own.
        let paused: Vec<usize> = (0..count)
            .filter(|&i| layers[i].contains("M601\n"))
            .collect();
        let top = |i: usize| layers[i][4..9].parse::<f64>().unwrap();
        assert_eq!(paused.len(), 2, "{paused:?}");
        assert!(top(paused[0]) >= 0.5 && top(paused[0] - 1) < 0.5);
        assert!(top(paused[1]) >= 1.0 && top(paused[1] - 1) < 1.0);
        settings.pause_gcode = "M400 U1 ; at {layer_z}".into();
        let gcode = slice(&two_cubes(), &settings).gcode;
        assert_eq!(gcode.matches("M400 U1 ; at ").count(), 2);
        settings.colour_change_heights = "2".into();
        let gcode = slice(&two_cubes(), &settings).gcode;
        let layers: Vec<&str> = gcode.split(";LAYER_CHANGE").skip(1).collect();
        let changed: Vec<usize> = (0..count)
            .filter(|&i| layers[i].contains("M600\n"))
            .collect();
        assert_eq!(changed.len(), 1);
        assert!(top(changed[0]) >= 2.0 && top(changed[0] - 1) < 2.0);
        settings.pause_heights = "1, high".into();
        assert!(settings.validate().is_err());
    }

    #[test]
    fn file_start_gcode_comes_first_with_time_and_filament() {
        let mut settings = Settings::default();
        settings.file_start_gcode =
            "; time {print_time_total_sec} = {print_time_day}d{print_time_hour}h{print_time_minute}m{print_time_sec}s\n; filament {used_filament_length}".into();
        let output = slice(&two_cubes(), &settings);
        let mut lines = output.gcode.lines();
        let total = output.stats.print_time_s.round() as u64;
        let (h, m, s) = (total / 3600, total / 60 % 60, total % 60);
        assert_eq!(
            lines.next().unwrap(),
            format!("; time {total} = 0d{h}h{m}m{s}s")
        );
        let filament = format!("; filament {:.2}", output.stats.filament_length_mm);
        assert_eq!(lines.next().unwrap(), filament);
        assert!(lines.next().unwrap().starts_with("; generated by"));
    }

    #[test]
    fn output_file_names_follow_the_format() {
        let mut settings = Settings::default();
        let output = slice(&two_cubes(), &settings);
        let name = |settings: &Settings| output_filename(settings, "benchy", &output.stats);
        assert_eq!(name(&settings).unwrap(), "benchy.gcode");
        settings.filename_format =
            "{input_filename_base}_{print_time}_{nozzle_diameter}/x.gcode.3mf".into();
        let total = output.stats.print_time_s.round() as u64;
        let time = format!("{}h{:02}m{:02}s", total / 3600, total / 60 % 60, total % 60);
        assert_eq!(
            name(&settings).unwrap(),
            format!("benchy_{time}_0.4_x.gcode.3mf")
        );
        settings.filename_format = "{input_filename}.gcode".into();
        assert!(name(&settings).is_err());
    }

    #[test]
    fn filament_and_extrusion_role_gcode() {
        let mut settings = Settings::default();
        settings.extruder_count = 2;
        settings.filament_start_gcode = "; start filament {extruder}".into();
        settings.filament_end_gcode = "; end filament {extruder}".into();
        settings.change_extrusion_role_gcode = "; role {extrusion_role}".into();
        let toolpaths = slicer_fdm::generate(&two_cubes(), &settings).unwrap();
        let gcode = write_gcode(&toolpaths, &settings).unwrap().gcode;
        let lines: Vec<&str> = gcode.lines().collect();
        // Every role comment is followed by the role G-code.
        let types = lines.iter().filter(|l| l.starts_with(";TYPE:")).count();
        assert!(types > 10);
        for (i, line) in lines.iter().enumerate() {
            if let Some(role) = line.strip_prefix(";TYPE:") {
                assert_eq!(lines[i + 1], format!("; role {role}"));
            }
        }
        // The filament starts after the start G-code and every change,
        // and ends before every change and before the end G-code.
        let marks: Vec<&str> = (lines.iter().copied())
            .filter(|l| l.starts_with("; start filament") || l.starts_with("; end filament"))
            .collect();
        assert_eq!(
            marks[..3],
            [
                "; start filament 0",
                "; end filament 0",
                "; start filament 1"
            ]
        );
        assert_eq!(marks.len() % 2, 0);
        assert!(
            marks
                .chunks(2)
                .all(|pair| pair[0].replace("start", "end") == pair[1])
        );
        let end = gcode
            .rfind(settings.end_gcode.lines().next().unwrap())
            .unwrap();
        assert!(gcode.rfind("; end filament").unwrap() < end);
        // Mistakes show up even without a change.
        settings.extruder_count = 1;
        settings.filament_end_gcode = "; {extrudr}".into();
        assert!(write_gcode(&toolpaths, &settings).is_err());
    }

    #[test]
    fn tool_changes_retract_by_a_length_of_their_own() {
        let mut settings = Settings::default();
        settings.extruder_count = 2;
        settings.retraction_length_toolchange = 5.0;
        let toolpaths = slicer_fdm::generate(&two_cubes(), &settings).unwrap();
        let gcode = write_gcode(&toolpaths, &settings).unwrap().gcode;
        let lines: Vec<&str> = gcode.lines().collect();
        let e = |line: &str| -> Option<f64> {
            let word = line.split_whitespace().find(|w| w.starts_with('E'))?;
            word[1..].parse().ok()
        };
        // The last extrusion move before every tool selection pulls back
        // 5 mm, and the tool pushes 5 mm forward when it prints again.
        let changes: Vec<usize> = (lines.iter().enumerate())
            .filter(|(_, l)| l.trim() == "T0" || l.trim() == "T1")
            .map(|(i, _)| i)
            .skip(1)
            .collect();
        assert!(changes.len() >= 2, "{changes:?}");
        for &at in &changes {
            let pulled = (lines[..at].iter().rev())
                .filter(|l| l.starts_with("G1") && !l.contains('X') && !l.contains('Z'))
                .find_map(|l| e(l))
                .unwrap();
            assert!((pulled + 5.0).abs() < 1e-9, "{pulled}");
        }
        let pushed = lines
            .iter()
            .filter(|l| l.starts_with("G1") && e(l) == Some(5.0))
            .count();
        assert!(pushed >= changes.len() - 1, "{pushed}");
        // Without a length of its own, the usual retraction.
        settings.retraction_length_toolchange = 0.0;
        let gcode = write_gcode(&toolpaths, &settings).unwrap().gcode;
        assert!(
            !gcode
                .lines()
                .any(|l| l.starts_with("G1") && l.contains("E-5"))
        );
    }

    #[test]
    fn custom_gcode_may_select_the_tool_itself() {
        let mut settings = Settings::default();
        settings.extruder_count = 2;
        let toolpaths = slicer_fdm::generate(&two_cubes(), &settings).unwrap();
        let tools = |settings: &Settings| -> Vec<String> {
            let gcode = write_gcode(&toolpaths, settings).unwrap().gcode;
            (gcode.lines().map(str::trim))
                .filter(|l| l.starts_with('T') || l.starts_with("M62"))
                .map(str::to_owned)
                .collect()
        };
        let plain = tools(&settings);
        assert_eq!(plain[..3], ["T0", "T1", "T0"]);
        settings.start_gcode =
            "M620 S{initial_extruder}A\n  T{ initial_extruder }\nM621 S{initial_extruder}A".into();
        settings.toolchange_gcode =
            "M620 S{next_extruder}A\nT{next_extruder}\nM621 S{next_extruder}A".into();
        let wrapped = tools(&settings);
        assert_eq!(
            wrapped[..6],
            ["M620 S0A", "T0", "M621 S0A", "M620 S1A", "T1", "M621 S1A"]
        );
        // Every selection is wrapped, none added.
        assert_eq!(wrapped.len(), plain.len() * 3);
        // Only a line of its own counts.
        settings.toolchange_gcode = "; T{next_extruder} next".into();
        assert_eq!(tools(&settings)[3], "T1");
    }

    #[test]
    fn placeholders() {
        let mut settings = Settings::default();
        settings.start_gcode = "M104 S{ nozzle_temp }\n; {flavor}".into();
        let toolpaths = slicer_fdm::generate(&Mesh::cuboid(5.0, 5.0, 1.0), &settings).unwrap();
        let gcode = write_gcode(&toolpaths, &settings).unwrap().gcode;
        assert!(gcode.contains("M104 S210\n; marlin\n"));

        // Numbers with an offset, and the extruder the print starts with.
        settings.start_gcode =
            "M109 S{nozzle_temp_first_layer - 20}\nM104 S{nozzle_temp+2.5}\nT{initial_extruder}"
                .into();
        let gcode = write_gcode(&toolpaths, &settings).unwrap().gcode;
        assert!(gcode.contains("M109 S195\nM104 S212.5\nT0\n"), "{gcode}");
        settings.end_gcode =
            "G1 Z{min(max_layer_z+100, 250)}\nG1 Z{ min( 50 , max_layer_z - 0.5 ) }".into();
        let gcode = write_gcode(&toolpaths, &settings).unwrap().gcode;
        assert!(gcode.contains("G1 Z101\nG1 Z0.5\n"), "{gcode}");
        settings.end_gcode = String::new();
        settings.start_gcode = "M104 S{flavor-20}".into();
        assert!(write_gcode(&toolpaths, &settings).is_err());

        settings.start_gcode = "G28\nM104 S{nozle_temp}".into();
        assert_eq!(
            write_gcode(&toolpaths, &settings).unwrap_err().to_string(),
            "start_gcode, line 2: unknown placeholder '{nozle_temp}'"
        );
        settings.start_gcode = "G28".into();
        settings.end_gcode = "M104 S{nozzle_temp".into();
        assert_eq!(
            write_gcode(&toolpaths, &settings).unwrap_err(),
            GcodeError::UnclosedPlaceholder {
                setting: "end_gcode",
                line: 1
            }
        );
    }

    #[test]
    fn short_layers_get_more_fan() {
        let fans = |output: &Output| -> Vec<f64> {
            output
                .gcode
                .lines()
                .filter(|l| l.starts_with("M106"))
                .filter_map(|l| word(l, 'S'))
                .collect()
        };
        let mesh = Mesh::cuboid(10.0, 10.0, 2.0);
        let mut settings = Settings::default();
        settings.fan_speed = 40.0;
        assert_eq!(fans(&slice(&mesh, &settings)), [102.0]);
        // Layers of a few seconds get nearly the full fan.
        settings.fan_layer_time = 60.0;
        let more = fans(&slice(&mesh, &settings));
        assert!(more.iter().all(|&s| s > 102.0 && s < 255.0), "{more:?}");
        // Layers slowed down to the minimum layer time get all of it.
        settings.min_layer_time = 20.0;
        settings.fan_layer_time = 30.0;
        assert_eq!(fans(&slice(&mesh, &settings)), [255.0]);
    }

    #[test]
    fn overhanging_walls_print_slowly_with_their_own_fan() {
        let mut mesh = Mesh::cuboid(10.0, 10.0, 4.0);
        let mut slab = Mesh::cuboid(20.0, 10.0, 2.0);
        slab.translate([-5.0, 0.0, 4.0]);
        mesh.merge(&slab);
        let mut settings = Settings::default();
        settings.fan_speed = 40.0;
        settings.bridge_fan_speed = 40.0;
        settings.overhang_speed = 15.0;
        settings.overhang_fan_speed = 80.0;
        let overhang_feeds = |settings: &Settings, feed: f64| {
            let output = slice(&mesh, settings);
            let mut overhang = false;
            let mut moves = 0;
            for line in output.gcode.lines() {
                if let Some(kind) = line.strip_prefix(";TYPE:") {
                    overhang = kind == "Overhang wall";
                } else if overhang && line.starts_with("G1 X") && word(line, 'E').is_some() {
                    moves += 1;
                    if let Some(f) = word(line, 'F') {
                        assert_eq!(f, feed, "{line}");
                    }
                }
            }
            assert!(moves > 4, "{moves}");
            output
        };
        let output = overhang_feeds(&settings, 900.0);
        let fans: Vec<&str> = output
            .gcode
            .lines()
            .filter(|l| l.starts_with("M106"))
            .collect();
        assert!(fans.contains(&"M106 S204"), "{fans:?}");
        // The slab hangs free entirely: with its own speed.
        settings.overhang_speed_full = 5.0;
        overhang_feeds(&settings, 300.0);
    }

    #[test]
    fn walls_slow_down_by_the_quarter_of_the_line_that_hangs() {
        // A box whose four sides lean out by different amounts per layer:
        // the outer wall of each layer hangs over the one below by the
        // given share of the line width, the left side least.
        let settings = Settings::default();
        let shares = [0.175, 0.375, 0.625, 0.875]; // left, right, front, back
        let (height, step) = (4.0, settings.layer_height);
        let lean = shares.map(|share| share * settings.line_width * height / step);
        let mut mesh = Mesh::cuboid(10.0, 10.0, height);
        for vertex in mesh.vertices.iter_mut().filter(|v| v[2] == height) {
            vertex[0] += if vertex[0] == 0.0 { -lean[0] } else { lean[1] };
            vertex[1] += if vertex[1] == 0.0 { -lean[2] } else { lean[3] };
        }
        // The feed rates of the outer wall along the middle of each side,
        // above the first layers.
        let side_feeds = |settings: &Settings| -> [Vec<f64>; 4] {
            let gcode = slice(&mesh, settings).gcode;
            let mut feeds: [Vec<f64>; 4] = Default::default();
            let mut layer: Vec<([f64; 2], f64)> = Vec::new();
            let (mut z, mut feed, mut at) = (0.0, 0.0, [0.0, 0.0]);
            let mut sort = |layer: &mut Vec<([f64; 2], f64)>, z: f64| {
                let points = layer.iter().map(|m| m.0);
                let low = |axis: usize| points.clone().map(|p| p[axis]).fold(f64::MAX, f64::min);
                let high = |axis: usize| points.clone().map(|p| p[axis]).fold(f64::MIN, f64::max);
                let (x, y) = ([low(0), high(0)], [low(1), high(1)]);
                let inner = |v: f64, r: [f64; 2]| (v - r[0]) / (r[1] - r[0]);
                for (p, f) in layer.drain(..).filter(|_| z > 0.5 && z < height - 0.1) {
                    let along_y = (0.3..0.7).contains(&inner(p[1], y));
                    let along_x = (0.3..0.7).contains(&inner(p[0], x));
                    let side = [
                        along_y && p[0] < x[0] + 0.1,
                        along_y && p[0] > x[1] - 0.1,
                        along_x && p[1] < y[0] + 0.1,
                        along_x && p[1] > y[1] - 0.1,
                    ];
                    if let Some(side) = side.iter().position(|&s| s)
                        && !feeds[side].contains(&f)
                    {
                        feeds[side].push(f);
                    }
                }
            };
            for line in gcode.lines() {
                if let Some(text) = line.strip_prefix(";Z:") {
                    sort(&mut layer, z);
                    z = text.parse().unwrap();
                }
                if !(line.starts_with("G1 ") || line.starts_with("G0 ")) {
                    continue;
                }
                feed = word(line, 'F').unwrap_or(feed);
                let to = [
                    word(line, 'X').unwrap_or(at[0]),
                    word(line, 'Y').unwrap_or(at[1]),
                ];
                if word(line, 'E').is_some_and(|e| e > 0.0) && to != at {
                    layer.push(([(at[0] + to[0]) / 2.0, (at[1] + to[1]) / 2.0], feed / 60.0));
                }
                at = to;
            }
            sort(&mut layer, z);
            feeds
        };
        let outer = settings.outer_wall_speed;
        assert_eq!(side_feeds(&settings), [[outer], [outer], [outer], [outer]]);
        // Each side in its own band.
        let mut bands = settings.clone();
        bands.overhang_1_4_speed = 36.0;
        bands.overhang_2_4_speed = 27.0;
        bands.overhang_3_4_speed = 18.0;
        bands.overhang_4_4_speed = 9.0;
        assert_eq!(side_feeds(&bands), [[36.0], [27.0], [18.0], [9.0]]);
        // Bands without a speed of their own leave the walls to the
        // overhang speed where more than half the line hangs, otherwise to
        // the wall speed; bands with one go before the overhang speed.
        bands.overhang_1_4_speed = 0.0;
        bands.overhang_3_4_speed = 0.0;
        bands.overhang_speed = 12.0;
        assert_eq!(side_feeds(&bands), [[outer], [27.0], [12.0], [9.0]]);
    }

    /// The G-code without the settings dump at its end.
    fn moves_only(gcode: &str) -> &str {
        &gcode[..gcode.rfind("; settings").unwrap()]
    }

    #[test]
    fn arcs_replace_the_lines_round_a_cylinder() {
        let mesh = slicer_core::primitives::cylinder(10.0, 2.0, 128);
        let plain = Settings::default();
        let arcs = Settings {
            arc_fitting: true,
            ..plain.clone()
        };
        let (a, b) = (slice(&mesh, &plain), slice(&mesh, &arcs));
        let count = |gcode: &str, prefix: &str| {
            moves_only(gcode)
                .lines()
                .filter(|l| l.starts_with(prefix))
                .count()
        };
        assert_eq!(count(&a.gcode, "G2 ") + count(&a.gcode, "G3 "), 0);
        assert!(count(&b.gcode, "G2 ") + count(&b.gcode, "G3 ") > 0);
        assert!(
            count(&b.gcode, "G") < count(&a.gcode, "G"),
            "{} {}",
            count(&b.gcode, "G"),
            count(&a.gcode, "G")
        );
        assert!((a.stats.filament_length_mm - b.stats.filament_length_mm).abs() < 1e-6);
        assert!((a.stats.print_time_s - b.stats.print_time_s).abs() < 1e-6);

        // Every other line stays as it was; every arc stands for three or
        // more of the straight lines, ends where they end, and their points
        // lie on its circle.
        let tolerance = arcs.arc_tolerance + 0.002;
        let mut straight = moves_only(&a.gcode).lines();
        let mut at = [0.0, 0.0];
        let mut checked = 0;
        for line in moves_only(&b.gcode).lines() {
            if !(line.starts_with("G2 ") || line.starts_with("G3 ")) {
                assert_eq!(Some(line), straight.next());
                if let (Some(x), Some(y)) = (word(line, 'X'), word(line, 'Y')) {
                    at = [x, y];
                }
                continue;
            }
            // Round the cylinder counter-clockwise, as the walls go.
            assert!(line.starts_with("G3 "), "{line}");
            let centre = [
                at[0] + word(line, 'I').unwrap(),
                at[1] + word(line, 'J').unwrap(),
            ];
            let radius = distance(at, centre);
            let end = [word(line, 'X').unwrap(), word(line, 'Y').unwrap()];
            let mut replaced = 0;
            loop {
                let original = straight.next().unwrap();
                assert!(original.starts_with("G1 X"), "{line} for {original}");
                let p = [word(original, 'X').unwrap(), word(original, 'Y').unwrap()];
                let off = (distance(p, centre) - radius).abs();
                assert!(off <= tolerance, "{line} for {original}: {off}");
                replaced += 1;
                if p == end {
                    break;
                }
            }
            assert!(replaced >= 3, "{line}");
            at = end;
            checked += 1;
        }
        assert_eq!(straight.next(), None);
        assert!(checked > 0);
    }

    #[test]
    fn straight_walls_get_no_arcs() {
        let mesh = Mesh::cuboid(20.0, 20.0, 3.0);
        // The skirt has round corners.
        let plain = Settings {
            skirt_loops: 0,
            ..Settings::default()
        };
        let arcs = Settings {
            arc_fitting: true,
            ..plain.clone()
        };
        let (a, b) = (slice(&mesh, &plain), slice(&mesh, &arcs));
        assert_eq!(moves_only(&a.gcode), moves_only(&b.gcode));
    }

    /// The G-code of the cubes 10 x 10 mm and `heights` high, one beside
    /// the other `gap` mm apart, centred on the bed together.
    fn cubes(heights: &[f64], gap: f64, settings: &Settings) -> Output {
        let objects: Vec<Mesh> = (heights.iter().enumerate())
            .map(|(k, &h)| {
                let mut mesh = Mesh::cuboid(10.0, 10.0, h);
                mesh.translate([k as f64 * (10.0 + gap), 0.0, 0.0]);
                mesh
            })
            .collect();
        let toolpaths = slicer_fdm::generate_plate(
            &objects,
            slicer_fdm::Placement::Centre,
            settings,
            &mut slicer_core::Diagnostics::new(),
            &std::sync::atomic::AtomicBool::new(false),
        )
        .unwrap();
        write_gcode(&toolpaths, settings).unwrap()
    }

    /// The lines of `gcode` without comments and object labels.
    fn without_labels(gcode: &str) -> Vec<&str> {
        gcode
            .lines()
            .filter(|l| !l.starts_with(';') && !l.starts_with("EXCLUDE_OBJECT"))
            .filter(|l| !l.starts_with("M486"))
            .collect()
    }

    #[test]
    fn layers_and_objects_add_up_to_the_print() {
        let settings = Settings {
            skirt_loops: 1,
            ..Settings::default()
        };
        // The second cube is twice as high and so takes longer and more
        // filament.
        let stats = cubes(&[2.0, 4.0], 10.0, &settings).stats;
        let close = |a: f64, b: f64| (a - b).abs() < 1e-6 * b.max(1.0);
        let moving: f64 = stats.times.iter().map(|(_, t)| t).sum();
        assert_eq!(stats.layer_stats.len(), stats.layers);
        for parts in [
            stats.layer_stats.clone(),
            stats.objects.iter().map(|o| o.usage).collect(),
        ] {
            let time: f64 = parts.iter().map(|p| p.print_time_s).sum();
            let length: f64 = parts.iter().map(|p| p.filament_length_mm).sum();
            let weight: f64 = parts.iter().map(|p| p.filament_weight_g).sum();
            assert!(close(time, moving), "{time} {moving}");
            assert!(close(length, stats.filament_length_mm), "{length}");
            assert!(close(weight, stats.filament_weight_g), "{weight}");
        }
        let numbers: Vec<Option<u32>> = stats.objects.iter().map(|o| o.object).collect();
        assert_eq!(numbers, [Some(0), Some(1), None]);
        let [low, high] = [0, 1].map(|k| stats.objects[k].usage);
        // Top and bottom layers are the same for both.
        let ratio = high.filament_length_mm / low.filament_length_mm;
        assert!((1.2..2.4).contains(&ratio), "{ratio}");
        let ratio = high.print_time_s / low.print_time_s;
        assert!((1.2..2.4).contains(&ratio), "{ratio}");
        // Above the low cube only the high one prints.
        let top = stats.layer_stats.last().unwrap();
        let first = stats.layer_stats[0];
        assert!(top.filament_length_mm < first.filament_length_mm);
    }

    #[test]
    fn objects_are_labelled_for_the_firmware() {
        let mut settings = Settings::default();
        let plain = cubes(&[2.0, 2.0], 10.0, &settings).gcode;
        assert!(!plain.contains("EXCLUDE_OBJECT") && !plain.contains("M486"));
        settings.label_objects = true;
        settings.flavor = Flavor::Klipper;
        let klipper = cubes(&[2.0, 2.0], 10.0, &settings).gcode;
        // The moves stay the same.
        assert_eq!(without_labels(&klipper), without_labels(&plain));
        let defined: Vec<&str> = (klipper.lines())
            .filter(|l| l.starts_with("EXCLUDE_OBJECT_DEFINE"))
            .collect();
        assert_eq!(defined.len(), 2);
        // The cubes are centred at X 100 and 120 (both 10 mm wide, 10 mm
        // apart, centred on the 220 mm bed together); the outline of the
        // first layer is that of the outer wall.
        assert_eq!(
            defined[0],
            "EXCLUDE_OBJECT_DEFINE NAME=object_1 CENTER=100.000,110.000 POLYGON=[[95.225,105.225],[104.775,105.225],[104.775,114.775],[95.225,114.775]]"
        );
        assert!(defined[1].contains("NAME=object_2 CENTER=120.000,110.000"));
        // On every layer both objects are started and ended in turn.
        let layers: Vec<&str> = klipper.split(";LAYER_CHANGE").skip(1).collect();
        assert_eq!(layers.len(), 10);
        for layer in &layers {
            let labels: Vec<&str> = (layer.lines())
                .filter(|l| l.starts_with("EXCLUDE_OBJECT_"))
                .collect();
            assert!(
                labels.len() >= 4 && labels.len().is_multiple_of(2),
                "{labels:?}"
            );
            for pair in labels.chunks(2) {
                let name = pair[0].strip_prefix("EXCLUDE_OBJECT_START ").unwrap();
                assert_eq!(pair[1], format!("EXCLUDE_OBJECT_END {name}"));
            }
            for name in ["NAME=object_1", "NAME=object_2"] {
                assert!(labels.contains(&format!("EXCLUDE_OBJECT_START {name}").as_str()));
            }
        }

        settings.flavor = Flavor::Marlin;
        let marlin = cubes(&[2.0, 2.0], 10.0, &settings).gcode;
        assert_eq!(without_labels(&marlin), without_labels(&plain));
        assert_eq!(marlin.matches("\nM486 T").count(), 1);
        assert!(marlin.contains("\nM486 T2\n"));
        for layer in marlin.split(";LAYER_CHANGE").skip(1) {
            let labels: Vec<&str> = layer.lines().filter(|l| l.starts_with("M486")).collect();
            for pair in labels.chunks(2) {
                assert!(pair[0] == "M486 S0" || pair[0] == "M486 S1", "{pair:?}");
                assert_eq!(pair[1], "M486 S-1");
            }
        }
    }

    #[test]
    fn sequential_print_finishes_one_object_before_the_next() {
        let mut settings = Settings {
            sequential_print: true,
            label_objects: true,
            flavor: Flavor::Klipper,
            ..Settings::default()
        };
        // The taller cube is given first and printed last.
        let output = cubes(&[1.0, 0.6], 40.0, &settings);
        let gcode = &output.gcode;
        let heights: Vec<&str> = (gcode.lines())
            .filter_map(|l| l.strip_prefix(";Z:"))
            .collect();
        assert_eq!(
            heights,
            [
                "0.200", "0.400", "0.600", "0.200", "0.400", "0.600", "0.800", "1.000"
            ]
        );
        assert_eq!(output.stats.layers, 8);
        // Between the objects: up 2 mm above the first one, across, down.
        let layers: Vec<&str> = gcode.split(";LAYER_CHANGE").collect();
        let start: Vec<&str> = layers[4].lines().filter(|l| l.starts_with('G')).collect();
        assert!(start[0].starts_with("G1 E-0.8"), "{start:?}");
        assert!(start[1].starts_with("G1 Z2.600"), "{start:?}");
        assert!(start[2].starts_with("G0 X"), "{start:?}");
        assert!(start[3].starts_with("G1 Z0.200"), "{start:?}");
        // G-code of its own up there.
        settings.printing_by_object_gcode = "M117 next after {max_layer_z}".into();
        let gcode = cubes(&[1.0, 0.6], 40.0, &settings).gcode;
        let layers: Vec<&str> = gcode.split(";LAYER_CHANGE").collect();
        let start: Vec<&str> = (layers[4].lines())
            .filter(|l| l.starts_with('G') || l.starts_with('M'))
            .collect();
        let at = start.iter().position(|l| l.starts_with("M117")).unwrap();
        assert_eq!(start[at], "M117 next after 0.600");
        assert!(start[at - 1].starts_with("G1 Z2.600"), "{start:?}");
        assert!(start[at + 1].starts_with("G0 X"), "{start:?}");
        assert_eq!(gcode.matches("M117 next").count(), 1);
        settings.printing_by_object_gcode = String::new();
        // All of the second cube first, then all of the first.
        let objects = |layers: &[&str]| -> Vec<String> {
            let mut names: Vec<String> = (layers.iter().flat_map(|l| l.lines()))
                .filter_map(|l| l.strip_prefix("EXCLUDE_OBJECT_START "))
                .map(str::to_owned)
                .collect();
            names.dedup();
            names
        };
        assert_eq!(objects(&layers[1..4]), ["NAME=object_2"]);
        assert_eq!(objects(&layers[4..]), ["NAME=object_1"]);
        // The first layer of both is slow and without fan.
        assert!(layers[4].contains(" F1500\n"), "{}", layers[4]);
        assert!(layers[4].contains("\nM106 S0\n"), "{}", layers[4]);

        // Filament as when printed together (skirt aside); the time adds the
        // way between.
        settings.skirt_loops = 0;
        let one_by_one = cubes(&[1.0, 0.6], 40.0, &settings).stats;
        settings.sequential_print = false;
        let together = cubes(&[1.0, 0.6], 40.0, &settings).stats;
        let ratio = one_by_one.filament_length_mm / together.filament_length_mm;
        assert!((ratio - 1.0).abs() < 0.02, "{ratio}");
        assert!(one_by_one.print_time_s > 0.0);
        let sum: f64 = one_by_one.times.iter().map(|(_, t)| t).sum();
        let layers = one_by_one.print_time_s - one_by_one.time_start_end_s;
        assert!((sum - layers).abs() < 1e-6);
    }

    /// A house lying on its side, its smallest corner at `x`, 50 mm: the
    /// rearmost point is the blunt ridge, the sharpest corners are the two
    /// at the front.
    fn house(x: f64) -> Mesh {
        let outline = [
            [0.0, 0.0],
            [20.0, 0.0],
            [20.0, 10.0],
            [10.0, 14.0],
            [0.0, 10.0],
        ];
        let mut mesh = slicer_core::primitives::extrude(&outline, [10.0, 5.0], 4.0, 1, 0.0);
        mesh.translate([x, 50.0, 0.0]);
        mesh
    }

    /// Toolpaths of `objects` where they are, object `i` with `own[i]`.
    fn plate(objects: &[Mesh], own: &[Option<Settings>], settings: &Settings) -> Toolpaths {
        slicer_fdm::generate_plate_with_object_settings(
            objects,
            own,
            slicer_fdm::Placement::AsGiven,
            settings,
            &mut slicer_core::Diagnostics::new(),
            &std::sync::atomic::AtomicBool::new(false),
            &Progress::new(),
        )
        .unwrap()
    }

    /// The feed rates in mm/min of the extruding moves of line type `kind`
    /// above the first layer, left of X = 100 (the first house) and right
    /// of it (the second).
    fn feeds(gcode: &str, kind: &str, first_layer: f64) -> (Vec<f64>, Vec<f64>) {
        let (mut left, mut right) = (Vec::new(), Vec::new());
        let (mut z, mut x, mut feed, mut this) = (0.0, 0.0, 0.0, false);
        for line in gcode.lines() {
            if let Some(height) = line.strip_prefix(";Z:") {
                z = height.parse().unwrap();
            }
            if let Some(name) = line.strip_prefix(";TYPE:") {
                this = name == kind;
            }
            if let Some(f) = word(line, 'F') {
                feed = f;
            }
            if let Some(at) = word(line, 'X') {
                x = at;
            }
            // Moves in X or Y; not the filament pushed back after a retraction.
            let moving = word(line, 'X').is_some() || word(line, 'Y').is_some();
            let extruding = moving && word(line, 'E').is_some_and(|e| e > 0.0);
            if this && extruding && z > first_layer + 1e-6 {
                if x < 100.0 { &mut left } else { &mut right }.push(feed);
            }
        }
        (left, right)
    }

    #[test]
    fn objects_print_at_their_own_speeds_and_seams() {
        let objects = [house(20.0), house(140.0)];
        let own = Settings {
            outer_wall_speed: 15.0,
            seam_position: slicer_profiles::SeamPosition::Corner,
            ..Settings::default()
        };
        for sequential_print in [false, true] {
            let settings = Settings {
                min_layer_time: 0.0,
                fan_layer_time: 0.0,
                sequential_print,
                ..Settings::default()
            };
            let toolpaths = plate(&objects, &[None, Some(own.clone())], &settings);
            // The first house starts its walls at the ridge, the second in a
            // front corner.
            let walls = toolpaths.layers.iter().flat_map(|l| &l.paths);
            let mut seams = 0;
            for path in walls.filter(|p| p.kind == PathKind::OuterWall) {
                let [x, y] = path.points[0];
                if x < 100.0 {
                    assert!(y > 63.0, "{:?}", path.points[0]);
                } else {
                    assert!(y < 51.0, "{:?}", path.points[0]);
                }
                seams += 1;
            }
            assert_eq!(seams, 40);
            let gcode = write_gcode(&toolpaths, &settings).unwrap().gcode;
            let first = settings.first_layer_height;
            let (left, right) = feeds(&gcode, "Outer wall", first);
            assert!(left.len() > 10 && right.len() > 10);
            assert!(left.iter().all(|&f| f == settings.outer_wall_speed * 60.0));
            assert!(right.iter().all(|&f| f == own.outer_wall_speed * 60.0));
            // Its other lines keep the plate's speeds, as does its first
            // layer.
            let (left, right) = feeds(&gcode, "Inner wall", first);
            assert!(!right.is_empty() && left == right);
            assert!(right.iter().all(|&f| f == settings.inner_wall_speed * 60.0));
            let (left, right) = feeds(&gcode, "Outer wall", 0.0);
            assert!(left.contains(&(settings.first_layer_speed * 60.0)));
            assert!(right.contains(&(settings.first_layer_speed * 60.0)));
        }

        // The minimum layer time slows both down alike.
        let settings = Settings {
            min_layer_time: 60.0,
            min_print_speed: 1.0,
            ..Settings::default()
        };
        let toolpaths = plate(&objects, &[None, Some(own.clone())], &settings);
        let gcode = write_gcode(&toolpaths, &settings).unwrap().gcode;
        let (left, right) = feeds(&gcode, "Outer wall", settings.first_layer_height);
        let (left, right) = (left[0], right[0]);
        assert!(left < settings.outer_wall_speed * 60.0, "{left}");
        let ratio = right / left;
        let expected = own.outer_wall_speed / settings.outer_wall_speed;
        assert!((ratio - expected).abs() < 0.01, "{ratio}");
    }

    #[test]
    fn objects_accelerate_their_outer_walls_by_their_own_settings() {
        let objects = [house(20.0), house(140.0)];
        let settings = Settings::default();
        let own = Settings {
            outer_wall_acceleration: 500.0,
            ..Settings::default()
        };
        let plain = write_gcode(&plate(&objects, &[], &settings), &settings).unwrap();
        assert!(!plain.gcode.contains("M204"));
        let toolpaths = plate(&objects, &[None, Some(own)], &settings);
        let tuned = write_gcode(&toolpaths, &settings).unwrap();
        // The acceleration in force for every move by line type, left of
        // X = 100 (the first house) and right of it (the second).
        let (mut accel, mut kind, mut x) = (None, "", 0.0);
        let mut seen = std::collections::BTreeMap::new();
        for line in tuned.gcode.lines() {
            if let Some(rest) = line.strip_prefix("M204 S") {
                accel = rest.parse::<f64>().ok();
            } else if let Some(name) = line.strip_prefix(";TYPE:") {
                kind = name;
            }
            let Some(to) = word(line, 'X') else { continue };
            let what = if word(line, 'E').is_some_and(|e| e > 0.0) {
                kind
            } else {
                "travel"
            };
            seen.entry((what, x < 100.0 && to < 100.0))
                .or_insert_with(Vec::new)
                .push(accel);
            x = to;
        }
        let all = |what: &str, left: bool, want: f64| {
            let got = &seen[&(what, left)];
            assert!(
                got.iter().all(|&a| a == Some(want)),
                "{what} {left}: {got:?}"
            );
        };
        all("Outer wall", false, 500.0);
        // Everything else keeps the plate's, also travel between the
        // houses.
        all("Outer wall", true, settings.acceleration);
        all("Inner wall", true, settings.acceleration);
        all("Inner wall", false, settings.acceleration);
        all("travel", true, settings.acceleration);
        all("travel", false, settings.acceleration);
        // The estimate follows the slower walls.
        assert!(tuned.stats.print_time_s > plain.stats.print_time_s);
    }

    #[test]
    fn objects_without_own_speeds_print_as_before() {
        let objects = [house(20.0), house(140.0)];
        let settings = Settings::default();
        let plain = plate(&objects, &[], &settings);
        assert!(plain.object_settings.is_empty());
        let plain = write_gcode(&plain, &settings).unwrap().gcode;
        // Own values equal to the plate's, or differing only in keys an
        // object cannot set, are none.
        let elsewhere = Settings {
            first_layer_speed: 5.0,
            travel_speed: 99.0,
            ..settings.clone()
        };
        let own = [Some(settings.clone()), Some(elsewhere)];
        let toolpaths = plate(&objects, &own, &settings);
        assert!(toolpaths.object_settings.is_empty());
        assert_eq!(write_gcode(&toolpaths, &settings).unwrap().gcode, plain);
        // Own speeds change the speeds and nothing else.
        let fast = Settings {
            infill_speed: 120.0,
            bridge_speed: 50.0,
            ..settings.clone()
        };
        let toolpaths = plate(&objects, &[None, Some(fast)], &settings);
        assert_eq!(toolpaths.object_settings.len(), 2);
        let fast = write_gcode(&toolpaths, &settings).unwrap().gcode;
        assert_ne!(fast, plain);
        let moves = |gcode: &str| -> Vec<String> {
            gcode
                .lines()
                .filter(|l| !l.starts_with(';'))
                .map(|l| {
                    let words = l.split_whitespace().filter(|w| !w.starts_with('F'));
                    words.collect::<Vec<_>>().join(" ")
                })
                .filter(|l| l != "G1")
                .collect()
        };
        assert_eq!(moves(&fast), moves(&plain));
    }

    /// The extruding moves of `gcode` (not the filament pushed back after
    /// a retraction): line type, X they end at and filament.
    fn extrusions(gcode: &str) -> Vec<(String, f64, f64)> {
        let (mut kind, mut x) = ("", 0.0);
        let mut moves = Vec::new();
        for line in gcode.lines() {
            if let Some(name) = line.strip_prefix(";TYPE:") {
                kind = name;
            }
            if let Some(at) = word(line, 'X') {
                x = at;
            }
            let moving = word(line, 'X').is_some() || word(line, 'Y').is_some();
            if let Some(e) = word(line, 'E').filter(|&e| moving && e > 0.0) {
                moves.push((kind.to_owned(), x, e));
            }
        }
        moves
    }

    /// Toolpaths of `objects` where they are, object `i` with the height
    /// ranges `ranges[i]`.
    fn plate_with_ranges(
        objects: &[Mesh],
        ranges: &[Vec<slicer_fdm::HeightRange>],
        settings: &Settings,
    ) -> Toolpaths {
        let own = slicer_fdm::OwnSettings {
            ranges,
            ..slicer_fdm::OwnSettings::default()
        };
        slicer_fdm::generate_plate_with_own_settings(
            objects,
            own,
            slicer_fdm::Placement::AsGiven,
            settings,
            &mut slicer_core::Diagnostics::new(),
            &std::sync::atomic::AtomicBool::new(false),
            &Progress::new(),
        )
        .unwrap()
    }

    /// For every layer above the first, whether its middle lies at least
    /// 10 mm up, and the feed rates of its outer and inner walls with the
    /// fan its other lines print with.
    fn walls_and_fan(gcode: &str, first_layer: f64) -> Vec<(bool, Vec<f64>, Vec<f64>, String)> {
        let mut layers: Vec<(bool, Vec<f64>, Vec<f64>, String)> = Vec::new();
        let (mut z, mut kind, mut feed, mut fan) = (0.0, "", 0.0, String::new());
        for line in gcode.lines() {
            if let Some(height) = line.strip_prefix(";Z:") {
                z = height.parse().unwrap();
            }
            if let Some(height) = line.strip_prefix(";HEIGHT:") {
                let height: f64 = height.parse().unwrap();
                if z > first_layer + 1e-6 {
                    layers.push((
                        z - height / 2.0 >= 10.0,
                        Vec::new(),
                        Vec::new(),
                        String::new(),
                    ));
                }
            }
            if line.starts_with("M106") {
                fan = line.to_owned();
            }
            if let Some(name) = line.strip_prefix(";TYPE:") {
                kind = name;
            }
            if let Some(f) = word(line, 'F') {
                feed = f;
            }
            let moving = word(line, 'X').is_some() || word(line, 'Y').is_some();
            let extruding = moving && word(line, 'E').is_some_and(|e| e > 0.0);
            let Some(layer) = layers
                .last_mut()
                .filter(|_| extruding && z > first_layer + 1e-6)
            else {
                continue;
            };
            match kind {
                "Outer wall" => layer.1.push(feed),
                "Inner wall" => layer.2.push(feed),
                _ => {}
            }
            // Bridges and overhangs have fans of their own.
            if ["Bridge", "Overhang wall"].contains(&kind) {
                continue;
            }
            if layer.3.is_empty() {
                layer.3.clone_from(&fan);
            }
            assert_eq!(layer.3, fan, "{line} at {z}");
        }
        layers
    }

    #[test]
    fn height_ranges_print_at_their_own_speeds_and_fan() {
        let mut cube = Mesh::cuboid(20.0, 20.0, 20.0);
        cube.translate([90.0, 90.0, 0.0]);
        let objects = [cube];
        let settings = Settings {
            min_layer_time: 0.0,
            fan_layer_time: 0.0,
            ..Settings::default()
        };
        let mut range = slicer_fdm::HeightRange::new(10.0, 20.0);
        slicer_fdm::apply_range_toml(
            &mut range,
            &settings,
            "outer_wall_speed = 15.0\nfan_speed = 30.0",
        )
        .unwrap();
        let ranges = [vec![range]];
        let plain = write_gcode(&plate(&objects, &[], &settings), &settings)
            .unwrap()
            .gcode;
        // An object without ranges prints as before.
        let without = plate_with_ranges(&objects, &[vec![]], &settings);
        assert_eq!(write_gcode(&without, &settings).unwrap().gcode, plain);

        let toolpaths = plate_with_ranges(&objects, &ranges, &settings);
        let gcode = write_gcode(&toolpaths, &settings).unwrap().gcode;
        let quiet = format!("M106 S{:.0}", 30.0 * 2.55);
        let full = format!("M106 S{:.0}", settings.fan_speed * 2.55);
        let layers = walls_and_fan(&gcode, settings.first_layer_height);
        let inside = layers.iter().filter(|l| l.0).count();
        assert!(inside > 40 && layers.len() - inside > 40, "{inside}");
        for (inside, outer, inner, fan) in &layers {
            let (speed, wanted_fan) = if *inside {
                (15.0, &quiet)
            } else {
                (settings.outer_wall_speed, &full)
            };
            assert!(!outer.is_empty() && outer.iter().all(|&f| f == speed * 60.0));
            assert!(inner.iter().all(|&f| f == settings.inner_wall_speed * 60.0));
            assert_eq!(fan, wanted_fan);
        }
        // The lines are the same as without the range.
        let moves = |gcode: &str| -> Vec<String> {
            gcode
                .lines()
                .filter(|l| !l.starts_with(';') && !l.starts_with("M106"))
                .map(|l| {
                    let words = l.split_whitespace().filter(|w| !w.starts_with('F'));
                    words.collect::<Vec<_>>().join(" ")
                })
                .filter(|l| l != "G1")
                .collect()
        };
        assert_eq!(moves(&gcode), moves(&plain));

        // The minimum layer time slows the walls of the range down like
        // all others: outer and inner walls keep the ratio of their speeds.
        let slow = Settings {
            min_layer_time: 60.0,
            min_print_speed: 1.0,
            ..settings.clone()
        };
        let toolpaths = plate_with_ranges(&objects, &ranges, &slow);
        let gcode = write_gcode(&toolpaths, &slow).unwrap().gcode;
        for (inside, outer, inner, _) in walls_and_fan(&gcode, slow.first_layer_height) {
            let speed = if inside { 15.0 } else { slow.outer_wall_speed };
            let ratio = outer[0] / inner[0];
            let expected = speed / slow.inner_wall_speed;
            assert!((ratio - expected).abs() < 0.01, "{ratio} {expected}");
            assert!(inner[0] < slow.inner_wall_speed * 60.0, "{}", inner[0]);
        }
    }

    #[test]
    fn objects_have_their_own_fan_flow_and_retraction() {
        let objects = [house(20.0), house(140.0)];
        let settings = Settings {
            min_layer_time: 0.0,
            fan_layer_time: 0.0,
            ..Settings::default()
        };
        let own = Settings {
            fan_speed: 30.0,
            flow_ratio: 0.9,
            retraction_length: 2.0,
            z_hop: 0.4,
            ..settings.clone()
        };
        let plain = write_gcode(&plate(&objects, &[], &settings), &settings).unwrap();
        let toolpaths = plate(&objects, &[None, Some(own.clone())], &settings);
        let output = write_gcode(&toolpaths, &settings).unwrap();

        // Walking through the G-code: the fan, the line type, the layer,
        // and whether the line printed last belongs to the second house.
        let quiet = format!("M106 S{:.0}", own.fan_speed * 2.55);
        let full = format!("M106 S{:.0}", settings.fan_speed * 2.55);
        let (mut fan, mut kind, mut x, mut z) = (String::new(), "", 0.0, 0.0);
        let (mut second, mut pulled) = (false, 0.0);
        let (mut hops, mut retractions, mut fans) = (0, [0, 0], [0, 0]);
        for line in output.gcode.lines() {
            if line.starts_with("M106") {
                assert_ne!(line, fan, "the fan is set twice");
                fan = line.to_owned();
            }
            if let Some(name) = line.strip_prefix(";TYPE:") {
                kind = name;
            }
            if let Some(height) = line.strip_prefix(";Z:") {
                z = height.parse().unwrap();
            }
            if let Some(at) = word(line, 'X') {
                x = at;
            }
            let moving = word(line, 'X').is_some() || word(line, 'Y').is_some();
            let e = word(line, 'E');
            if moving && e.is_some_and(|e| e > 0.0) {
                second = x >= 100.0 && kind != "Skirt";
                let plain_fan = !["Skirt", "Bridge", "Overhang wall"].contains(&kind);
                if z > settings.first_layer_height + 1e-6 && plain_fan {
                    assert_eq!(fan, if second { &*quiet } else { &*full }, "{line}");
                    fans[usize::from(second)] += 1;
                }
            }
            // Every retraction is that of the house printed last, and the
            // filament goes forward again by as much.
            if let Some(e) = e.filter(|_| !moving) {
                if e < 0.0 {
                    let length = (if second { &own } else { &settings }).retraction_length;
                    assert!((e + length).abs() < 1e-9, "{line}");
                    pulled = length;
                    retractions[usize::from(second)] += 1;
                } else {
                    assert!((e - pulled).abs() < 1e-9, "{line}");
                }
            }
            // Only the second house lifts the nozzle (the end G-code goes
            // up 10 mm).
            let lift = word(line, 'Z').map_or(0.0, |h| h - z);
            if line.starts_with("G1 Z") && lift > 1e-6 && lift < 1.0 {
                assert!(second, "{line}");
                assert!((lift - own.z_hop).abs() < 1e-6, "{line}");
                hops += 1;
            }
        }
        assert!(fans[0] > 100 && fans[1] > 100, "{fans:?}");
        assert!(retractions[0] > 5 && retractions[1] > 5, "{retractions:?}");
        assert!(hops > 5, "{hops}");

        // The lines are the same, the second house's with 0.9 times the
        // filament.
        let (before, after) = (extrusions(&plain.gcode), extrusions(&output.gcode));
        assert_eq!(before.len(), after.len());
        let mut less = 0.0;
        for ((kind, x, e), (kind_now, x_now, e_now)) in before.iter().zip(&after) {
            assert_eq!((kind, x), (kind_now, x_now));
            if *x >= 100.0 && kind != "Skirt" {
                assert!((e_now - 0.9 * e).abs() < 2e-5, "{e} {e_now}");
                less += 0.1 * e;
            } else {
                assert_eq!(e, e_now);
            }
        }
        assert!(less > 10.0, "{less}");
        // The statistics count the filament as extruded.
        let saved = plain.stats.filament_length_mm - output.stats.filament_length_mm;
        assert!((saved - less).abs() < 0.05, "{saved} {less}");
        let ratio = output.stats.filament_weight_g / output.stats.filament_length_mm;
        assert!(
            (ratio - plain.stats.filament_weight_g / plain.stats.filament_length_mm).abs() < 1e-9
        );
    }

    #[test]
    fn objects_with_their_own_fan_by_layer_time() {
        // The second house turns its fan on later and by layer time.
        let objects = [house(20.0), house(140.0)];
        let settings = Settings {
            min_layer_time: 0.0,
            fan_layer_time: 0.0,
            fan_speed: 40.0,
            ..Settings::default()
        };
        let own = Settings {
            fan_off_layers: 3,
            fan_layer_time: 600.0,
            fan_max_speed: 90.0,
            ..settings.clone()
        };
        let toolpaths = plate(&objects, &[None, Some(own)], &settings);
        let gcode = write_gcode(&toolpaths, &settings).unwrap().gcode;
        let (mut fan, mut layer, mut kind, mut x) = (0.0, 0, "", 0.0);
        let mut seen = Vec::new();
        for line in gcode.lines() {
            if let Some(s) = line.strip_prefix("M106 S") {
                fan = s.parse().unwrap();
            }
            if line.starts_with(";LAYER_CHANGE") {
                layer += 1;
            }
            if let Some(name) = line.strip_prefix(";TYPE:") {
                kind = name;
            }
            if let Some(at) = word(line, 'X') {
                x = at;
            }
            let moving = word(line, 'X').is_some() || word(line, 'Y').is_some();
            let extruding = moving && word(line, 'E').is_some_and(|e| e > 0.0);
            if extruding && !["Skirt", "Bridge", "Overhang wall"].contains(&kind) {
                seen.push((layer, x >= 100.0, fan));
            }
        }
        for &(layer, second, fan) in &seen {
            if (second && layer <= 3) || (!second && layer <= 1) {
                assert_eq!(fan, 0.0, "layer {layer}");
            } else if second {
                // Every layer takes far less than 600 s: close to the most.
                assert!(
                    fan > 40.0 * 2.55 && fan <= 90.0 * 2.55,
                    "layer {layer}: {fan}"
                );
            } else {
                assert_eq!(fan, (40.0f64 * 2.55).round(), "layer {layer}");
            }
        }
        assert!(seen.iter().any(|s| s.1 && s.0 > 3));
    }

    #[test]
    fn support_speed_changes_only_the_feed_of_supports() {
        let mut mesh = Mesh::cuboid(10.0, 10.0, 12.0);
        mesh.translate([105.0, 105.0, 0.0]);
        let mut top = Mesh::cuboid(30.0, 10.0, 2.0);
        top.translate([95.0, 105.0, 10.0]);
        mesh.merge(&top);
        let settings = Settings {
            supports: true,
            min_layer_time: 0.0,
            ..Settings::default()
        };
        let slow = Settings {
            support_speed: 33.0,
            ..settings.clone()
        };
        // Every move: line type, layer above the first, feed rate in effect
        // and the line without it.
        let moves = |gcode: &str| -> Vec<(String, bool, f64, String)> {
            let (mut kind, mut above, mut feed) = ("", false, 0.0);
            let mut moves = Vec::new();
            for line in gcode.lines() {
                if let Some(name) = line.strip_prefix(";TYPE:") {
                    kind = name;
                }
                if let Some(z) = line.strip_prefix(";Z:") {
                    above = z.parse::<f64>().unwrap() > settings.first_layer_height + 1e-6;
                }
                if let Some(f) = word(line, 'F') {
                    feed = f;
                }
                if line.starts_with("G0") || line.starts_with("G1") {
                    let words = line.split_whitespace().filter(|w| !w.starts_with('F'));
                    let text = words.collect::<Vec<_>>().join(" ");
                    moves.push((kind.to_owned(), above, feed, text));
                }
            }
            moves
        };
        let before = moves(&slice(&mesh, &settings).gcode);
        let after = moves(&slice(&mesh, &slow).gcode);
        assert_eq!(before.len(), after.len());
        let mut supports = 0;
        for (b, a) in before.iter().zip(&after) {
            assert_eq!((&b.0, b.1, &b.3), (&a.0, a.1, &a.3));
            let extruding = a.3.starts_with("G1 X") && word(&a.3, 'E').is_some_and(|e| e > 0.0);
            // The interface prints at the speed of supports too.
            if a.0.starts_with("Support") && a.1 && extruding {
                assert_eq!(b.2, settings.infill_speed * 60.0);
                assert_eq!(a.2, slow.support_speed * 60.0);
                supports += 1;
            } else {
                assert_eq!(a.2, b.2, "{}", a.3);
            }
        }
        assert!(supports > 100, "{supports}");
    }

    #[test]
    fn support_interfaces_get_their_own_speed_and_fan() {
        let mut mesh = Mesh::cuboid(10.0, 10.0, 12.0);
        mesh.translate([105.0, 105.0, 0.0]);
        let mut top = Mesh::cuboid(30.0, 10.0, 2.0);
        top.translate([95.0, 105.0, 10.0]);
        mesh.merge(&top);
        let settings = Settings {
            supports: true,
            min_layer_time: 0.0,
            fan_speed: 40.0,
            ..Settings::default()
        };
        let own = Settings {
            support_interface_speed: 15.0,
            support_interface_fan_speed: 100.0,
            ..settings.clone()
        };
        // Every move: line type, layer above the first, feed rate and fan
        // in effect and the line without the feed rate.
        let moves = |gcode: &str| -> Vec<(String, bool, f64, f64, String)> {
            let (mut kind, mut above, mut feed, mut fan) = ("", false, 0.0, 0.0);
            let mut moves = Vec::new();
            for line in gcode.lines() {
                if let Some(name) = line.strip_prefix(";TYPE:") {
                    kind = name;
                }
                if let Some(z) = line.strip_prefix(";Z:") {
                    above = z.parse::<f64>().unwrap() > settings.first_layer_height + 1e-6;
                }
                if line.starts_with("M106") {
                    fan = word(line, 'S').unwrap();
                }
                if let Some(f) = word(line, 'F') {
                    feed = f;
                }
                if line.starts_with("G0") || line.starts_with("G1") {
                    let words = line.split_whitespace().filter(|w| !w.starts_with('F'));
                    let text = words.collect::<Vec<_>>().join(" ");
                    moves.push((kind.to_owned(), above, feed, fan, text));
                }
            }
            moves
        };
        let before = moves(&slice(&mesh, &settings).gcode);
        let after = moves(&slice(&mesh, &own).gcode);
        assert_eq!(before.len(), after.len());
        let (mut interface, mut support) = (0, 0);
        for (b, a) in before.iter().zip(&after) {
            assert_eq!((&b.0, b.1, &b.4), (&a.0, a.1, &a.4));
            let extruding = a.4.starts_with("G1 X") && word(&a.4, 'E').is_some_and(|e| e > 0.0);
            if !(a.1 && extruding) {
                continue;
            }
            if a.0 == "Support interface" {
                assert_eq!(b.2, settings.infill_speed * 60.0);
                assert_eq!(a.2, own.support_interface_speed * 60.0);
                assert_eq!((b.3, a.3), (102.0, 255.0));
                interface += 1;
            } else {
                assert_eq!((a.2, a.3), (b.2, b.3), "{}", a.4);
                support += usize::from(a.0 == "Support");
            }
        }
        assert!(interface > 20 && support > 100, "{interface} {support}");
    }

    #[test]
    fn filaments_print_at_their_own_temperatures() {
        let mut settings = Settings::default();
        settings.set("extruder_count", "2").unwrap();
        let plain = slice(&two_cubes(), &settings).gcode;
        // Lists that say what the single values say change no move.
        settings.set("filament_nozzle_temp", "210,230").unwrap();
        settings
            .set("filament_nozzle_temp_first_layer", "215,235")
            .unwrap();
        settings
            .set("filament_bed_temp_first_layer", "60,80")
            .unwrap();
        let gcode = slice(&two_cubes(), &settings).gcode;
        // The bed for the warmer filament, the nozzle for the first one.
        assert!(gcode.contains("M190 S80\n"), "{gcode}");
        assert!(gcode.contains("M109 S215\n"), "{gcode}");
        // Heated after the change, before printing.
        let change = gcode.find("\nT1\n").unwrap();
        assert!(gcode[change..].contains("M109 S235\n"), "{gcode}");
        assert!(!plain.contains("M109 S235\n"));
    }
}
