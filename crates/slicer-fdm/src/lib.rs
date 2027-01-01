//! FDM toolpath generation: perimeters, infill, supports and path planning.

mod adaptive;
mod arrange;
mod comb;
mod features;
mod flush;
mod infill;
mod interlock;
mod lightning;
pub mod load;
mod locator;
mod negatives;
mod objects;
mod painted;
mod plate;
pub mod preview;
mod profile;
pub mod project;
mod raft;
mod seam_paint;
mod sequential;
mod stacks;
mod support_volumes;
mod tool_order;
mod tower_footprint;
mod tower_wall;
mod tree;
mod vase;

pub use arrange::{Spot, arrange_footprints, arrange_outlines, arranges_outlines};
pub use flush::{Soak, soaked_up};
pub use negatives::MAX_NEGATIVES;
pub use objects::{
    HeightRange, MAX_MODIFIERS, MODIFIER_EXTRUDER, MODIFIER_SETTINGS, Modifier, OBJECT_SETTINGS,
    RANGE_SETTINGS, Scopes, SettingEntry, apply_modifier_orca, apply_modifier_toml,
    apply_object_orca, apply_object_toml, apply_range_orca, apply_range_toml, modifier_settings,
    object_settings, range_settings, scopes, setting_entries,
};
pub use plate::{ARRANGE_GAP, Placement, arrange, arrange_objects, footprint, top_view};
pub use profile::{LayerProfile, MAX_PROFILE_POINTS, fewer_points, project_layer_profile};
pub use support_volumes::{MAX_SUPPORT_VOLUMES, SupportVolume, SupportVolumeKind};
pub use tower_footprint::tower_footprint;
pub mod progress;

pub use progress::{Progress, Step};

use std::borrow::Cow;
use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};

use slicer_core::medial;
use slicer_core::polygon::{self, HatchDirection, distance};
use slicer_core::slice::{slice_mesh, slice_mesh_counting};
use slicer_core::{Contour, Diagnostic, Diagnostics, Mesh, Point, Shapes, parallel_map};
use slicer_profiles::{
    BrimType, InfillPattern, SeamPosition, SeamSlopeType, Settings, SupportInterfacePattern,
    SupportPattern, SupportStyle, TowerWall, WallGenerator, WallOrder,
};

use locator::Locator;
use seam_paint::{NO_MARKS, SeamMarks};
use tool_order::ToolOrder;

/// Difference in Y below which two points count as equally far back when
/// placing the seam, in millimetres.
const SEAM_TOLERANCE: f64 = 0.001;

/// How sharp a corner must be to take the seam: one minus the cosine of the
/// angle by which the wall turns there (0.1 is about 26 degrees).
const MIN_SEAM_CORNER: f64 = 0.1;

/// How far along the wall on either side of a point its turn is measured
/// when looking for corners, in line widths. Long enough to take in the
/// rounded inward corners of the outer and the first inner wall.
const SEAM_CORNER_REACH: f64 = 2.0;

/// Corners this close in sharpness to the sharpest one count as equally
/// sharp.
const SEAM_CORNER_TOLERANCE: f64 = 0.05;

/// With `seam_position = aligned` a loop follows the seam of the layer
/// below if that lies within this many line widths of it.
const SEAM_ALIGN_REACH: f64 = 5.0;

/// Largest distance a wall may move when points are dropped from it, in
/// millimetres. Far below what a printer can resolve, but it cuts the number
/// of moves on curves several times.
const PATH_RESOLUTION: f64 = 0.0125;

/// Smallest area in mm² hanging free over the layer below that is reported
/// as an overhang.
const MIN_OVERHANG_AREA: f64 = 1.0;

/// Largest overhang in mm² that `support_remove_small_overhangs` leaves
/// without support.
const SMALL_OVERHANG_AREA: f64 = 5.0;

/// Smallest area in mm² that gets a support.
const MIN_SUPPORT_AREA: f64 = 0.25;

/// Largest distance the outline of a support may move when points are
/// dropped from it, in millimetres.
const SUPPORT_RESOLUTION: f64 = 0.05;

/// Distance between the lines of the dense support layers, in line widths,
/// unless `support_interface_spacing` sets it.
const SUPPORT_INTERFACE_SPACING: f64 = 2.0;

/// How far the lines of a bridge reach onto what carries them, in line
/// widths.
const BRIDGE_ANCHOR: f64 = 2.0;

/// The most lines that grow out over an overhang (see
/// [`overhang_perimeters`]).
const MAX_OVERHANG_PERIMETERS: usize = 200;

/// Triangles whose corners lie this close to a line (mm) count as having
/// no area and are removed before slicing. A tenth of the 10 nm polygon
/// grid, so the surface moves by far less than the contours resolve.
const DEGENERATE_HEIGHT: f64 = 1e-6;

/// Narrowest region that a wall misses and that still gets a line along its
/// middle, in line widths. Narrower regions stay empty.
const MIN_THIN_WIDTH: f64 = 0.5;

/// Spacing of the samples of a narrow region's outline for its medial
/// axis, in line widths.
const AXIS_SPACING: f64 = 0.25;

/// Largest difference in width within one piece of a line along the middle
/// of a narrow region, in line widths.
const WIDTH_STEP: f64 = 0.1;

/// Widest line along the middle of a narrow region, in line widths. Regions
/// up to twice a line width wide get a single line instead of a wall loop
/// that would fold back onto itself.
// ponytail: with the classic wall generator one line up to twice the line
// width (0.9 mm at the defaults); whether a nozzle lays down a line that wide
// cleanly is unverified. The Arachne generator splits lines wider than
// [`SPLIT_WIDTH`] into two.
const MAX_CENTRED_WIDTH: f64 = 2.0;

/// With `wall_generator = arachne`, lines along the middle of a narrow
/// region wider than this, in line widths, become two lines side by side.
const SPLIT_WIDTH: f64 = 1.5;

/// Shortest part of a wall loop, in line widths, whose two sides lie closer
/// than a line width and that is printed as a line along the middle of the
/// region instead. The tips of corners sharper than about 40 degrees count.
const MIN_FOLD_LENGTH: f64 = 2.0;

/// How much closer than a line width (mm) the two sides of a wall loop may
/// come before the loop counts as folded. Keeps regions exactly two widths
/// wide at two lines and rounding noise along the walls out of the folds.
const FOLD_MARGIN: f64 = 0.01;

/// Upper limit of the area, per contour and per millimetre of growth, by
/// which the polygonal arcs of an offset fall short of circular ones, in
/// mm² / mm. Twice the 4π/3 times 0.0025 mm (the arc tolerance of the
/// polygon operations) that a full turn of arc loses.
const ARC_SHORTFALL: f64 = 0.02;

/// Walls are told apart into overhanging and supported parts by the
/// middles of pieces at most this long, see [`split_overhangs`].
const OVERHANG_STEP: f64 = 0.5;

/// Overhangs along a wall shorter than this many millimetres print as
/// ordinary wall, and supported stretches this short between two
/// overhangs as overhang, so speed and fan do not switch back and forth.
const MIN_OVERHANG_RUN: f64 = 1.0;

/// The shares of the line width hanging over the edge of the layer below
/// beyond which a wall is in the next overhang band ([`Path::overhang`]):
/// the quarters of the line, the first starting at a tenth.
const OVERHANG_BANDS: [f64; 4] = [0.1, 0.25, 0.5, 0.75];

/// What [`split_overhangs`] works out for a wall, by the settings of its
/// object.
#[derive(Debug, Clone, Copy)]
struct Overhangs {
    /// Whether parts of it become overhang walls (`None`: no), and whether
    /// those that hang free entirely get a kind of their own.
    kinds: Option<bool>,
    /// Whether the overhang band of its parts is worked out.
    bands: bool,
}

/// What a path is for. Determines speed and the label in the G-code.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PathKind {
    /// Loop around the model on the first layer, not touching it.
    Skirt,
    /// Loops attached to the first layer to improve adhesion.
    Brim,
    /// Lines that carry overhangs and are removed after printing.
    Support,
    /// The dense layers of a support right under the surface it carries,
    /// and where it stands on the model (see
    /// `Settings::support_interface_layers`).
    SupportInterface,
    /// The visible outermost wall.
    OuterWall,
    /// Walls behind the outer wall.
    InnerWall,
    /// Lines in gaps between walls, or between the walls and the infill,
    /// too narrow for another wall.
    GapFill,
    /// Dense fill inside the part.
    SolidInfill,
    /// Solid infill of the first layer, on the bed or the raft.
    BottomSurface,
    /// Solid infill with nothing above it: the visible top surface (see
    /// `Settings::top_surface_speed`).
    TopSurface,
    /// Solid infill with nothing below it, spanning from side to side.
    Bridge,
    /// Low-density fill of the interior.
    SparseInfill,
    /// Tower beside the model that an extruder primes into after a tool
    /// change.
    PrimeTower,
    /// A pass with very little material over a top surface to smooth it.
    Ironing,
    /// Part of a wall where more than half the line hangs over the edge of
    /// the layer below (see `Settings::overhang_speed`).
    OverhangWall,
    /// Part of a wall that hangs over the edge of the layer below entirely
    /// (see `Settings::overhang_speed_full`).
    OverhangWallFull,
}

/// [`Path::object`] of a path that belongs to no single object.
pub const NO_OBJECT: u32 = u32::MAX;

/// A continuous extrusion.
#[derive(Debug, Clone, PartialEq)]
pub struct Path {
    /// Purpose of the path.
    pub kind: PathKind,
    /// Points to visit, in order.
    pub points: Vec<Point>,
    /// Whether the path returns to its first point after the last one.
    pub closed: bool,
    /// Whether the move from the end of the previous path to the start of
    /// this one stays over the part and off the top surface already printed
    /// on the layer, so that it needs no retraction.
    pub travel_inside: bool,
    /// Extruder that prints the path, counted from 0.
    pub extruder: u32,
    /// Object on the plate the path belongs to, counted from 0 in the order
    /// the objects were given; [`NO_OBJECT`] for skirt, brim, supports and
    /// the prime tower, and for a path outside every object's part of its
    /// layer.
    pub object: u32,
    /// Width of the extruded line in millimetres where it differs from the
    /// line width setting: lines along the middle of regions too narrow for
    /// a wall loop (up to two line widths wide).
    pub width: Option<f64>,
    /// Height of the extruded line in millimetres where it differs from
    /// that of its layer: sparse infill combined over several layers (see
    /// `Settings::infill_combination`), which gets their material, and the
    /// lines of objects with layers of their own printed next to others
    /// (see [`generate_plate_with_own_settings`]).
    pub height: Option<f64>,
    /// Corners the travel to this path goes round, between the end of the
    /// previous path and the start of this one; empty for a straight move
    /// (see `Settings::avoid_crossing_walls`). Without `travel_inside` the
    /// travel hops over open air from one island to another on its way and
    /// the nozzle retracts before it.
    pub travel: Vec<Point>,
    /// Whether the closed wall hangs over the edge of the layer below by
    /// more than `Settings::scarf_overhang_threshold` of its width
    /// somewhere, so it gets no scarf joint; only worked out with
    /// `Settings::seam_slope_conditional` and false otherwise.
    pub hanging: bool,
    /// How much of the line width of a wall hangs over the edge of the
    /// layer below, in quarters: 0 for a tenth or less, 1 up to a quarter,
    /// 2 up to half, 3 up to three quarters, 4 for more (see
    /// `Settings::overhang_1_4_speed`). Only worked out where a wall has
    /// a speed for one of these bands, and 0 otherwise.
    pub overhang: u8,
    /// For an open piece of a closed wall that the overhang speeds cut up:
    /// the length in millimetres of that wall, so that its pieces still
    /// print as a small loop (see `Settings::small_perimeter_speed`).
    /// `None` for every other path.
    pub loop_length: Option<f64>,
}

impl Path {
    /// Extruded length in millimetres.
    pub fn length(&self) -> f64 {
        line_length(&self.points, self.closed)
    }
}

/// Length of a line through `points`, back to the first one if `closed`.
fn line_length(points: &[Point], closed: bool) -> f64 {
    let open: f64 = points.windows(2).map(|w| distance(w[0], w[1])).sum();
    match (closed, points.first(), points.last()) {
        (true, Some(&first), Some(&last)) => open + distance(last, first),
        _ => open,
    }
}

/// All paths of one layer, in printing order.
#[derive(Debug, Clone, PartialEq)]
pub struct Layer {
    /// Height of the nozzle above the bed while printing this layer.
    pub z: f64,
    /// Thickness of this layer.
    pub height: f64,
    /// Paths in printing order.
    pub paths: Vec<Path>,
    /// Vase mode: the outer wall of every island rises from the height of
    /// the layer below to `z` as it goes round (see `Settings::spiral_vase`
    /// and [`Layer::rises`]). Cleared on layers of vase mode that print
    /// flat, because they hold more than closed outer walls.
    pub spiral: bool,
}

impl Layer {
    /// Whether the G-code writer prints this layer rising: a layer of vase
    /// mode whose paths are all closed outer walls, one loop for every
    /// island. Each of them rises from the height of the layer below to
    /// `z`; between them the nozzle travels and goes down again.
    pub fn rises(&self) -> bool {
        self.spiral && vase::loops_only(&self.paths)
    }
}

/// The complete print, layer by layer from the bed up.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Toolpaths {
    /// Layers from bottom to top. With `Settings::sequential_print` the
    /// layers of every object follow those of the object printed before;
    /// a layer no higher than the one before it starts the next object.
    pub layers: Vec<Layer>,
    /// The settings of every object on the plate, counted like
    /// [`Path::object`], where an object prints with speeds,
    /// accelerations, fan, flow ratio or retraction of its own (see
    /// [`OBJECT_SETTINGS`]); empty if every object prints with the
    /// plate's. Every path of an object then has its object set.
    pub object_settings: Vec<Settings>,
    /// The settings of height ranges of objects (see [`HeightRange`]) whose
    /// speeds, accelerations, fan, flow ratio or retraction differ from
    /// those of their object, in the order of the objects and their
    /// ranges; empty if no range changes them. Every path of an object
    /// then has its object set.
    pub range_settings: Vec<ObjectRange>,
}

/// The settings that the layers of a height range of an object print with,
/// for the G-code writer (see [`Toolpaths::range_settings`]).
#[derive(Debug, Clone, PartialEq)]
pub struct ObjectRange {
    /// The object, counted like [`Path::object`].
    pub object: u32,
    /// Height above the bed where the range starts, in millimetres: the
    /// range holds the layers whose middle lies at least this high.
    pub from: f64,
    /// Height above the bed where the range ends, in millimetres: the
    /// range holds the layers whose middle lies lower.
    pub to: f64,
    /// The settings of the object with the speeds, accelerations, fan,
    /// flow ratio and retraction of the range.
    pub settings: Settings,
}

impl Toolpaths {
    /// The settings `path` prints with by its object alone: those of its
    /// object from [`Toolpaths::object_settings`], `plate` for paths of no
    /// object and without settings of objects. Height ranges are left out;
    /// [`Toolpaths::settings_on`] takes them into account.
    pub fn settings_of<'a>(&'a self, path: &Path, plate: &'a Settings) -> &'a Settings {
        settings_of(&self.object_settings, path, plate)
    }

    /// The settings `path` on `layer` prints with: those of the last height
    /// range of its object ([`Toolpaths::range_settings`]) that holds the
    /// middle of the layer, otherwise as [`Toolpaths::settings_of`].
    pub fn settings_on<'a>(
        &'a self,
        path: &Path,
        layer: &Layer,
        plate: &'a Settings,
    ) -> &'a Settings {
        let z = layer.z - layer.height / 2.0;
        settings_at(&self.object_settings, &self.range_settings, path, z, plate)
    }

    /// Every set of settings that some path may print with besides
    /// `plate`: those of the objects and of their height ranges.
    pub fn own_settings(&self) -> impl Iterator<Item = &Settings> {
        self.object_settings
            .iter()
            .chain(self.range_settings.iter().map(|r| &r.settings))
    }
}

/// [`Toolpaths::settings_on`] with the settings of the objects `table` and
/// of their height ranges `ranges`, for a layer whose middle lies `z` above
/// the bed (where it was cut).
fn settings_at<'a>(
    table: &'a [Settings],
    ranges: &'a [ObjectRange],
    path: &Path,
    z: f64,
    plate: &'a Settings,
) -> &'a Settings {
    ranges
        .iter()
        .rev()
        .find(|r| r.object == path.object && r.from <= z && z < r.to)
        .map_or_else(|| settings_of(table, path, plate), |r| &r.settings)
}

/// [`Toolpaths::settings_of`] with the settings of the objects `table`.
fn settings_of<'a>(table: &'a [Settings], path: &Path, plate: &'a Settings) -> &'a Settings {
    usize::try_from(path.object)
        .ok()
        .and_then(|object| table.get(object))
        .unwrap_or(plate)
}

/// Why toolpaths could not be generated.
#[derive(Debug, Clone, PartialEq)]
pub enum FdmError {
    /// The mesh has no triangles.
    EmptyModel,
    /// The model does not fit the build volume.
    TooLarge {
        /// Model size in X, Y, Z.
        model: [f64; 3],
        /// Build volume in X, Y, Z.
        volume: [f64; 3],
    },
    /// The model is lower than the first layer, or slicing produced no
    /// printable area.
    NothingToPrint,
    /// The caller asked to stop.
    Cancelled,
    /// An object placed as given reaches over the edge of the bed.
    OutsideBed {
        /// Index of the object in the list, counted from 0.
        object: usize,
        /// Smallest X and Y, then largest X and Y of the object.
        footprint: [f64; 4],
        /// Bed size in X and Y.
        bed: [f64; 2],
    },
    /// With `Settings::sequential_print`, two objects stand closer together
    /// than `extruder_clearance_radius`, so the print head would hit the one
    /// printed first.
    ObjectsTooClose {
        /// Indices of the two objects in the list, counted from 0.
        objects: [usize; 2],
        /// The clearance asked for, in millimetres.
        clearance: f64,
    },
    /// With `Settings::sequential_print`, an object that is not the last
    /// one printed is taller than `gantry_height`, and either taller than
    /// `lid_height` or in the way of the gantry rod, so the gantry would
    /// hit it while another one prints.
    ObjectTooTall {
        /// Index of the object in the list, counted from 0.
        object: usize,
        /// Height of the object in millimetres.
        height: f64,
        /// The gantry height, in millimetres.
        gantry: f64,
    },
}

impl fmt::Display for FdmError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyModel => write!(f, "the model contains no geometry"),
            Self::TooLarge { model, volume } => write!(
                f,
                "model ({:.1} x {:.1} x {:.1} mm) does not fit the build volume ({:.1} x {:.1} x {:.1} mm)",
                model[0], model[1], model[2], volume[0], volume[1], volume[2]
            ),
            Self::NothingToPrint => write!(
                f,
                "nothing to print: the model is lower than the first layer or has no printable area"
            ),
            Self::Cancelled => write!(f, "slicing was cancelled"),
            Self::OutsideBed {
                object,
                footprint: [x0, y0, x1, y1],
                bed,
            } => write!(
                f,
                "object {} reaches over the edge of the bed: it spans X {x0:.1} to {x1:.1} and Y {y0:.1} to {y1:.1} mm, the bed {:.1} x {:.1} mm",
                object + 1,
                bed[0],
                bed[1]
            ),
            Self::ObjectsTooClose {
                objects: [a, b],
                clearance,
            } => write!(
                f,
                "objects {} and {} stand closer together than extruder_clearance_radius ({clearance:.1} mm); move them apart to print them one after the other",
                a + 1,
                b + 1
            ),
            Self::ObjectTooTall {
                object,
                height,
                gantry,
            } => write!(
                f,
                "object {} ({height:.1} mm) is taller than gantry_height ({gantry:.1} mm), and it cannot be printed last or out of the way of the gantry rod in Y (see lid_height); print the objects together, lower them or move them apart in Y",
                object + 1
            ),
        }
    }
}

impl std::error::Error for FdmError {}

impl slicer_core::Diagnose for FdmError {
    fn code(&self) -> &'static str {
        match self {
            Self::EmptyModel => "slicing.empty_model",
            Self::TooLarge { .. } => "slicing.too_large",
            Self::NothingToPrint => "slicing.nothing_to_print",
            Self::Cancelled => "slicing.cancelled",
            Self::OutsideBed { .. } => "slicing.outside_bed",
            Self::ObjectsTooClose { .. } => "slicing.objects_too_close",
            Self::ObjectTooTall { .. } => "slicing.object_too_tall",
        }
    }

    fn context(&self) -> Vec<(&'static str, String)> {
        match self {
            Self::TooLarge { model, volume } => {
                let text = |v: &[f64; 3]| format!("{:.3} x {:.3} x {:.3}", v[0], v[1], v[2]);
                vec![("model_size", text(model)), ("build_volume", text(volume))]
            }
            Self::OutsideBed {
                object,
                footprint: f,
                bed,
            } => vec![
                ("object", (object + 1).to_string()),
                (
                    "footprint",
                    format!("{:.3} {:.3} {:.3} {:.3}", f[0], f[1], f[2], f[3]),
                ),
                ("bed_size", format!("{:.3} x {:.3}", bed[0], bed[1])),
            ],
            Self::ObjectsTooClose {
                objects: [a, b],
                clearance,
            } => vec![
                ("objects", format!("{} {}", a + 1, b + 1)),
                ("clearance", format!("{clearance:.3}")),
            ],
            Self::ObjectTooTall {
                object,
                height,
                gantry,
            } => vec![
                ("object", (object + 1).to_string()),
                ("height", format!("{height:.3}")),
                ("gantry_height", format!("{gantry:.3}")),
            ],
            _ => Vec::new(),
        }
    }
}

/// Slices `mesh` and generates toolpaths. The model is centred on the bed
/// and placed on it.
pub fn generate(mesh: &Mesh, settings: &Settings) -> Result<Toolpaths, FdmError> {
    generate_reporting(mesh, settings, &mut Diagnostics::new())
}

/// Like [`generate`], and collects warnings about the mesh and about
/// geometry that could not be printed faithfully.
pub fn generate_reporting(
    mesh: &Mesh,
    settings: &Settings,
    diagnostics: &mut Diagnostics,
) -> Result<Toolpaths, FdmError> {
    generate_cancellable(mesh, settings, diagnostics, &AtomicBool::new(false))
}

/// Like [`generate_reporting`], and gives up with [`FdmError::Cancelled`]
/// soon after `stop` is set.
// ponytail: looked at between the steps and before every layer of the two
// longest ones. Cutting the mesh runs to its end; on a large model that can
// be a second or two.
pub fn generate_cancellable(
    mesh: &Mesh,
    settings: &Settings,
    diagnostics: &mut Diagnostics,
    stop: &AtomicBool,
) -> Result<Toolpaths, FdmError> {
    generate_with_progress(mesh, settings, diagnostics, stop, &Progress::new())
}

/// Like [`generate_cancellable`], and reports how far it has got in
/// `progress`, up to the end of [`Step::Ordering`]; writing the G-code is
/// the last step.
pub fn generate_with_progress(
    mesh: &Mesh,
    settings: &Settings,
    diagnostics: &mut Diagnostics,
    stop: &AtomicBool,
    progress: &Progress,
) -> Result<Toolpaths, FdmError> {
    let objects = std::slice::from_ref(mesh);
    generate_plate_with_progress(
        objects,
        Placement::Centre,
        settings,
        diagnostics,
        stop,
        progress,
    )
}

/// Slices several objects on one build plate and generates toolpaths, like
/// [`generate_with_progress`] does for one. `placement` says where the
/// objects go; [`arrange`] finds positions for [`Placement::AsGiven`].
/// Objects whose outlines overlap seen from above are reported and printed
/// as one.
pub fn generate_plate(
    objects: &[Mesh],
    placement: Placement,
    settings: &Settings,
    diagnostics: &mut Diagnostics,
    stop: &AtomicBool,
) -> Result<Toolpaths, FdmError> {
    let progress = Progress::new();
    generate_plate_with_progress(objects, placement, settings, diagnostics, stop, &progress)
}

/// Like [`generate_plate`], and reports how far it has got in `progress`.
pub fn generate_plate_with_progress(
    objects: &[Mesh],
    placement: Placement,
    settings: &Settings,
    diagnostics: &mut Diagnostics,
    stop: &AtomicBool,
    progress: &Progress,
) -> Result<Toolpaths, FdmError> {
    let own = [];
    generate_plate_with_object_settings(
        objects,
        &own,
        placement,
        settings,
        diagnostics,
        stop,
        progress,
    )
}

/// Like [`generate_plate_with_progress`], and object `i` prints with its
/// own settings `own[i]` where given: its walls, top and bottom shells,
/// infill and whether it gets supports follow the keys in
/// [`OBJECT_SETTINGS`] (see [`object_settings`]). All other settings of
/// `own[i]` are ignored; the first layer, skirt, brim, the shape of
/// supports, speeds and travel are those of `settings` for the whole
/// plate. Objects with layer settings of their own (`layer_height`,
/// `adaptive_layers`, `adaptive_layer_quality`, `layer_height_max_change`)
/// print with layers of their own (see
/// [`generate_plate_with_own_settings`]). Objects
/// without own settings, or with values equal to the plate's, print
/// exactly as with [`generate_plate_with_progress`].
///
/// With `Settings::sequential_print` and more than one object, every object
/// is generated on its own and its layers follow those of the object before
/// (see [`Toolpaths`]).
pub fn generate_plate_with_object_settings(
    objects: &[Mesh],
    own: &[Option<Settings>],
    placement: Placement,
    settings: &Settings,
    diagnostics: &mut Diagnostics,
    stop: &AtomicBool,
    progress: &Progress,
) -> Result<Toolpaths, FdmError> {
    let own = OwnSettings {
        objects: own,
        ..OwnSettings::default()
    };
    generate_plate_with_own_settings(
        objects,
        own,
        placement,
        settings,
        diagnostics,
        stop,
        progress,
    )
}

/// Settings of their own for the objects on a plate, counted like the
/// objects.
#[derive(Debug, Clone, Copy, Default)]
pub struct OwnSettings<'a> {
    /// The settings of object `i` over its whole height, if it has its
    /// own (see [`generate_plate_with_object_settings`]); objects beyond
    /// the end of the slice have none.
    pub objects: &'a [Option<Settings>],
    /// The height ranges of object `i` (see [`HeightRange`]), over its
    /// settings; objects beyond the end of the slice have none.
    pub ranges: &'a [Vec<HeightRange>],
    /// The modifiers of object `i` (see [`Modifier`]), over its settings
    /// and height ranges; objects beyond the end of the slice have none.
    pub modifiers: &'a [Vec<Modifier>],
    /// The negative volumes of object `i`: meshes in the same coordinates
    /// as the mesh of their object, moved with it when it is put on the
    /// bed, whose volume is cut out of the object (see
    /// [`generate_plate_with_own_settings`]); objects beyond the end of the
    /// slice have none. Only the first [`MAX_NEGATIVES`] of an object
    /// count.
    pub negatives: &'a [Vec<Mesh>],
    /// The support blockers and enforcers of object `i` (see
    /// [`SupportVolume`]); objects beyond the end of the slice have none.
    pub support_volumes: &'a [Vec<SupportVolume>],
}

/// Like [`generate_plate_with_object_settings`] with `own.objects`, and the
/// layers of object `i` whose middle lies in one of its height ranges
/// `own.ranges[i]` print with the settings of that range over those of the
/// object (see [`range_settings`]; only the keys of [`RANGE_SETTINGS`]
/// count). A height range belongs to the region of its object on every
/// layer, so top and bottom shells are found across the borders of ranges
/// as without them: a range does not start or end a surface. The speeds,
/// accelerations, fan, flow ratio and retraction of a range reach only the
/// G-code writer ([`Toolpaths::range_settings`], looked up by object and
/// layer with [`Toolpaths::settings_on`]). Objects without ranges, or with
/// ranges that change nothing, print exactly as with
/// [`generate_plate_with_object_settings`]. Vase mode leaves the ranges
/// out like the settings of objects.
///
/// The layer height of a range (`layer_height`) sets the height of the
/// layers of its object between its bounds: every stretch between the
/// bounds of such ranges gets as few layers as are needed for none to be
/// thicker than its layer height, all equally thick, so a layer never
/// crosses a bound; above the last bound the layers are as without
/// ranges. With adaptive layers the ranges keep their layer height and the
/// layers outside them are adaptive; `layer_height_max_change` spreads
/// changes of the layer height over several layers.
///
/// Objects whose layers are planned differently (by their own layer
/// settings, see [`generate_plate_with_object_settings`], or the layer
/// heights of their ranges) print together with layers of their own: the
/// objects of every such stack are generated as if they stood alone on the
/// plate, and the layers of all stacks are merged by height. Every printed
/// layer lies where some stack has a layer, and every object prints only
/// on the layers of its own stack, with lines as thick as its own layers
/// ([`Path::height`]); the first layer is the plate's for all. The skirt
/// goes once around all objects; brim and supports are those of every
/// stack, a raft and a prime tower serve all stacks. Where that cannot be
/// done (a raft with several extruders, a draft shield, or objects of different stacks overlapping seen from above),
/// all objects share the layers of the plate: the layer heights of ranges
/// reach the other objects too (`slicing.range_layer_height_plate`) and
/// the layer settings of objects are left out
/// (`slicing.object_layer_height_plate`). XY compensation follows the
/// objects and their ranges on every layer.
///
/// Inside the modifiers `own.modifiers[i]` of object `i`, which are not
/// printed, its layers print with the modifier's settings over those of
/// the object and its ranges (see [`MODIFIER_SETTINGS`] for which settings
/// and how the region of the object is split). Objects without modifiers,
/// or with modifiers that change nothing, print exactly as without them.
///
/// The negative volumes `own.negatives[i]` of object `i` are cut out of it
/// on every layer right after slicing, before anything else: walls go
/// round the cut, top and bottom surfaces form at it, and an opening
/// facing down counts as an overhang that gets supports where supports are
/// on. A negative volume reaches only its own object. Layers it cuts away
/// whole stay empty; a plate cut away entirely fails like an empty one.
/// They count in vase mode too. Plates without negative volumes print
/// exactly as without them.
///
/// The support blockers and enforcers `own.support_volumes[i]` of object
/// `i` take overhangs out of the supports or add them (see
/// [`SupportVolumeKind`]); vase mode leaves them out.
// ponytail: layer heights, adaptive layers and the checks of the plate
// (size, bed, overlap) still see the whole objects; only what is printed
// follows the cut.
pub fn generate_plate_with_own_settings(
    objects: &[Mesh],
    own: OwnSettings,
    placement: Placement,
    settings: &Settings,
    diagnostics: &mut Diagnostics,
    stop: &AtomicBool,
    progress: &Progress,
) -> Result<Toolpaths, FdmError> {
    generate_plate_or_plan(
        objects,
        own,
        placement,
        settings,
        diagnostics,
        stop,
        progress,
        false,
    )
}

/// A layer as slicing prints it: the height of its top above the bed and
/// how thick it is, as in [`Layer`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PlannedLayer {
    /// The height of the top of the layer.
    pub z: f64,
    /// How thick the layer is.
    pub height: f64,
}

/// The layers [`generate_plate_with_own_settings`] prints the plate with,
/// raft included, without generating their paths: the same layer heights,
/// adaptive layers, height ranges and layers of objects of their own, and
/// the same errors and warnings up to there. Where the objects cannot print
/// with layers of their own, the plan has the shared layers slicing takes
/// (and the warning `slicing.object_layer_height_plate`).
// ponytail: like slicing, the plan has no raft where nothing stands on the
// first layer; with supports on or enforced it takes them to reach down,
// and it does not see an XY compensation that empties the first layer.
pub fn plan_layers(
    objects: &[Mesh],
    own: OwnSettings,
    placement: Placement,
    settings: &Settings,
    diagnostics: &mut Diagnostics,
) -> Result<Vec<PlannedLayer>, FdmError> {
    let stop = AtomicBool::new(false);
    let toolpaths = generate_plate_or_plan(
        objects,
        own,
        placement,
        settings,
        diagnostics,
        &stop,
        &Progress::new(),
        true,
    )?;
    Ok((toolpaths.layers.iter())
        .map(|layer| PlannedLayer {
            z: layer.z,
            height: layer.height,
        })
        .collect())
}

/// Checks a plate before it is sliced, as [`generate_plate_with_own_settings`]
/// would: the same repair warnings (`mesh.*`) in `diagnostics` and the same
/// errors (an empty model, one too large for the printer, settings of
/// objects that cannot print) with the same codes and context, without
/// generating paths. It plans the layers ([`plan_layers`]). A plate with
/// nothing left to print, too flat for one layer or cut away by its
/// negative volumes, gives `slicing.nothing_to_print`; only for negative
/// volumes are the layers cut.
// ponytail: an XY compensation that shrinks every layer to nothing passes;
// the meshes are repaired again when the plate is sliced.
pub fn check_plate(
    objects: &[Mesh],
    own: OwnSettings,
    placement: Placement,
    settings: &Settings,
    diagnostics: &mut Diagnostics,
) -> Result<(), FdmError> {
    plan_layers(objects, own, placement, settings, diagnostics).map(|_| ())
}

/// [`generate_plate_with_own_settings`]; with `plan` only the layers,
/// without paths (see [`plan_layers`]).
#[allow(clippy::too_many_arguments)]
pub(crate) fn generate_plate_or_plan(
    objects: &[Mesh],
    own: OwnSettings,
    placement: Placement,
    settings: &Settings,
    diagnostics: &mut Diagnostics,
    stop: &AtomicBool,
    progress: &Progress,
    plan: bool,
) -> Result<Toolpaths, FdmError> {
    if settings.sequential_print && objects.len() > 1 {
        return sequential::generate(
            objects,
            own,
            placement,
            settings,
            diagnostics,
            stop,
            progress,
            plan,
        );
    }
    let mut shared = Shared {
        plan,
        ..Shared::default()
    };
    if settings.spiral_vase {
        // Vase mode leaves the settings of objects out.
        return generate_together(
            objects,
            own,
            placement,
            settings,
            diagnostics,
            stop,
            progress,
            &mut shared,
        );
    }
    let stacks = objects::stacks(objects.len(), own.objects, own.ranges, settings);
    let obstacle = match stacks.as_slice() {
        [] | [_] => None,
        _ => match stacks::obstacle(objects, &stacks, settings) {
            None => {
                return stacks::generate(
                    objects,
                    own,
                    placement,
                    settings,
                    &stacks,
                    diagnostics,
                    stop,
                    progress,
                    plan,
                );
            }
            obstacle => obstacle,
        },
    };
    // A single stack takes the layers of its objects; where several cannot
    // be printed, all objects take the plate's (and its ranges with layer
    // heights reach the whole plate).
    let layers = match (stacks.as_slice(), obstacle) {
        ([only], _) => &only.settings,
        (_, Some(reason)) => {
            if stacks
                .iter()
                .any(|stack| objects::with_layers(settings, &stack.settings) != *settings)
            {
                diagnostics.push(
                    Diagnostic::warning(
                        "slicing.object_layer_height_plate",
                        format!(
                            "objects with layer heights of their own cannot print with layers of their own on this plate ({reason}); all objects print with the layer heights of the plate"
                        ),
                    )
                    .with("reason", reason),
                );
            }
            settings
        }
        _ => settings,
    };
    let plate = objects::with_layers(settings, layers);
    let own_objects: Vec<Option<Settings>> = own
        .objects
        .iter()
        .map(|o| o.as_ref().map(|o| objects::with_layers(o, layers)))
        .collect();
    let own = OwnSettings {
        objects: &own_objects,
        ..own
    };
    generate_together(
        objects,
        own,
        placement,
        &plate,
        diagnostics,
        stop,
        progress,
        &mut shared,
    )
}

/// What objects printed with layers of their own (see [`stacks`]) share
/// with the other stacks of the plate.
#[derive(Debug, Default)]
pub(crate) struct Shared {
    /// Points the skirt goes around too: the first layers of the objects
    /// of the other stacks.
    pub(crate) around: Vec<Point>,
    /// The prime tower of the merged stacks: the draft shield goes around
    /// it, the skirt only where it would run over it.
    pub(crate) tower: Shapes,
    /// With a raft laid once under all stacks, how much higher the model
    /// goes on it ([`raft::lift`] with the layers of the plate): the
    /// layers of the model are then neither lifted nor given a raft here.
    pub(crate) raft_lift: Option<f64>,
    /// With `raft_lift`, where the raft would lie under these objects and
    /// the extruders that would print it; `None` if nothing stands on it.
    pub(crate) raft: Option<(Shapes, raft::Tools)>,
    /// Whether only the layers are wanted, without paths (see
    /// [`plan_layers`]).
    pub(crate) plan: bool,
}

/// [`generate_plate_with_own_settings`] for objects that print together
/// layer by layer, all with the layers of `settings`, sharing skirt and
/// raft with other stacks as `shared` says.
#[allow(clippy::too_many_arguments)]
fn generate_together(
    objects: &[Mesh],
    own: OwnSettings,
    placement: Placement,
    settings: &Settings,
    diagnostics: &mut Diagnostics,
    stop: &AtomicBool,
    progress: &Progress,
    shared: &mut Shared,
) -> Result<Toolpaths, FdmError> {
    let stopped = || stop.load(Ordering::Relaxed);
    let negative_list = own.negatives;
    // A raft takes the skirt and replaces brim and elephant foot
    // compensation: the model's first layer lies on the raft, not the bed.
    // A draft shield goes on up around the raft.
    let raft_settings = settings;
    let on_raft;
    let settings = if settings.raft_layers > 0 {
        on_raft = Settings {
            skirt_loops: if settings.draft_shield {
                settings.skirt_loops
            } else {
                0
            },
            brim_width: 0.0,
            elephant_foot_compensation: 0.0,
            ..settings.clone()
        };
        &on_raft
    } else {
        settings
    };
    // Vase mode prints one wall and nothing inside or on top, the same for
    // every object.
    let vase;
    let (settings, own, ranges, modifier_list, support_volumes) = if settings.spiral_vase {
        vase = Settings {
            wall_loops: 1,
            top_layers: 0,
            infill_density: 0.0,
            supports: false,
            ..settings.clone()
        };
        (&vase, &[][..], &[][..], &[][..], &[][..])
    } else {
        (
            settings,
            own.objects,
            own.ranges,
            own.modifiers,
            own.support_volumes,
        )
    };
    // Objects with equal settings and height ranges form a group. With a
    // single group its settings are those of the whole plate.
    let (groups, membership) = objects::groups(objects.len(), own, ranges, settings);
    // The modifiers that change anything, cut once the layers are known.
    let mut modifiers = objects::modifier_groups(modifier_list, &groups, &membership);
    // Speeds of objects and their ranges only reach the writer, through
    // these tables.
    let (object_settings, range_settings) =
        objects::speed_table(objects.len(), own, ranges, settings);
    // Layer heights of ranges reach the whole plate.
    let (layer_ranges, disagree) = objects::layer_height_ranges(objects.len(), ranges, settings);
    let plate_settings = settings;
    let several = objects::Group::plain(settings.clone());
    let single = match groups.as_slice() {
        [only] => only,
        _ => &several,
    };
    let settings = &single.settings;
    let any_supports = objects::any_setting(&groups, &modifiers, |s| s.supports);
    let aligned = objects::any_setting(&groups, &modifiers, |s| {
        s.seam_position == SeamPosition::Aligned
    });
    // Enforcers make supports where the settings have none.
    let enforcing = support_volumes::enforcing(support_volumes, objects);
    // Turning triangles and shells, removing degenerate and repeated
    // triangles, closing holes, and saying what is left.
    progress.start(Step::Preparing, 1);
    plate::check(objects, placement, settings, diagnostics)?;
    let mut mesh = plate::merge(objects, placement);
    mesh.repair(DEGENERATE_HEIGHT).report(diagnostics);
    progress.advance();
    let count = settings.extruder_count;
    // Modifiers that give the part of their object inside them to an
    // extruder of their own; they count among the extruders asked for.
    let mut coloured = objects::extruder_modifiers(modifier_list);
    let asked = |mesh: &Mesh, coloured: &[(usize, usize, u32)]| {
        let mut used = mesh.used_extruders();
        if !coloured.is_empty() {
            used.extend(coloured.iter().map(|&(_, _, e)| e));
            used.sort_unstable();
            used.dedup();
        }
        used
    };
    let mut used = asked(&mesh, &coloured);
    // Objects asking for an extruder the printer does not have print with
    // the first one.
    let missing: Vec<String> = used
        .iter()
        .filter(|&&e| count > 1 && e >= count)
        .map(|e| (e + 1).to_string())
        .collect();
    if !missing.is_empty() {
        diagnostics.push(
            Diagnostic::warning(
                "slicing.missing_extruder",
                format!(
                    "objects of the model ask for extruder(s) {}, but the printer has {count} (extruder_count); they are printed with extruder 1",
                    missing.join(", ")
                ),
            )
            .with("extruders", missing.join(" "))
            .with("extruder_count", count),
        );
        for e in &mut mesh.extruders {
            if *e >= count {
                *e = 0;
            }
        }
        coloured.retain(|&(_, _, e)| e < count);
        used = asked(&mesh, &coloured);
    }
    // Changes to another extruder at heights (`extruder_changes`) need a
    // printer with that many.
    let mut changes = settings.extruder_change_list().unwrap_or_default();
    if changes.iter().any(|&(_, e)| e >= count) {
        diagnostics.push(
            Diagnostic::warning(
                "slicing.extruder_changes_ignored",
                format!(
                    "extruder_changes names extruders the printer does not have (extruder_count {count}); those changes are left out"
                ),
            )
            .with("extruder_count", count),
        );
        changes.retain(|&(_, e)| e < count);
    }
    for &(_, e) in &changes {
        if !used.contains(&e) {
            used.push(e);
        }
    }
    used.sort_unstable();
    // With one extruder it prints everything, the lowest one the model asks
    // for. Otherwise this one prints skirt and brim, and supports unless
    // `support_extruder` names another one.
    let extruder = used.first().copied().unwrap_or(0);
    if used.len() > 1 && count == 1 {
        let list: Vec<String> = used.iter().map(|e| (e + 1).to_string()).collect();
        diagnostics.push(
            Diagnostic::warning(
                "slicing.multiple_extruders",
                format!(
                    "the objects of the model ask for extruders {}; the printer has one extruder (extruder_count), everything is printed with extruder {}",
                    list.join(", "),
                    extruder + 1
                ),
            )
            .with("extruders", list.join(" "))
            .with("extruder", extruder + 1),
        );
    }
    // The extruders of supports and of their interface, which print the
    // raft too.
    let rafted = raft_settings.raft_layers > 0;
    let mut pick = |key: &str, setting: u32, fallback: u32| -> u32 {
        if setting == 0 || !(any_supports || enforcing || rafted) {
            return fallback;
        }
        if setting > count {
            diagnostics.push(
                Diagnostic::warning(
                    "slicing.missing_support_extruder",
                    format!(
                        "{key} asks for extruder {setting}, but the printer has {count} (extruder_count); it is printed with extruder {}",
                        fallback + 1
                    ),
                )
                .with("key", key)
                .with("extruder", setting)
                .with("extruder_count", count),
            );
            return fallback;
        }
        if count > 1 { setting - 1 } else { fallback }
    };
    let support_tool = pick("support_extruder", settings.support_extruder, extruder);
    let interface_tool = pick(
        "support_interface_extruder",
        settings.support_interface_extruder,
        support_tool,
    );
    for (key, number) in features::named(settings) {
        if number > count {
            diagnostics.push(
                Diagnostic::warning(
                    "slicing.missing_feature_extruder",
                    format!(
                        "{key} asks for extruder {number}, but the printer has {count} (extruder_count); the extruder of the object prints it"
                    ),
                )
                .with("key", key)
                .with("extruder", number)
                .with("extruder_count", count),
            );
        }
    }
    let (min, max) = mesh.bounds().ok_or(FdmError::EmptyModel)?;
    let size = [max[0] - min[0], max[1] - min[1], max[2] - min[2]];
    let volume = [
        settings.bed_size_x,
        settings.bed_size_y,
        settings.max_print_height,
    ];
    let lift = shared.raft_lift.unwrap_or_else(|| raft::lift(settings));
    if (0..3).any(|a| size[a] + if a == 2 { lift } else { 0.0 } > volume[a] + 1e-6) {
        return Err(FdmError::TooLarge {
            model: [size[0], size[1], size[2] + lift],
            volume,
        });
    }
    let shift = match placement {
        Placement::Centre => Some([
            volume[0] / 2.0 - (min[0] + max[0]) / 2.0,
            volume[1] / 2.0 - (min[1] + max[1]) / 2.0,
            -min[2],
        ]),
        // Every object is on the bed already.
        Placement::AsGiven => None,
    };
    if let Some(shift) = shift {
        mesh.translate(shift);
    }

    if !layer_ranges.is_empty() && disagree {
        diagnostics.push(Diagnostic::warning(
            "slicing.range_layer_height_plate",
            "the layer height of a height range sets the layers of the whole plate, so it reaches the other objects at that height too",
        ));
    }
    // Without adaptive layers or layer heights of ranges layer i ends at
    // first_layer_height + i * layer_height. Every layer is cut at its
    // mid-height. Adaptive layers together with ranges, or either with a
    // limit on the change from one layer to the next, take the smooth plan.
    let ranged = !layer_ranges.is_empty();
    let smooth = settings.adaptive_layers && ranged
        || (settings.adaptive_layers || ranged) && settings.layer_height_max_change > 0.0;
    // Adaptive layers end the support distance below surfaces facing down.
    let gap = adaptive::support_gap(settings, any_supports || enforcing);
    let (tops, heights) = if smooth {
        adaptive::smooth(&mesh, size[2], settings, &layer_ranges, gap)
    } else if settings.adaptive_layers {
        adaptive::plan(&mesh, size[2], settings, gap)
    } else if ranged {
        adaptive::ranged(size[2], settings, &layer_ranges)
    } else {
        let mut tops = Vec::new();
        loop {
            let top = settings.first_layer_height + tops.len() as f64 * settings.layer_height;
            if top > size[2] + 1e-6 {
                break;
            }
            tops.push(top);
        }
        let heights: Vec<f64> = (0..tops.len())
            .map(|i| {
                if i == 0 {
                    settings.first_layer_height
                } else {
                    settings.layer_height
                }
            })
            .collect();
        (tops, heights)
    };
    if shared.plan {
        // Nothing to print shows as slicing would: no layer at all, or
        // negative volumes that take every layer away. Only then, and to
        // see whether a raft has something to carry, are layers cut,
        // without the cost of the rest.
        if tops.is_empty() {
            return Err(FdmError::NothingToPrint);
        }
        let negated = negative_list.iter().any(|list| !list.is_empty());
        let rafted = raft_settings.raft_layers > 0;
        // Whether something stands on the first layer.
        let mut standing = true;
        if negated || rafted {
            let count = if negated { tops.len() } else { 1 };
            let cut_heights: Vec<f64> = (tops.iter().zip(&heights))
                .take(count)
                .map(|(top, h)| top - h / 2.0)
                .collect();
            let slices = slice_mesh_counting(&mesh, &cut_heights, &mut Diagnostics::new(), &|| {});
            let cuts = negatives::cuts(objects, negative_list, placement, shift, &cut_heights);
            let slices = negatives::apply(slices, &cuts);
            if negated && slices.iter().all(Vec::is_empty) {
                return Err(FdmError::NothingToPrint);
            }
            standing =
                slices.first().is_some_and(|first| !first.is_empty()) || any_supports || enforcing;
        }
        let raft = rafted && standing;
        let mut layers: Vec<Layer> = (tops.iter().zip(&heights))
            .map(|(&z, &height)| Layer {
                z,
                height,
                paths: Vec::new(),
                spiral: false,
            })
            .collect();
        // A raft of a plate printed as one goes in here; that under
        // stacks, which only need to know of it, where they are merged.
        if shared.raft_lift.is_some() {
            shared.raft = raft.then(|| {
                let tools = raft::Tools {
                    skirt: extruder,
                    base: support_tool,
                    top: interface_tool,
                };
                (Shapes::new(), tools)
            });
        } else if raft {
            for layer in &mut layers {
                layer.z += lift;
            }
            layers.splice(0..0, raft::planned(raft_settings));
        }
        return Ok(Toolpaths {
            layers,
            object_settings: Vec::new(),
            range_settings: Vec::new(),
        });
    }
    let cut_heights: Vec<f64> = tops
        .iter()
        .zip(&heights)
        .map(|(top, h)| top - h / 2.0)
        .collect();
    progress.start(Step::Cutting, cut_heights.len());
    let slices = slice_mesh_counting(&mesh, &cut_heights, diagnostics, &|| progress.advance());
    // Where painting and seam points put the seams on every layer.
    let seam_marks = seam_paint::layer_marks(
        &mesh,
        &cut_heights,
        &heights,
        &plate_settings.seam_point_list().unwrap_or_default(),
        f64::from(settings.wall_loops + 1) * settings.line_width,
    );
    // The negative volumes are cut out first, so everything below sees the
    // objects with their holes.
    let cuts = negatives::cuts(objects, negative_list, placement, shift, &cut_heights);
    let slices = negatives::apply(slices, &cuts);
    // XY compensation of every group of objects on every layer, by the
    // height of its middle; the plate's (or the single group's) unless
    // some group or height range has its own.
    let plate_compensation = compensation(settings);
    let compensation_of =
        |group: &objects::Group, index: usize| compensation(group.at(cut_heights[index]));
    let own_compensation = groups
        .iter()
        .any(|g| g.any(|s| compensation(s) != plate_compensation));
    let slices = match (own_compensation, groups.as_slice()) {
        (false, _) => compensated(slices, |_| plate_compensation),
        (true, [only]) => compensated(slices, |index| compensation_of(only, index)),
        // The union of the regions of the groups, below.
        (true, _) => slices,
    };
    // With several groups of objects every group gets its own region of
    // every layer, which it prints with its settings.
    let object_regions: Vec<Vec<Shapes>> = if groups.len() > 1 {
        objects::regions(
            objects,
            placement,
            &membership,
            groups.len(),
            shift,
            &cut_heights,
        )
        .into_iter()
        .zip(&groups)
        .map(|(region, group)| {
            let region = negatives::apply(region, &cuts);
            if own_compensation {
                compensated(region, |index| compensation_of(group, index))
            } else {
                compensated(region, |_| plate_compensation)
            }
        })
        .collect()
    } else {
        Vec::new()
    };
    // Grown or shrunk on their own, the groups make up the layers.
    let slices = if own_compensation && groups.len() > 1 {
        parallel_map(slices.len(), |index| {
            object_regions.iter().fold(Shapes::new(), |all, region| {
                polygon::union(&all, &region[index])
            })
        })
    } else {
        slices
    };
    progress.advance();
    if stopped() {
        return Err(FdmError::Cancelled);
    }
    if slices.iter().all(Vec::is_empty) {
        return Err(FdmError::NothingToPrint);
    }
    if !modifiers.is_empty() {
        objects::modifier_areas(
            &mut modifiers,
            objects,
            modifier_list,
            placement,
            shift,
            &cut_heights,
        );
        for modifier in &mut modifiers {
            modifier.area = negatives::apply(std::mem::take(&mut modifier.area), &cuts);
        }
    }
    let masks = support_volumes::masks(support_volumes, objects, placement, shift, &cut_heights);
    // Where only some groups (or some of their height ranges or modifiers)
    // have supports, those only go under them, and only the others are
    // warned about. A single group takes every layer whole.
    let varied =
        groups.len() > 1 || groups.iter().any(|g| !g.ranges.is_empty()) || !modifiers.is_empty();
    let mixed =
        varied && objects::any_setting(&groups, &modifiers, |s| !s.supports) && any_supports;
    let (supported, unsupported) = if mixed {
        let regions = if object_regions.is_empty() {
            std::slice::from_ref(&slices)
        } else {
            object_regions.as_slice()
        };
        let with = |on| objects::with_supports(regions, &groups, &modifiers, &cut_heights, on);
        (Some(with(true)), Some(with(false)))
    } else {
        (None, None)
    };

    // The geometry of a layer depends only on the slices, so all cores work
    // on it. Putting the pieces in printing order depends on where the
    // previous layer ended and happens one layer after the other.
    // What every layer has beyond the layer below. With supports the limit
    // is `support_threshold_angle`, or half a line width (about 50 degrees
    // from vertical at the default layer height); without, only a full line
    // width is worth a warning.
    progress.start(Step::Geometry, slices.len());
    let support_reach = |angle: f64| {
        if angle > 0.0 {
            settings.layer_height / angle.to_radians().tan()
        } else {
            0.5 * settings.line_width
        }
    };
    let (reach, least) = if any_supports || enforcing {
        (support_reach(settings.support_threshold_angle), 0.01)
    } else {
        (settings.line_width, MIN_OVERHANG_AREA)
    };
    // The same angle reaches less far between slices closer together.
    let scaled = |reach: f64, index: usize| {
        if settings.adaptive_layers || ranged {
            reach * (cut_heights[index] - cut_heights[index - 1]) / settings.layer_height
        } else {
            reach
        }
    };
    let reach_at = |index: usize| scaled(reach, index);
    // Groups of objects with an angle of their own for supports: what
    // hangs over the layer below (all objects together) further than their
    // angle allows counts, for each by its own region.
    let own_angles = (any_supports || enforcing)
        && groups.len() > 1
        && object_regions.len() == groups.len()
        && groups
            .iter()
            .any(|g| g.any(|s| s.support_threshold_angle != settings.support_threshold_angle));
    let hanging: Vec<Shapes> = parallel_map(slices.len(), |index| {
        if index == 0 {
            return Vec::new();
        }
        if own_angles {
            let mut all = Shapes::new();
            for (group, region) in groups.iter().zip(&object_regions) {
                let reach = scaled(
                    support_reach(group.at(cut_heights[index]).support_threshold_angle),
                    index,
                );
                let below = polygon::offset(&slices[index - 1], reach);
                all = polygon::union(&all, &polygon::difference(&region[index], &below));
            }
            return polygon::clean(all, least, 0.0);
        }
        let below = polygon::offset(&slices[index - 1], reach_at(index));
        polygon::clean(polygon::difference(&slices[index], &below), least, 0.0)
    });
    let supports = if any_supports || enforcing {
        // Short bridges carry themselves.
        let carried: Vec<Shapes> = parallel_map(slices.len(), |index| {
            let mut carried: Shapes = if any_supports {
                hanging[index]
                    .iter()
                    .filter(|shape| !spans_freely(shape, &slices[index - 1], settings))
                    .cloned()
                    .collect()
            } else {
                Vec::new()
            };
            // What hangs free reaches back to the edge of the layer below, so
            // that the supports of a slope join up from layer to layer
            // instead of leaving strips too thin to print.
            if !carried.is_empty() {
                let grown = polygon::offset(&carried, reach_at(index));
                let grown = polygon::intersection(&grown, &slices[index]);
                carried = polygon::difference(&grown, &slices[index - 1]);
            }
            if let Some(supported) = &supported {
                carried = polygon::intersection(&carried, &supported[index]);
            }
            // Enforcers take bridges too; blockers win over them.
            if let Some(enforced) = masks.as_ref().and_then(|masks| masks.enforced(index)) {
                let inside = polygon::intersection(&hanging[index], enforced);
                carried = polygon::union(&carried, &inside);
            }
            // A support that may come closer to the sides of the model
            // than the strip along a wall that counts as carried by it
            // (soluble supports) carries that strip too.
            if index > 1 && !carried.is_empty() && support_xy_distance(settings) < reach_at(index) {
                carried = up_to_walls(&carried, &slices[index - 2..=index], reach_at(index));
            }
            if let Some(blocked) = masks.as_ref().and_then(|masks| masks.blocked(index)) {
                carried = polygon::difference(&carried, blocked);
            }
            carried
        });
        // Small overhangs on their own carry themselves; painted ones do not.
        let carried = if settings.support_remove_small_overhangs {
            parallel_map(carried.len(), |index| {
                let near = |other: usize| {
                    (carried.get(other))
                        .map(|c| polygon::offset(c, 2.0 * settings.line_width))
                        .unwrap_or_default()
                };
                let (above, below) = (near(index + 1), near(index.wrapping_sub(1)));
                let enforced = masks.as_ref().and_then(|masks| masks.enforced(index));
                (carried[index].iter())
                    .filter(|&shape| {
                        let piece = std::slice::from_ref(shape);
                        let touches = |area: &Shapes| {
                            !area.is_empty()
                                && !polygon::intersection(&piece.to_vec(), area).is_empty()
                        };
                        polygon::area(piece) >= SMALL_OVERHANG_AREA
                            || touches(&above)
                            || touches(&below)
                            || enforced.is_some_and(touches)
                    })
                    .cloned()
                    .collect()
            })
        } else {
            carried
        };
        let blockers = masks.as_ref().and_then(|masks| masks.blockers());
        support_areas(
            &slices,
            &carried,
            &heights,
            &cut_heights,
            blockers,
            settings,
        )
    } else {
        Vec::new()
    };
    // With several extruders every one of them gets its own region: the
    // part of the layer that its objects cover. Where objects of different
    // extruders overlap, the higher extruder takes the overlap, so that a
    // part placed into another one (an inlay, a label) keeps its colour.
    // Where painting decides the extruder, on every layer.
    let mut painted_areas: Vec<Shapes> = Vec::new();
    let extruder_regions: Vec<(u32, Vec<Shapes>)> = if count > 1 && used.len() > 1 {
        // With compensation of their own several groups cut the regions of
        // the extruders to size (see `objects::split`), so these take the
        // most any group grows by and the least any grows its holes by.
        let widest = groups.iter().fold(plate_compensation, |most, group| {
            let mut each = vec![compensation(&group.settings)];
            each.extend(group.ranges.iter().map(|(_, _, s)| compensation(s)));
            each.into_iter()
                .fold(most, |(o, h), (a, b)| (o.max(a), h.min(b)))
        });
        let extruder_compensation = |index: usize| match (own_compensation, groups.as_slice()) {
            (false, _) => plate_compensation,
            (true, [only]) => compensation_of(only, index),
            (true, _) => widest,
        };
        // A body whose triangles ask for several extruders (materials or
        // colours per triangle) goes to the one with most of its surface;
        // the others take the walls and shells under their triangles.
        let depths = painted::Depths {
            side: if settings.mmu_segmented_region_max_width > 0.0 {
                settings.mmu_segmented_region_max_width
            } else {
                f64::from(settings.wall_loops) * settings.line_width
            },
            // As in Orca, beams take the place of the deeper layers.
            interlocking: if settings.interlocking_beam {
                0.0
            } else {
                settings.mmu_segmented_region_interlocking_depth
            },
            top: f64::from(settings.top_layer_count().max(1)) * settings.layer_height,
            bottom: f64::from(settings.bottom_layer_count().max(1)) * settings.layer_height,
        };
        let own = match painted::regions(&mesh, &used, &cut_heights, &depths) {
            Some(regions) => {
                painted_areas = regions.painted;
                regions.own
            }
            None => (used.iter())
                .map(|&e| slice_mesh(&with_extruder(&mesh, e), &cut_heights))
                .collect(),
        };
        let own: Vec<Vec<Shapes>> = own
            .into_iter()
            .map(|own| compensated(negatives::apply(own, &cuts), extruder_compensation))
            .collect();
        let mut regions: Vec<(u32, Vec<Shapes>)> = (0..own.len())
            .map(|i| {
                let region = parallel_map(slices.len(), |index| {
                    own[i + 1..]
                        .iter()
                        .fold(own[i][index].clone(), |region, later| {
                            polygon::difference(&region, &later[index])
                        })
                });
                (used[i], region)
            })
            .collect();
        // Inside a modifier with an extruder of its own the part of its
        // object goes to that extruder, a later modifier over earlier ones.
        // ponytail: it takes the part from every extruder, also from
        // another object placed into its object there.
        let pairs: Vec<(usize, usize)> = coloured.iter().map(|&(o, n, _)| (o, n)).collect();
        let areas = objects::inside_modifiers(
            &pairs,
            objects,
            modifier_list,
            placement,
            shift,
            &cut_heights,
        );
        for (&(_, _, e), area) in coloured.iter().zip(areas) {
            let area = negatives::apply(area, &cuts);
            let changed: Vec<Option<Vec<Shapes>>> = parallel_map(slices.len(), |index| {
                let area = area.get(index).filter(|a| !a.is_empty())?;
                let inside = polygon::intersection(area, &slices[index]);
                if inside.is_empty() {
                    return None;
                }
                let layer = regions.iter().map(|(r, region)| {
                    if *r == e {
                        polygon::union(&region[index], &inside)
                    } else {
                        polygon::difference(&region[index], &inside)
                    }
                });
                Some(layer.collect())
            });
            for (index, layer) in changed.into_iter().enumerate() {
                for ((_, region), shapes) in regions.iter_mut().zip(layer.into_iter().flatten()) {
                    region[index] = shapes;
                }
            }
        }
        // From a change of extruder up, its extruder prints everything.
        for (index, &top) in tops.iter().enumerate() {
            let Some(&(_, e)) = changes.iter().rev().find(|&&(at, _)| top >= at - 1e-6) else {
                continue;
            };
            let all = (regions.iter()).fold(Vec::new(), |all: Shapes, (_, region)| {
                polygon::union(&all, &region[index])
            });
            for (r, region) in &mut regions {
                region[index] = if *r == e { all.clone() } else { Vec::new() };
            }
        }
        // Where two extruders meet, beams of each reach into the other.
        if settings.interlocking_beam {
            let params = interlock::Params {
                beam_width: settings.interlocking_beam_width,
                rotation_deg: settings.interlocking_orientation,
                beam_layers: settings.interlocking_beam_layer_count as usize,
                depth: settings.interlocking_depth as usize,
                avoidance: settings.interlocking_boundary_avoidance as usize,
            };
            for i in 0..regions.len() {
                let (head, tail) = regions.split_at_mut(i + 1);
                let Some((_, first)) = head.last_mut() else {
                    continue;
                };
                for (_, second) in tail.iter_mut() {
                    interlock::interlock(first, second, &params);
                }
            }
        }
        regions
    } else {
        Vec::new()
    };
    // A brim of its own for groups of objects that set one.
    let own_brim = |s: &Settings| {
        (s.brim_width, s.brim_type, s.brim_object_gap)
            != (
                settings.brim_width,
                settings.brim_type,
                settings.brim_object_gap,
            )
    };
    let brim_parts: Vec<BrimPart> = if groups.len() > 1
        && object_regions.len() == groups.len()
        && groups.iter().any(|g| own_brim(&g.settings))
    {
        groups
            .iter()
            .zip(&object_regions)
            .map(|(group, region)| BrimPart {
                area: region.first().cloned().unwrap_or_default(),
                settings: group.settings.clone(),
            })
            .collect()
    } else {
        Vec::new()
    };
    // Every region with its extruder and settings; empty if one extruder
    // prints the whole model with the plate's settings.
    let regions = objects::split(extruder_regions, object_regions, &groups, extruder, single);
    // Lightning infill depends on the layers above, so it is planned for
    // all layers of a region before their work.
    let lightning: Vec<Vec<Vec<[Point; 2]>>> = if regions.is_empty() {
        vec![lightning_infill(
            &slices,
            &slices,
            &heights,
            &cut_heights,
            single,
        )]
    } else {
        regions
            .iter()
            .map(|(_, _, group, region)| {
                lightning_infill(region, &slices, &heights, &cut_heights, group)
            })
            .collect()
    };
    let lightning_lines = |region: usize, index: usize| -> &[[Point; 2]] {
        lightning[region].get(index).map_or(&[], Vec::as_slice)
    };
    if stopped() {
        return Err(FdmError::Cancelled);
    }
    // What every extruder prints on a layer, in ascending order of the
    // extruders; skirt and brim go first with the lowest one, supports and
    // their interface with theirs.
    // The first layer may print wider lines (`first_layer_line_width`); on
    // a raft the raft's lowest layer does instead.
    let first_width = (settings.first_layer_line_width > 0.0 && settings.raft_layers == 0)
        .then_some(settings.first_layer_line_width);
    let mut skirt = Skirt::plan(&slices, &supports, settings);
    skirt.around.extend_from_slice(&shared.around);
    skirt.parts = brim_parts;
    let mut geometry = parallel_map(slices.len(), |index| {
        if stopped() {
            return (Vec::new(), false, 0);
        }
        progress.advance();
        let layer_plate = widened(settings, index, first_width);
        let shared = shared_work(&slices, &supports, &heights, index, &layer_plate, &skirt);
        // Skirt and brim lead the work of `extruder`, to be laid around the
        // prime tower or the raft once those are known.
        // The brim leaves them for the extruder of its own, except on a
        // raft, around which it is laid later.
        let brim_tool = features::extruder_of(&layer_plate, PathKind::Brim)
            .filter(|&tool| tool != extruder && raft_settings.raft_layers == 0);
        let (brim, around): (Vec<Work>, Vec<Work>) = shared
            .adhesion
            .into_iter()
            .partition(|work| brim_tool.is_some() && is_brim(work));
        let adhesion = around.len();
        let mut groups = vec![(extruder, around)];
        if let Some(tool) = brim_tool {
            add_work(&mut groups, tool, brim);
        }
        // From a change of extruder up it prints every line type too.
        let changed = changes.iter().any(|&(at, _)| tops[index] >= at - 1e-6);
        let by_feature = |work: Vec<Work>, own: u32, settings: &Settings| {
            if changed {
                return vec![(own, work)];
            }
            let none = Shapes::new();
            let painted = painted_areas.get(index).unwrap_or(&none);
            features::split(work, own, settings, painted)
        };
        if support_tool == extruder && interface_tool == extruder {
            groups[0].1.extend(shared.support);
            groups[0].1.extend(shared.interface);
        } else {
            // Nothing to print is no reason for a tool change.
            for (e, work) in [
                (support_tool, shared.support),
                (interface_tool, shared.interface),
            ] {
                let work: Vec<Work> = work.into_iter().filter(|w| !w.is_empty()).collect();
                add_work(&mut groups, e, work);
            }
        }
        // The settings of a group on this layer, by the height of its middle.
        let z = cut_heights[index];
        if regions.is_empty() {
            let lines = lightning_lines(0, index);
            let layer_settings = &widened(single.at(z), index, first_width);
            let inside = objects::modifiers_at(&modifiers, 0, index, z, single.at(z));
            let inside = widened_modifiers(inside, index, first_width);
            let (work, thin) = region_work(
                &slices,
                &slices,
                &heights,
                index,
                lines,
                layer_settings,
                &inside,
                &LayerSettings {
                    group: single,
                    number: 0,
                    modifiers: &modifiers,
                    cut_heights: &cut_heights,
                },
            );
            for (tool, work) in by_feature(work, extruder, layer_settings) {
                add_work(&mut groups, tool, with_widths(work, layer_settings));
            }
            if groups.len() > 1 {
                groups.retain(|(_, work)| !work.is_empty());
            }
            return (groups, thin, adhesion);
        }
        let mut thin = false;
        for (r, (e, number, group, region)) in regions.iter().enumerate() {
            if region[index].is_empty() {
                continue;
            }
            let lines = lightning_lines(r, index);
            let layer_settings = &widened(group.at(z), index, first_width);
            let inside = objects::modifiers_at(&modifiers, *number, index, z, group.at(z));
            let inside = widened_modifiers(inside, index, first_width);
            let (work, region_thin) = region_work(
                region,
                &slices,
                &heights,
                index,
                lines,
                layer_settings,
                &inside,
                &LayerSettings {
                    group,
                    number: *number,
                    modifiers: &modifiers,
                    cut_heights: &cut_heights,
                },
            );
            thin |= region_thin;
            for (tool, work) in by_feature(work, *e, layer_settings) {
                add_work(&mut groups, tool, with_widths(work, layer_settings));
            }
        }
        // A sliver of a region too small to print is no reason for a tool
        // change, which the prime tower would have to be printed for too.
        // The skirt and brim are laid later, so their places stay.
        groups.retain(|(e, work)| {
            work.iter().any(|w| !w.is_empty()) || (*e == extruder && adhesion > 0)
        });
        (groups, thin, adhesion)
    });
    if stopped() {
        return Err(FdmError::Cancelled);
    }
    // A raft prints first, under everything the first layer prints: its
    // lower layers with the extruder of the supports, its solid top with
    // that of their interface, the skirt around it with `extruder`.
    let raft_tools = raft::Tools {
        skirt: extruder,
        base: support_tool,
        top: interface_tool,
    };
    let standing = !slices[0].is_empty() || supports.first().is_some_and(|(a, _)| !a.is_empty());
    let raft_count = match raft_settings.raft_layers {
        n if n > 0 && standing => n as usize,
        _ => 0,
    };
    let raft_extruders = raft::extruders(raft_settings, raft_tools, raft_count);
    // The extruder that finished a layer starts the next one; the others
    // follow by the least purge, or as the settings ask (see [`ToolOrder`]).
    let flush = settings.flush_matrix().unwrap_or_default();
    let mut tool = extruder;
    let mut orders: Vec<Vec<u32>> = Vec::new();
    let listed = geometry
        .iter()
        .map(|(groups, _, _)| groups.iter().map(|(e, _)| *e).collect::<Vec<u32>>());
    let sequence = ToolOrder::new(settings);
    let listed: Vec<Vec<u32>> = raft_extruders.into_iter().chain(listed).collect();
    for (index, order) in listed.iter().enumerate() {
        let order = sequence.order(index, order.clone(), tool, &flush);
        tool = order.last().copied().unwrap_or(tool);
        orders.push(order);
    }
    // The extruder named for the prime tower prints its wall on every layer
    // of the tower, so it takes part in all of them.
    if let Some(wall) = tower_extruder(settings)
        && let Some(last) = last_change(&orders)
    {
        let mut tool = extruder;
        for (index, (order, listed)) in orders.iter_mut().zip(&listed).enumerate() {
            let mut used = listed.clone();
            if (raft_count..=last).contains(&index) && !used.contains(&wall) {
                used.push(wall);
                if let Some((groups, _, _)) = geometry.get_mut(index - raft_count) {
                    groups.push((wall, Vec::new()));
                }
            }
            *order = sequence.order(index, used, tool, &flush);
            tool = order.last().copied().unwrap_or(tool);
        }
    }
    // The prime tower stands on the raft, or goes down through it to the
    // bed where the raft changes tools itself.
    let raft_changes = {
        let used = orders[..raft_count].iter().flatten();
        used.clone().zip(used.skip(1)).any(|(a, b)| a != b)
    };
    let mut all_heights = raft::heights(raft_settings, raft_count);
    all_heights.extend(&heights);
    let tower = PrimeTower::plan(
        &orders,
        &all_heights,
        settings,
        plate_settings.flow_ratio,
        if raft_changes { 0 } else { raft_count },
    );
    let model_orders = orders.split_off(raft_count);
    let raft_orders = orders;
    // The raft goes under everything the first layer prints.
    let mut first: Vec<&Shapes> = vec![&slices[0]];
    first.extend(supports.first().map(|(area, _)| area));
    first.extend(tower.as_ref().map(|tower| &tower.base));
    let raft_footprint = match raft_settings.raft_layers {
        0 => Shapes::new(),
        _ => raft::footprint(&first, raft_settings),
    };
    // The draft shield goes around the prime tower too; the skirt only
    // around the objects and their supports, unless it would run over the
    // tower. On a raft the raft's lowest layer prints the skirt around it
    // instead of the model's first layer.
    let tower_area = (tower.as_ref().map(|tower| &tower.base))
        .or(Some(&shared.tower).filter(|area| !area.is_empty()));
    let skirt_base = if !raft_footprint.is_empty() {
        Some((&raft_footprint, None, skirt.around.clone()))
    } else if let Some(area) = tower_area {
        let mut around = skirt.around.clone();
        let support = supports.first().map(|(area, _)| area);
        let support = support.filter(|area| !area.is_empty());
        let first_layer = widened(settings, 0, first_width);
        if settings.draft_shield || skirt_crosses(&slices[0], support, &around, area, &first_layer)
        {
            around.extend(area.iter().flatten().flatten());
        }
        Some((&slices[0], support, around))
    } else {
        None
    };
    // The skirt of the first layer: around the plate's own first layer unless
    // a raft or the prime tower changes what it goes around.
    {
        let plain_support = supports.first().map(|(area, _)| area);
        let plain_support = plain_support.filter(|area| !area.is_empty());
        let (base, support, around) = match &skirt_base {
            Some((base, support, around)) => (*base, *support, around.as_slice()),
            None => (&slices[0], plain_support, skirt.around.as_slice()),
        };
        let first_layer = widened(settings, 0, first_width);
        let off = skirt_loops_off_bed(base, support, around, &first_layer);
        if off > 0 {
            diagnostics.push(
                Diagnostic::warning(
                    "slicing.skirt_off_bed",
                    format!(
                        "{off} of {} skirt loops would leave the bed and are not printed; move the model inwards or lower skirt_distance",
                        settings.skirt_loops
                    ),
                )
                .with("skirt_loops", settings.skirt_loops)
                .with("loops_left_out", off),
            );
        }
    }
    if let Some((base, support, around)) = &skirt_base {
        for (index, (groups, _, adhesion)) in geometry.iter_mut().enumerate() {
            if *adhesion == 0 {
                continue;
            }
            let Some((_, work)) = groups.iter_mut().find(|(e, _)| *e == extruder) else {
                continue;
            };
            let layer_plate = widened(settings, index, first_width);
            let mut laid = Vec::new();
            adhesion_work(
                base,
                *support,
                around,
                index == 0,
                &layer_plate,
                &skirt.parts,
                &mut laid,
            );
            if features::extruder_of(&layer_plate, PathKind::Brim)
                .is_some_and(|tool| tool != extruder && raft_settings.raft_layers == 0)
            {
                laid.retain(|work| !is_brim(work));
            }
            work.splice(..*adhesion, laid);
        }
    }
    if let Some(tower) = &tower {
        let overlap = slices
            .iter()
            .take(tower.layers.saturating_sub(raft_count))
            .any(|slice| !polygon::intersection(slice, &tower.base).is_empty());
        tower.report(overlap, settings, diagnostics);
    }
    // Every layer is counted twice: once in order, once for the travels.
    progress.start(Step::Ordering, 2 * slices.len());
    let mut position: Point = [0.0, 0.0];
    // Where the wall loops of the layer before started, for aligned seams.
    let mut seams_below: Vec<Point> = Vec::new();
    let mut thin_layers = Vec::new();
    // Vase mode: the closed outer walls of the layer before, which the
    // islands of a spiral layer continue.
    let mut below: Vec<Contour> = Vec::new();
    // Vase mode: the spiral layers whose holes were left out.
    let mut holed = Vec::new();
    let mut layers: Vec<Layer> = geometry
        .into_iter()
        .zip(model_orders)
        .enumerate()
        .map(|(index, ((mut groups, mut thin, _), order))| {
            let mut paths = Vec::new();
            if stopped() {
                groups.clear();
            }
            let entry = position;
            for e in order {
                let Some(at) = groups.iter().position(|(g, _)| *g == e) else {
                    continue;
                };
                let (_, work) = groups.swap_remove(at);
                let start = paths.len();
                if let Some(tower) = &tower {
                    tower.push(raft_count + index, e, &mut position, &mut paths);
                }
                let mut marks = seam_marks.get(index).unwrap_or(&NO_MARKS);
                let with_below;
                let over = hanging.get(index).filter(|h| !h.is_empty());
                if aligned || over.is_some() {
                    with_below = SeamMarks {
                        below: match aligned {
                            true => seams_below.clone(),
                            false => Vec::new(),
                        },
                        hanging: over.cloned().unwrap_or_default(),
                        ..marks.clone()
                    };
                    marks = &with_below;
                }
                for piece in work {
                    push_work(piece, &mut position, &mut paths, marks);
                }
                for path in &mut paths[start..] {
                    path.extruder = e;
                }
            }
            let spiral = settings.spiral_vase && index >= settings.bottom_layer_count() as usize;
            if settings.spiral_vase {
                if spiral && vase::drop_holes(&mut paths) {
                    holed.push(index);
                    position = vase::end_of(&paths).unwrap_or(entry);
                }
                if spiral && let Some(end) = vase::follow(&mut paths, &below, entry) {
                    position = end;
                }
                below = vase::outer_loops(&paths);
            }
            // A layer with material but without any outer wall prints nothing.
            if !slices[index].is_empty() && paths.iter().all(|p| p.kind != PathKind::OuterWall) {
                thin = true;
            }
            if thin {
                thin_layers.push(index);
            }
            if aligned {
                seams_below = (paths.iter())
                    .filter(|p| {
                        p.closed && matches!(p.kind, PathKind::OuterWall | PathKind::InnerWall)
                    })
                    .filter_map(|p| p.points.first().copied())
                    .collect();
            }
            progress.advance();
            Layer {
                z: tops[index],
                height: heights[index],
                spiral,
                paths,
            }
        })
        .collect();
    if stopped() {
        return Err(FdmError::Cancelled);
    }
    assign_objects(&mut layers, objects, placement, shift, &cut_heights);
    // Support, sparse infill or whole objects soak up what a change would
    // otherwise flush: into the chute, or on the tower.
    let chute = settings.toolchange_gcode.contains("flush_length");
    let flushes = std::iter::once(plate_settings)
        .chain(&object_settings)
        .any(|s| s.flush_into_support || s.flush_into_infill || s.flush_into_objects);
    if flushes && settings.extruder_count > 1 {
        let matrix = settings.flush_matrix().unwrap_or_default();
        let multiplier = if chute {
            settings.flush_multiplier
        } else {
            1.0
        };
        let soaked = flush::into_parts(
            &mut layers,
            settings,
            |path| {
                let own = settings_of(&object_settings, path, plate_settings);
                Soak {
                    support: own.flush_into_support,
                    infill: own.flush_into_infill,
                    object: own.flush_into_objects,
                }
            },
            |from, to| {
                (matrix.get(from as usize))
                    .and_then(|row| row.get(to as usize))
                    .map_or(0.0, |volume| volume * multiplier)
            },
        );
        if let Some(tower) = tower.as_ref().filter(|_| !chute) {
            for of_layer in soaked.chunk_by(|a, b| a.layer == b.layer) {
                let Some(index) = of_layer.first().map(|s| s.layer) else {
                    continue;
                };
                let soaked: Vec<(u32, f64)> =
                    of_layer.iter().map(|s| (s.extruder, s.volume)).collect();
                if let Some(layer) = layers.get_mut(index) {
                    tower.reflow(raft_count + index, &soaked, settings, &mut layer.paths);
                }
            }
        }
    }
    // Every wall is split with the overhang speeds of its object and the
    // height range of its layer.
    let bands = |s: &Settings| (1..=4).any(|band| s.overhang_band_speed(band) > 0.0);
    let overhangs = |index: usize| {
        let z = cut_heights[index];
        let (table, ranges) = (&object_settings, &range_settings);
        move |path: &Path| {
            let own = settings_at(table, ranges, path, z, plate_settings);
            Overhangs {
                kinds: (own.overhang_speed > 0.0).then_some(own.overhang_speed_full > 0.0),
                bands: bands(own),
            }
        }
    };
    if std::iter::once(plate_settings)
        .chain(&object_settings)
        .chain(range_settings.iter().map(|r| &r.settings))
        .any(|s| s.overhang_speed > 0.0 || bands(s))
    {
        let split = parallel_map(layers.len(), |index| match index {
            0 => None,
            _ if layers[index].spiral => None,
            _ => split_overhangs(
                &layers[index].paths,
                &slices[index],
                &slices[index - 1],
                settings.line_width,
                overhangs(index),
            ),
        });
        for (layer, paths) in layers.iter_mut().zip(split) {
            if let Some(paths) = paths {
                layer.paths = paths;
            }
        }
    }
    // With conditional scarf joints, closed walls that hang over the layer
    // below too far get none; each with the settings of its object and the
    // height range of its layer.
    let conditional =
        |s: &Settings| s.seam_slope_conditional && s.seam_slope_type != SeamSlopeType::None;
    if std::iter::once(plate_settings)
        .chain(&object_settings)
        .chain(range_settings.iter().map(|r| &r.settings))
        .any(conditional)
    {
        let marks = parallel_map(layers.len(), |index| match index {
            0 => Vec::new(),
            _ if layers[index].spiral => Vec::new(),
            _ => hanging_walls(&layers[index].paths, &slices[index - 1], |path| {
                let z = cut_heights[index];
                let own = settings_at(&object_settings, &range_settings, path, z, plate_settings);
                let width = path.width.unwrap_or_else(|| width_of(own, path.kind));
                conditional(own).then(|| (own.scarf_overhang_threshold / 100.0 - 0.5) * width)
            }),
        });
        for (layer, marks) in layers.iter_mut().zip(marks) {
            for index in marks {
                layer.paths[index].hanging = true;
            }
        }
    }
    // Vase mode prints a layer flat that holds more than closed outer
    // walls: lines along parts too narrow for a wall loop, or the prime
    // tower.
    // ponytail: the whole layer, even where only one of its islands has
    // such a line; the others could still rise.
    let mut flat_layers = Vec::new();
    for (index, layer) in layers.iter_mut().enumerate() {
        if layer.spiral && !layer.rises() {
            layer.spiral = false;
            if !layer.paths.is_empty() {
                flat_layers.push(index);
            }
        }
    }
    // Which travel moves stay over the part depends only on the finished
    // order of a layer, so all cores can work on it again.
    let inside = parallel_map(layers.len(), |index| {
        // Supports travel between the pieces of a branch or column, and
        // from one to the next over supports and model, without retraction
        // (see `travels_inside`).
        let support = supports
            .get(index)
            .filter(|(area, _)| !area.is_empty())
            .map(|(area, _)| support_travel_area(area, &slices[index], settings));
        let support = support.as_ref();
        let flags = travels_inside(&layers[index], &slices[index], support);
        // Where the layer below ended, for the travel to the first path of
        // this one; not in vase mode, where the outer wall rises from there.
        let entry = index
            .checked_sub(1)
            .filter(|&below| !layers[below].spiral && !layers[index].spiral)
            .and_then(|below| {
                layers[below]
                    .paths
                    .iter()
                    .rev()
                    .find(|p| !p.points.is_empty())
            })
            .and_then(|last| Some((*path_end(last)?, last.extruder)));
        // Without `avoid_crossing_walls` only the travels between support
        // pieces go round (over supports and model), to save retractions.
        let routes = if settings.avoid_crossing_walls || support.is_some() {
            combed(
                &layers[index],
                &slices[index],
                support,
                &flags,
                entry,
                settings,
            )
        } else {
            Vec::new()
        };
        let over = travels_over_tops(&layers[index], &flags, &routes, settings);
        progress.advance();
        (flags, routes, over)
    });
    for (layer, (flags, routes, over)) in layers.iter_mut().zip(inside) {
        for (index, (path, flag)) in layer.paths.iter_mut().zip(flags).enumerate() {
            path.travel_inside = flag;
            if let Some(Some((route, inside))) = routes.get(index) {
                path.travel.clone_from(route);
                path.travel_inside = *inside;
            }
            path.travel_inside &= !over[index];
        }
    }
    // The writer extrudes the wider lines of the first layer by their width.
    // The prime tower keeps its lines.
    if let (Some(width), Some(first)) = (first_width, layers.first_mut()) {
        for path in &mut first.paths {
            if path.kind != PathKind::PrimeTower && path.width.is_none() {
                path.width = Some(width);
            }
        }
    }
    // Supports end exactly the top distance below what they carry and
    // start exactly the bottom distance above the model.
    exact_support_gaps(&mut layers, &supports, &heights, settings);
    // The raft goes under everything the first layer prints; the layers of
    // the model and their supports move up onto it.
    if shared.raft_lift.is_some() {
        shared.raft = (raft_count > 0 && !raft_footprint.is_empty())
            .then(|| (raft_footprint.clone(), raft_tools));
    } else if let Some(raft) = raft::build(
        &raft_footprint,
        &skirt.around,
        raft_settings,
        raft_tools,
        &raft_orders,
        tower.as_ref(),
    )
    .filter(|_| raft_count > 0)
    {
        for layer in &mut layers {
            layer.z += lift;
        }
        layers.splice(0..0, raft);
    }
    // Without supports, say where they would be needed.
    // ponytail: where only some objects have supports, what hangs free is
    // measured with the reach used for supports, half a line width, so
    // the others are warned about slightly shallower overhangs than
    // without any supports.
    let hanging = match &unsupported {
        Some(unsupported) => parallel_map(hanging.len(), |index| {
            let free = polygon::intersection(&hanging[index], &unsupported[index]);
            polygon::clean(free, MIN_OVERHANG_AREA, 0.0)
        }),
        None if any_supports => Vec::new(),
        None => hanging,
    };
    // Nor about what enforcers support.
    // ponytail: with enforcers, what hangs free is measured with the reach
    // used for supports, as where only some objects have supports.
    let hanging = match masks.as_ref().filter(|m| !m.enforced.is_empty()) {
        Some(masks) if !hanging.is_empty() => parallel_map(hanging.len(), |index| {
            let free = match masks.enforced(index) {
                Some(enforced) => polygon::difference(&hanging[index], enforced),
                None => hanging[index].clone(),
            };
            polygon::clean(free, MIN_OVERHANG_AREA, 0.0)
        }),
        _ => hanging,
    };
    let hanging_layers: Vec<usize> = (0..hanging.len())
        .filter(|&index| !hanging[index].is_empty())
        .collect();
    if let Some(first) = hanging_layers.first() {
        let largest = hanging
            .iter()
            .map(|shapes| polygon::area(shapes))
            .fold(0.0, f64::max);
        diagnostics.push(
            Diagnostic::warning(
                "slicing.unsupported_overhangs",
                format!(
                    "{} of {} layers have areas with nothing below them (overhangs or bridges, up to {largest:.1} mm² in one layer); supports are not generated, these areas may sag (first: layer {})",
                    hanging_layers.len(),
                    slices.len(),
                    first + 1
                ),
            )
            .with("layers", hanging_layers.len())
            .with("first_layer", first + 1),
        );
    }
    if let Some(first) = thin_layers.first() {
        diagnostics.push(
            Diagnostic::warning(
                "slicing.thin_regions",
                format!(
                    "{} of {} layers contain regions narrower than the line width ({} mm) that are not printed (first: layer {})",
                    thin_layers.len(),
                    slices.len(),
                    settings.line_width,
                    first + 1
                ),
            )
            .with("layers", thin_layers.len())
            .with("first_layer", first + 1),
        );
    }
    if let (Some(first), Some(last)) = (flat_layers.first(), flat_layers.last()) {
        diagnostics.push(
            Diagnostic::warning(
                "slicing.vase_islands",
                format!(
                    "vase mode prints {} layer(s) between layer {} and {} flat, one path after the other: besides the outer walls of their islands they have lines along parts too narrow for a wall loop",
                    flat_layers.len(),
                    first + 1,
                    last + 1
                ),
            )
            .with("layers", flat_layers.len())
            .with("first_layer", first + 1)
            .with("last_layer", last + 1),
        );
    }
    if let (Some(first), Some(last)) = (holed.first(), holed.last()) {
        diagnostics.push(
            Diagnostic::warning(
                "slicing.vase_holes",
                format!(
                    "{} layer(s) between layer {} and {} have holes in their outline; vase mode prints the outer outline of every island only and leaves the holes out",
                    holed.len(),
                    first + 1,
                    last + 1
                ),
            )
            .with("layers", holed.len())
            .with("first_layer", first + 1)
            .with("last_layer", last + 1),
        );
    }
    Ok(Toolpaths {
        layers,
        object_settings,
        range_settings,
    })
}

/// Sets [`Path::object`] of every path that belongs to an object: to the
/// object whose part of the layer the path starts in (see
/// [`objects::regions`]), trying the other points of the path if the first
/// lies in none.
// ponytail: objects whose outlines overlap are printed as one, and a path
// running from one into the other belongs to the first one it starts in;
// for speeds of objects every object is cut once more on its own.
fn assign_objects(
    layers: &mut [Layer],
    objects: &[Mesh],
    placement: Placement,
    shift: Option<[f64; 3]>,
    cut_heights: &[f64],
) {
    let own = |path: &Path| {
        !matches!(
            path.kind,
            PathKind::Skirt
                | PathKind::Brim
                | PathKind::Support
                | PathKind::SupportInterface
                | PathKind::PrimeTower
        )
    };
    if objects.len() == 1 {
        for path in layers.iter_mut().flat_map(|l| &mut l.paths) {
            if own(path) {
                path.object = 0;
            }
        }
        return;
    }
    let membership: Vec<usize> = (0..objects.len()).collect();
    let regions = objects::regions(
        objects,
        placement,
        &membership,
        objects.len(),
        shift,
        cut_heights,
    );
    let found = parallel_map(layers.len(), |index| {
        let object_of = |path: &Path| {
            path.points
                .iter()
                .find_map(|&p| regions.iter().position(|r| point_inside(&r[index], p)))
                .map_or(NO_OBJECT, |o| o as u32)
        };
        layers[index]
            .paths
            .iter()
            .map(|path| {
                if own(path) {
                    object_of(path)
                } else {
                    NO_OBJECT
                }
            })
            .collect::<Vec<u32>>()
    });
    for (layer, found) in layers.iter_mut().zip(found) {
        for (path, object) in layer.paths.iter_mut().zip(found) {
            path.object = object;
        }
    }
}

/// The triangles of `mesh` that `extruder` prints, with all vertices.
fn with_extruder(mesh: &Mesh, extruder: u32) -> Mesh {
    Mesh {
        vertices: mesh.vertices.clone(),
        triangles: (0..mesh.triangles.len())
            .filter(|&i| mesh.extruder(i) == extruder)
            .map(|i| mesh.triangles[i])
            .collect(),
        extruders: Vec::new(),
        seams: Vec::new(),
        supports: Vec::new(),
    }
}

/// Puts one piece of geometry in printing order and appends it to `paths`;
/// wall loops start where `marks` and their seam position say.
fn push_work(piece: Work, position: &mut Point, paths: &mut Vec<Path>, marks: &SeamMarks) {
    match piece {
        Work::Loops(loops, kind, min_length, seam) => {
            let marks = match kind {
                PathKind::OuterWall | PathKind::InnerWall => marks,
                _ => &NO_MARKS,
            };
            push_loops(loops, kind, min_length, seam, marks, position, paths);
        }
        Work::Lines(lines, kind, join_distance) => {
            push_lines(lines, kind, join_distance, position, paths);
        }
        Work::Polylines(lines, kind, join_distance) => {
            push_lines(lines, kind, join_distance, position, paths);
        }
        Work::Centred(lines, kind) => push_centred(lines, kind, position, paths),
        Work::Combined(pieces, height) => {
            let start = paths.len();
            for piece in pieces {
                push_work(piece, position, paths, marks);
            }
            for path in &mut paths[start..] {
                path.height = Some(height);
            }
        }
        Work::Staggered(pieces, by) => {
            let start = paths.len();
            for piece in pieces {
                push_work(piece, position, paths, marks);
            }
            for path in paths[start..].iter_mut().filter(|p| p.closed) {
                start_back(&mut path.points, by);
            }
        }
        Work::Widths(pieces, widths) => {
            let start = paths.len();
            for piece in pieces {
                push_work(piece, position, paths, marks);
            }
            for path in &mut paths[start..] {
                if path.width.is_none() {
                    path.width = widths.get(path.kind);
                }
            }
        }
        Work::Ordered(lines, kind) => {
            for line in lines {
                // Starting where the line starts makes it the nearest end.
                *position = line[0];
                push_lines(vec![line], kind, 0.0, position, paths);
            }
        }
        Work::Islands(mut islands, kind, min_length, retraction) => {
            let mut group = None;
            while !islands.is_empty() {
                // The first of the nearest ones, so ties resolve the same
                // way on every run; one of another group than the one just
                // printed counts `retraction` farther.
                let mut best = (0, f64::INFINITY);
                for (i, (of, loops, lines)) in islands.iter().enumerate() {
                    let extra = if group.is_some() && *of == group {
                        0.0
                    } else {
                        retraction
                    };
                    let ends = lines.iter().flatten();
                    for &p in loops.iter().flatten().chain(ends) {
                        let d = distance(*position, p) + extra;
                        if d < best.1 {
                            best = (i, d);
                        }
                    }
                }
                let (of, loops, lines) = islands.remove(best.0);
                group = of;
                push_loops(
                    loops,
                    kind,
                    min_length,
                    SeamPosition::Nearest,
                    &NO_MARKS,
                    position,
                    paths,
                );
                push_lines(lines, kind, 0.0, position, paths);
            }
        }
    }
}

/// A square tower beside the model that every tool change primes the new
/// extruder into, so that it extrudes evenly again before it reaches the
/// model. It stands on every layer up to the last tool change; on a layer
/// with tool changes the extruders changed to share its lines, on a layer
/// without the extruder that starts the layer prints all of it.
///
/// Without `flush_volumes` every layer is solid and the extruders changed
/// to on a layer get every n-th line each. With it, each of them gets one
/// stretch of a zig-zag through the square, as long as its purge volume
/// for the change it follows; the zig-zag is as sparse as the sum of the
/// purges of the layer needs ([`purge_fill`]).
// ponytail: a layer without tool changes stays solid.
struct PrimeTower {
    /// The square on the bed, before it is turned: what the fill and the
    /// purges lie in.
    footprint: Shapes,
    /// The wall of every layer before it is turned, where it is not the
    /// square itself.
    walls: Vec<Shapes>,
    /// With a cone wall, what the first layer's wall reaches beyond the
    /// square (before turning), which the first layer fills solid; empty
    /// otherwise.
    caps: Shapes,
    /// What the foot of the tower covers on the bed.
    base: Shapes,
    /// The centre the tower is turned about, and by how many degrees.
    centre: Point,
    angle: f64,
    /// Whether ribs, cone or rotation were left out to stay on the bed.
    plain: bool,
    /// For every layer of the tower, the extruders that print a share of
    /// it, in printing order. The first one also prints the outline.
    shares: Vec<Vec<u32>>,
    /// For every layer of the tower, the extruder that prints its wall and
    /// brim: the first of its shares, or the one named for the tower.
    drawers: Vec<Option<u32>>,
    /// The purges of every layer with tool changes, one per share, and the
    /// volume a millimetre of line holds there.
    volumes: Vec<Vec<f64>>,
    sections: Vec<f64>,
    /// With `flush_volumes`, for every layer with tool changes: the line
    /// each share prints, in the order of `shares`. `None` for a layer
    /// whose solid fill the shares split line by line.
    purges: Vec<Option<Vec<Vec<Point>>>>,
    /// Layers whose purges did not fit into the tower.
    short: Option<Shortfall>,
    /// Number of layers the tower reaches up.
    layers: usize,
    /// The lowest layer of the tower: 0, or the first layer of the model
    /// where the tower stands on a raft.
    start: usize,
    /// Line width.
    width: f64,
    /// Loops of the brim around the foot of the tower.
    brim: u32,
}

/// Layers of the prime tower too small for the purges of their tool
/// changes: they purge only what the solid layer holds.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Shortfall {
    /// Number of such layers.
    layers: usize,
    /// The purges of the worst of them, in mm³.
    wanted: f64,
    /// What that layer of the tower holds, in mm³.
    held: f64,
    /// About the side of a tower that holds every purge, in mm.
    width: f64,
}

/// The least share of a solid layer that a layer of the prime tower with
/// tool changes fills, so that the layer above has lines to stand on.
// ponytail: a fixed share; small purges extrude this much instead.
const MIN_PURGE_DENSITY: f64 = 0.1;

impl PrimeTower {
    /// The tower for the extruders printing every layer in the given order,
    /// or `None` if there is no tool change or no tower. `heights` are the
    /// layer heights and `flow_ratio` the flow the tower is printed with,
    /// for the volumes of `flush_volumes`. The tower starts on layer
    /// `start`, below which no tool changes.
    fn plan(
        orders: &[Vec<u32>],
        heights: &[f64],
        settings: &Settings,
        flow_ratio: f64,
        start: usize,
    ) -> Option<Self> {
        if settings.extruder_count < 2 || settings.prime_tower_width <= 0.0 {
            return None;
        }
        // The settings were checked when they were read.
        // A printer that purges into its chute, as its tool change G-code
        // says, only primes here.
        let flushes_itself = settings.toolchange_gcode.contains("flush_length");
        let matrix = if flushes_itself {
            Vec::new()
        } else {
            settings.flush_matrix().unwrap_or_default()
        };
        let mut tool = orders.iter().flatten().next().copied()?;
        let mut shares = Vec::new();
        let mut drawers = Vec::new();
        let wall = tower_extruder(settings);
        let mut volumes = Vec::new();
        let mut layers = 0;
        for (index, order) in orders.iter().enumerate() {
            let mut changed = Vec::new();
            let mut volume = Vec::new();
            for &e in order {
                let from = std::mem::replace(&mut tool, e);
                if from != e {
                    changed.push(e);
                    let row = matrix.get(from as usize);
                    volume.push(if flushes_itself {
                        settings.prime_volume
                    } else {
                        row.and_then(|r| r.get(e as usize)).copied().unwrap_or(0.0)
                    });
                }
            }
            let named = wall.filter(|wall| order.contains(wall));
            if changed.is_empty() {
                shares.push(named.or(order.first().copied()).into_iter().collect());
            } else {
                layers = index + 1;
                shares.push(changed);
            }
            drawers.push(named.or_else(|| shares.last().and_then(|s| s.first().copied())));
            volumes.push(volume);
        }
        if layers == 0 {
            return None;
        }
        shares.truncate(layers);
        drawers.truncate(layers);
        for below in shares.iter_mut().take(start) {
            below.clear();
        }
        for below in drawers.iter_mut().take(start) {
            *below = None;
        }
        let half = settings.prime_tower_width / 2.0;
        let (x, y) = (settings.prime_tower_x, settings.prime_tower_y);
        let square = vec![
            [x - half, y - half],
            [x + half, y - half],
            [x + half, y + half],
            [x - half, y + half],
        ];
        let footprint = vec![vec![square]];
        let width = settings.line_width;
        let mut purges = vec![None; layers];
        let mut sections = vec![0.0; layers];
        let mut short: Option<Shortfall> = None;
        if !matrix.is_empty() || flushes_itself {
            for (index, volume) in volumes.iter().enumerate().take(layers) {
                if volume.is_empty() {
                    continue;
                }
                let height = heights.get(index).copied().unwrap_or(settings.layer_height);
                let section = width * height * flow_ratio;
                // The wall counts towards the purge of the change that
                // prints it.
                let outlined = drawers[index] == shares[index].first().copied();
                let (lines, held) = purge_fill(&footprint, width, section, index, volume, outlined);
                purges[index] = Some(lines);
                sections[index] = section;
                let wanted: f64 = volume.iter().sum();
                if let Some(held) = held {
                    // The fill needed, plus the outline and the gap to it.
                    let side = ((wanted / section * width).sqrt() + 2.0 * width).ceil();
                    let layers = short.map_or(0, |s| s.layers) + 1;
                    short = Some(match short {
                        Some(s) if s.width >= side => Shortfall { layers, ..s },
                        _ => Shortfall {
                            layers,
                            wanted,
                            held,
                            width: side,
                        },
                    });
                }
            }
        }
        let centre = [x, y];
        let mut angle = settings.prime_tower_rotation_angle;
        let mut walls = tower_walls(settings, centre, heights, layers);
        let turned_shapes = |shapes: &Shapes, angle: f64| -> Shapes {
            let mut shapes = shapes.clone();
            for point in shapes.iter_mut().flatten().flatten() {
                *point = tower_wall::turned(*point, centre, angle);
            }
            shapes
        };
        // What the foot covers, and how far that stays from the edges of
        // the bed.
        let foot = |walls: &[Shapes], angle: f64| {
            let base = turned_shapes(walls.get(start).unwrap_or(&footprint), angle);
            let room = (base.iter().flatten().flatten())
                .flat_map(|&[px, py]| [px, settings.bed_size_x - px, py, settings.bed_size_y - py])
                .fold(f64::INFINITY, f64::min);
            (base, room)
        };
        let (mut base, mut room) = foot(&walls, angle);
        // The settings keep the square on the bed, not what reaches past it.
        let plain = room < -1e-9 && (!walls.is_empty() || angle != 0.0);
        if plain {
            angle = 0.0;
            walls.clear();
            (base, room) = foot(&walls, angle);
        }
        // The brim ends at the edge of the bed.
        let brim = room.min(settings.prime_tower_brim_width);
        // The cone bulges past the square on the first layer; as in Orca's
        // `generate_support_cone_wall` (WipeTower2.cpp, commit
        // 73b509bae6e2c43388be1c17ec69117b35bbc3fa) the bulges are filled
        // solid there, with lines at 45 degrees.
        let caps = match walls.get(start) {
            Some(wall) if settings.prime_tower_wall == TowerWall::Cone => polygon::difference(
                &polygon::offset(wall, -0.5 * width),
                &polygon::offset(&footprint, -0.5 * width),
            ),
            _ => Shapes::new(),
        };
        Some(Self {
            footprint,
            walls,
            caps,
            base,
            centre,
            angle,
            plain,
            shares,
            drawers,
            volumes,
            sections,
            purges,
            short,
            layers,
            start,
            width,
            brim: (brim.max(0.0) / width + 1e-9).floor() as u32,
        })
    }

    /// Warns where the tower stands on the model (`overlap`) and where its
    /// purges do not fit.
    fn report(&self, overlap: bool, settings: &Settings, diagnostics: &mut Diagnostics) {
        if self.plain {
            diagnostics.push(Diagnostic::warning(
                "slicing.prime_tower_off_bed",
                "the wall or the rotation of the prime tower would reach off the bed; it is printed as a plain square. Move it further from the edge",
            ));
        }
        if overlap {
            diagnostics.push(
                Diagnostic::warning(
                    "slicing.prime_tower_overlap",
                    format!(
                        "the prime tower at X {} Y {} overlaps the model; move it with prime_tower_x and prime_tower_y",
                        settings.prime_tower_x, settings.prime_tower_y
                    ),
                )
                .with("x", settings.prime_tower_x)
                .with("y", settings.prime_tower_y),
            );
        }
        if let Some(short) = self.short {
            diagnostics.push(
                Diagnostic::warning(
                    "slicing.flush_too_large",
                    format!(
                        "the purges of {} layer(s) with tool changes do not fit into the prime tower (up to {:.0} mm³ where a layer holds {:.0} mm³) and are cut short; widen prime_tower_width to about {} mm or lower flush_volumes",
                        short.layers, short.wanted, short.held, short.width
                    ),
                )
                .with("layers", short.layers)
                .with("wanted", format!("{:.1}", short.wanted))
                .with("held", format!("{:.1}", short.held))
                .with("width", short.width),
            );
        }
    }

    /// Whether the tower stands on layer `index`.
    fn prints(&self, index: usize) -> bool {
        (self.start..self.layers).contains(&index)
    }

    /// Lays the purges of layer `index` again among its `paths`, each less
    /// by what `soaked` says other paths took after the change to that
    /// extruder; at least `prime_volume` of a purge stays on the tower.
    fn reflow(&self, index: usize, soaked: &[(u32, f64)], settings: &Settings, paths: &mut [Path]) {
        let (Some(Some(_)), Some(shares)) = (self.purges.get(index), self.shares.get(index)) else {
            return;
        };
        let mut volumes = self.volumes.get(index).cloned().unwrap_or_default();
        for &(extruder, taken) in soaked {
            let share = shares.iter().position(|&e| e == extruder);
            if let Some(volume) = share.and_then(|share| volumes.get_mut(share)) {
                *volume = (*volume - taken).max(volume.min(settings.prime_volume));
            }
        }
        let outlined = self.drawers.get(index) == Some(&shares.first().copied());
        let section = self.sections.get(index).copied().unwrap_or_default();
        let (lines, _) = purge_fill(
            &self.footprint,
            self.width,
            section,
            index,
            &volumes,
            outlined,
        );
        for (&extruder, mut line) in shares.iter().zip(lines) {
            let purge = paths
                .iter_mut()
                .find(|p| p.kind == PathKind::PrimeTower && !p.closed && p.extruder == extruder);
            if let Some(path) = purge.filter(|_| line.len() > 1) {
                for point in &mut line {
                    *point = tower_wall::turned(*point, self.centre, self.angle);
                }
                path.points = line;
                path.travel.clear();
                path.travel_inside = false;
            }
        }
    }

    /// Appends the share of the tower that `extruder` prints on layer
    /// `index`, if any: its stretch of the purge zig-zag, or every n-th
    /// line of a solid fill when n extruders share the layer.
    fn push(&self, index: usize, extruder: u32, position: &mut Point, paths: &mut Vec<Path>) {
        let shares = self.shares.get(index);
        if !shares.is_some_and(|shares| shares.contains(&extruder))
            && self.drawers.get(index) != Some(&Some(extruder))
        {
            return;
        }
        // Laid out straight and turned afterwards.
        let from = paths.len();
        *position = tower_wall::turned(*position, self.centre, -self.angle);
        self.push_straight(index, extruder, position, paths);
        for point in paths[from..].iter_mut().flat_map(|path| &mut path.points) {
            *point = tower_wall::turned(*point, self.centre, self.angle);
        }
        *position = tower_wall::turned(*position, self.centre, self.angle);
    }

    /// [`PrimeTower::push`] for a tower that is not turned.
    fn push_straight(
        &self,
        index: usize,
        extruder: u32,
        position: &mut Point,
        paths: &mut Vec<Path>,
    ) {
        let wall = self.walls.get(index).unwrap_or(&self.footprint);
        let Some(shares) = self.shares.get(index) else {
            return;
        };
        let share = shares.iter().position(|&e| e == extruder);
        let draws = self.drawers.get(index) == Some(&Some(extruder));
        let width = self.width;
        // The brim goes down first, from the outside in.
        if draws && index == self.start {
            for ring in (1..=self.brim).rev() {
                let out = (f64::from(ring) - 0.5) * width;
                push_loops(
                    contours(&polygon::offset(wall, out)),
                    PathKind::PrimeTower,
                    width,
                    SeamPosition::Nearest,
                    &NO_MARKS,
                    position,
                    paths,
                );
            }
        }
        if draws {
            let outline = contours(&polygon::offset(wall, -0.5 * width));
            let kind = PathKind::PrimeTower;
            push_loops(
                outline,
                kind,
                width,
                SeamPosition::Nearest,
                &NO_MARKS,
                position,
                paths,
            );
        }
        if draws && index == self.start && !self.caps.is_empty() {
            let lines = polygon::hatch(&self.caps, width, HatchDirection::Diagonal45, 0.5 * width);
            push_lines(lines, PathKind::PrimeTower, 2.0 * width, position, paths);
        }
        let Some(share) = share else {
            return;
        };
        if let Some(Some(lines)) = self.purges.get(index) {
            let line = lines.get(share).cloned().unwrap_or_default();
            push_lines(vec![line], PathKind::PrimeTower, 0.0, position, paths);
            return;
        }
        let direction = if index.is_multiple_of(2) {
            HatchDirection::Diagonal45
        } else {
            HatchDirection::Diagonal135
        };
        let fill = polygon::offset(&self.footprint, -width);
        let lines: Vec<[Point; 2]> = polygon::hatch(&fill, width, direction, 0.5 * width)
            .into_iter()
            .enumerate()
            .filter(|(i, _)| i % shares.len() == share)
            .map(|(_, line)| line)
            .collect();
        // Neighbouring lines of a share are joined along the edge.
        let join = 2.0 * shares.len() as f64 * width;
        push_lines(lines, PathKind::PrimeTower, join, position, paths);
    }
}

/// The extruder that `prime_tower_extruder` names to print the wall of the
/// prime tower, counted from 0; `None` without a tower or for a number the
/// printer does not have.
fn tower_extruder(settings: &Settings) -> Option<u32> {
    let number = settings.prime_tower_extruder;
    let tower = settings.extruder_count > 1 && settings.prime_tower_width > 0.0;
    (tower && number > 0 && number <= settings.extruder_count).then(|| number - 1)
}

/// The last layer of `orders` with a tool change.
fn last_change(orders: &[Vec<u32>]) -> Option<usize> {
    let mut tool = orders.iter().flatten().next().copied()?;
    let mut last = None;
    for (index, order) in orders.iter().enumerate() {
        for &e in order {
            if std::mem::replace(&mut tool, e) != e {
                last = Some(index);
            }
        }
    }
    last
}

/// The walls of the layers of a prime tower about `centre`, before it is
/// turned; none where the wall is the square itself.
fn tower_walls(settings: &Settings, centre: Point, heights: &[f64], layers: usize) -> Vec<Shapes> {
    if settings.prime_tower_wall == TowerWall::Rectangle {
        return Vec::new();
    }
    let layer_height = |i| heights.get(i).copied().unwrap_or(settings.layer_height);
    let height: f64 = (0..layers).map(layer_height).sum();
    let side = settings.prime_tower_width;
    let rib = tower_wall::RibWall {
        rib_width: settings.prime_tower_rib_width,
        extra_rib_length: settings.prime_tower_extra_rib_length,
        fillet: settings.prime_tower_fillet_wall,
    };
    let mut z = 0.0;
    (0..layers)
        .map(|index| {
            z += layer_height(index);
            match settings.prime_tower_wall {
                TowerWall::Cone => tower_wall::cone_outline(
                    centre,
                    side,
                    z,
                    height,
                    settings.prime_tower_cone_angle,
                ),
                _ => tower_wall::rib_outline(centre, side, z, height, &rib),
            }
        })
        .collect()
}

/// The lines of a layer of the prime tower for purges of `volumes` mm³, one
/// per tool change of the layer in printing order, where a millimetre of
/// line holds `section` mm³: one zig-zag through the square inside the
/// outline, cut into one stretch per change. The outline, which the first
/// change prints, counts towards its purge. The zig-zag is as dense as the
/// purges need, at least [`MIN_PURGE_DENSITY`] of a solid layer (small
/// purges then grow alike) and at most solid; then the purges shrink alike
/// and the second value is what the layer holds in mm³.
fn purge_fill(
    footprint: &Shapes,
    width: f64,
    section: f64,
    index: usize,
    volumes: &[f64],
    outlined: bool,
) -> (Vec<Vec<Point>>, Option<f64>) {
    let direction = if index.is_multiple_of(2) {
        HatchDirection::Diagonal45
    } else {
        HatchDirection::Diagonal135
    };
    let fill = polygon::offset(footprint, -width);
    // Hatch lines alternate in direction, so one runs on where the one
    // before ends; joined, they form the zig-zag.
    let zigzag = |spacing: f64| -> Vec<Point> {
        let lines = polygon::hatch(&fill, spacing, direction, 0.5 * width);
        lines.into_iter().flatten().collect()
    };
    let length = |line: &[Point]| -> f64 { line.windows(2).map(|p| distance(p[0], p[1])).sum() };
    let outline: f64 = contours(&polygon::offset(footprint, -0.5 * width))
        .iter()
        .map(|c| {
            length(c)
                + c.first()
                    .zip(c.last())
                    .map_or(0.0, |(a, b)| distance(*a, *b))
        })
        .sum();
    let mut wanted: Vec<f64> = volumes.iter().map(|v| v / section).collect();
    if let Some(first) = wanted.first_mut().filter(|_| outlined) {
        *first = (*first - outline).max(0.0);
    }
    let solid = zigzag(width);
    let full = length(&solid);
    let mut total: f64 = wanted.iter().sum();
    let least = MIN_PURGE_DENSITY * full;
    if total < least {
        let extra = (least - total) / wanted.len() as f64;
        for w in &mut wanted {
            *w += extra;
        }
        total = least;
    }
    let (line, held) = if total >= full {
        for w in &mut wanted {
            *w *= full / total;
        }
        let held = (total > full * 1.001).then_some((full + outline) * section);
        (solid, held)
    } else {
        // Lines further apart than a solid fill, brought closer until the
        // zig-zag is long enough; the rest of it is left out.
        let mut spacing = width * full / total;
        let mut line = zigzag(spacing);
        for _ in 0..100 {
            if length(&line) >= total || spacing <= width {
                break;
            }
            spacing = (spacing * 0.98).max(width);
            line = zigzag(spacing);
        }
        (line, None)
    };
    // Cut the zig-zag into consecutive stretches of the wanted lengths.
    let mut pieces = Vec::with_capacity(wanted.len());
    // The next corner of the zig-zag to reach, and where the stretch starts.
    let mut next = 1;
    let mut from = line.first().copied();
    for &want in &wanted {
        let Some(start) = from.take() else {
            pieces.push(Vec::new());
            continue;
        };
        let mut piece = vec![start];
        let (mut here, mut left) = (start, want);
        while let Some(&corner) = line.get(next) {
            let step = distance(here, corner);
            if step >= left {
                let t = if step > 0.0 { left / step } else { 0.0 };
                let cut = [
                    here[0] + (corner[0] - here[0]) * t,
                    here[1] + (corner[1] - here[1]) * t,
                ];
                piece.push(cut);
                from = Some(cut);
                break;
            }
            left -= step;
            piece.push(corner);
            here = corner;
            next += 1;
        }
        // Stretches of no length are left out.
        if length(&piece) < 1e-3 {
            piece.clear();
        }
        pieces.push(piece);
    }
    (pieces, held)
}

/// For every path of a layer whose travel would leave the part, the way
/// round inside it (see [`comb::route`]), if there is one, and whether it
/// stays inside all the way (`false`: it hops once over open air to
/// another island and retracts); `None` where the travel stays straight.
/// The way keeps a quarter line width inside the outline, over the outer
/// wall at most; a hop that bends round another island keeps three
/// quarters of a line width outside its outline there. With `support`
/// (see [`support_travel_area`]) a travel from one support piece to
/// another goes round inside that instead. Without `avoid_crossing_walls`
/// only travels from one support piece to another are routed, and only
/// where the way round stays inside and is longer than the straight line
/// by no more than [`retraction_travel`]. With `avoid_crossing_walls` the
/// travel to the first path from `entry` (where the layer below ended and
/// with which extruder) goes round inside this layer's outline the same
/// way.
fn combed(
    layer: &Layer,
    slice: &Shapes,
    support: Option<&Shapes>,
    inside: &[bool],
    entry: Option<(Point, u32)>,
    settings: &Settings,
) -> Vec<Option<(Vec<Point>, bool)>> {
    let region = settings
        .avoid_crossing_walls
        .then(|| polygon::offset(slice, -0.25 * settings.line_width));
    let clearance = settings.line_width;
    // The layer change: up first, then over the new layer.
    let first = match (&region, entry, layer.paths.first()) {
        (Some(region), Some((from, extruder)), Some(path)) if path.extruder == extruder => path
            .points
            .first()
            .and_then(|&to| comb::route(region, from, to, clearance)),
        _ => None,
    };
    let mut routes = vec![first];
    for (index, pair) in layer.paths.windows(2).enumerate() {
        let (previous, path) = (&pair[0], &pair[1]);
        let from = path_end(previous);
        let route = match (from, path.points.first()) {
            (Some(&from), Some(&to))
                if !inside[index + 1] && previous.extruder == path.extruder =>
            {
                let pieces = previous.kind == PathKind::Support && path.kind == PathKind::Support;
                match support {
                    Some(area) if pieces && settings.avoid_crossing_walls => {
                        comb::route(area, from, to, clearance)
                    }
                    // Without it only a way that stays inside, no longer
                    // than the travel that a retraction takes as long as.
                    Some(area) if pieces => {
                        comb::route(area, from, to, clearance).filter(|(corners, inside)| {
                            let mut way = vec![from];
                            way.extend_from_slice(corners);
                            way.push(to);
                            let length: f64 = way.windows(2).map(|w| distance(w[0], w[1])).sum();
                            *inside && length <= distance(from, to) + retraction_travel(settings)
                        })
                    }
                    _ => region
                        .as_ref()
                        .and_then(|region| comb::route(region, from, to, clearance)),
                }
            }
            _ => None,
        };
        routes.push(route);
    }
    routes
}

/// Where the nozzle stands after printing `path`: back at its start if it
/// is closed.
fn path_end(path: &Path) -> Option<&Point> {
    if path.closed {
        path.points.first()
    } else {
        path.points.last()
    }
}

/// Indices of the closed walls among `paths` that hang over the edge of
/// `below`, the layer below, too far somewhere: where the middle of the
/// line lies outside `below` grown by the distance `grow` gives for the
/// wall (`None`: not looked at). Looked at every [`OVERHANG_STEP`] mm along
/// the wall.
fn hanging_walls(
    paths: &[Path],
    below: &Shapes,
    grow: impl Fn(&Path) -> Option<f64>,
) -> Vec<usize> {
    let mut grown: Vec<(f64, Locator)> = Vec::new();
    let mut out = Vec::new();
    for (index, path) in paths.iter().enumerate() {
        let wall = matches!(path.kind, PathKind::OuterWall | PathKind::InnerWall);
        let Some(by) = grow(path).filter(|_| wall && path.closed && path.points.len() >= 3) else {
            continue;
        };
        let at = match grown.iter().position(|g| g.0 == by) {
            Some(at) => at,
            None => {
                grown.push((by, Locator::new(&polygon::offset(below, by))));
                grown.len() - 1
            }
        };
        let area = &grown[at].1;
        let n = path.points.len();
        let hangs = (0..n).any(|i| {
            let (a, b) = (path.points[i], path.points[(i + 1) % n]);
            let steps = (distance(a, b) / OVERHANG_STEP).ceil().max(1.0) as usize;
            (0..steps).any(|k| {
                let f = k as f64 / steps as f64;
                !area.contains([a[0] + (b[0] - a[0]) * f, a[1] + (b[1] - a[1]) * f])
            })
        });
        if hangs {
            out.push(index);
        }
    }
    out
}

/// The paths of a layer with the parts of walls whose line middle lies
/// outside `below`, the layer below, turned into overhang walls; `None` if
/// nothing changes. Where a wall changes between overhanging and supported
/// it is cut into open pieces that follow on one another, starting where
/// the wall started. Short changes are evened out, see
/// [`MIN_OVERHANG_RUN`]. `overhangs` tells for every path what to work
/// out (see [`Overhangs`]): overhang walls, of which those whose line
/// middle lies farther than half the line `width` outside `below` may hang
/// free entirely, and the overhang band of every part ([`Path::overhang`],
/// by the share of `width` that hangs, see [`OVERHANG_BANDS`]), which also
/// cuts the wall where it changes.
fn split_overhangs(
    paths: &[Path],
    slice: &Shapes,
    below: &Shapes,
    width: f64,
    overhangs: impl Fn(&Path) -> Overhangs,
) -> Option<Vec<Path>> {
    let hanging = polygon::difference(slice, below);
    let hanging_empty = hanging.is_empty();
    let hanging = Locator::new(&hanging);
    // Where the line middle lies far enough outside `below` that more than
    // each share of the line hangs.
    let bands = paths.iter().any(|p| overhangs(p).bands).then(|| {
        OVERHANG_BANDS.map(|share| {
            let region = polygon::difference(slice, &polygon::offset(below, (share - 0.5) * width));
            (region.is_empty(), Locator::new(&region))
        })
    });
    if hanging_empty && bands.as_ref().is_none_or(|b| b[0].0) {
        return None;
    }
    let free = paths
        .iter()
        .any(|p| overhangs(p).kinds == Some(true))
        .then(|| {
            Locator::new(&polygon::difference(
                slice,
                &polygon::offset(below, 0.5 * width),
            ))
        });
    let mut out = Vec::with_capacity(paths.len());
    let mut changed = false;
    for path in paths {
        let wall = matches!(path.kind, PathKind::OuterWall | PathKind::InnerWall);
        let wanted = overhangs(path);
        if !wall || path.points.len() < 2 || (wanted.kinds.is_none() && !wanted.bands) {
            out.push(path.clone());
            continue;
        }
        let mut corners = path.points.clone();
        if path.closed {
            corners.push(path.points[0]);
        }
        // Every piece: where it ends, whether that is a corner of the wall,
        // and whether it hangs.
        let mut pieces: Vec<(Point, bool, bool)> = Vec::new();
        let mut lengths = Vec::new();
        let mut middles = Vec::new();
        for pair in corners.windows(2) {
            let (a, b) = (pair[0], pair[1]);
            let at = |f: f64| [a[0] + (b[0] - a[0]) * f, a[1] + (b[1] - a[1]) * f];
            let n = (distance(a, b) / OVERHANG_STEP).ceil().max(1.0) as usize;
            lengths.extend(std::iter::repeat_n(distance(a, b) / n as f64, n));
            for k in 1..=n {
                let middle = at((k as f64 - 0.5) / n as f64);
                middles.push(middle);
                pieces.push((
                    at(k as f64 / n as f64),
                    k == n,
                    wanted.kinds.is_some() && hanging.contains(middle),
                ));
            }
        }
        let mut flags: Vec<bool> = pieces.iter().map(|p| p.2).collect();
        even_out(&mut flags, &lengths, false);
        even_out(&mut flags, &lengths, true);
        // Of what hangs, what hangs free entirely: short stretches of it
        // hang only partly, short stretches that hang partly next to it
        // hang free.
        let mut whole = vec![false; flags.len()];
        if let Some(free) = free.as_ref().filter(|_| wanted.kinds == Some(true)) {
            whole = middles.iter().map(|&m| free.contains(m)).collect();
            narrow(&mut whole, &flags, &lengths);
        }
        // The band of every piece: how many of the shares hang, each
        // evened out within the one before.
        let mut band = vec![0u8; flags.len()];
        if let Some(regions) = bands.as_ref().filter(|_| wanted.bands) {
            let mut within = vec![true; flags.len()];
            for (_, region) in regions {
                let mut more: Vec<bool> = middles.iter().map(|&m| region.contains(m)).collect();
                narrow(&mut more, &within, &lengths);
                for (b, &m) in band.iter_mut().zip(&more) {
                    *b += u8::from(m);
                }
                within = more;
            }
        }
        let kinds: Vec<(PathKind, u8)> = flags
            .iter()
            .zip(&whole)
            .zip(&band)
            .map(|((&hangs, &whole), &band)| match (hangs, whole) {
                (_, true) => (PathKind::OverhangWallFull, band),
                (true, false) => (PathKind::OverhangWall, band),
                (false, false) => (path.kind, band),
            })
            .collect();
        if kinds.iter().all(|&k| k == (path.kind, 0)) {
            out.push(path.clone());
            continue;
        }
        changed = true;
        if kinds.iter().all(|&k| k == kinds[0]) {
            out.push(Path {
                kind: kinds[0].0,
                overhang: kinds[0].1,
                ..path.clone()
            });
            continue;
        }
        let piece = |points: Vec<Point>, (kind, overhang): (PathKind, u8)| Path {
            kind,
            points,
            closed: false,
            travel_inside: false,
            extruder: path.extruder,
            object: path.object,
            width: path.width,
            height: path.height,
            travel: Vec::new(),
            hanging: false,
            overhang,
            // The pieces of a closed wall know how long it was; those of
            // an open one what it knew.
            loop_length: match path.closed {
                true => Some(path.length()),
                false => path.loop_length,
            },
        };
        let mut run = vec![corners[0]];
        let mut kind = kinds[0];
        let mut last = corners[0];
        for (&(end, corner, _), &piece_kind) in pieces.iter().zip(&kinds) {
            if piece_kind != kind {
                if run.last() != Some(&last) {
                    run.push(last);
                }
                out.push(piece(std::mem::replace(&mut run, vec![last]), kind));
                kind = piece_kind;
            }
            if corner {
                run.push(end);
            }
            last = end;
        }
        out.push(piece(run, kind));
    }
    changed.then_some(out)
}

/// The pieces of inner walls that a top surface cut back (see
/// `only_one_wall_top`), each with the number of its wall, joined into
/// longer open lines. Where the walls end at the edge of the top surface,
/// the end of a piece of wall k lies about a line width from that of wall
/// k + 1 or k - 1: such ends at most `reach` apart are linked by a short
/// extruded move along that edge, when it stays inside `within`, so that
/// the walls turn there instead of stopping and travelling. Ends of pieces
/// of the same wall are only linked where they meet (a loop cut where it
/// started); they are farther apart across a top surface, which the link
/// would cross. The shortest links come first, no end gets two and no
/// line closes on itself.
fn join_cut_walls(
    pieces: Vec<(usize, Vec<Point>)>,
    reach: f64,
    within: &Shapes,
) -> Vec<Vec<Point>> {
    // End 2i is the first point of piece i, end 2i + 1 its last one.
    let end = |e: usize| {
        let points = &pieces[e / 2].1;
        if e.is_multiple_of(2) {
            points[0]
        } else {
            points[points.len() - 1]
        }
    };
    let mut links: Vec<(f64, usize, usize)> = Vec::new();
    for a in 0..2 * pieces.len() {
        for b in (a + 1)..2 * pieces.len() {
            let (i, j) = (a / 2, b / 2);
            let d = distance(end(a), end(b));
            let neighbours = pieces[i].0.abs_diff(pieces[j].0) == 1;
            let meet = i != j && pieces[i].0 == pieces[j].0 && d < 1e-6;
            if meet || (neighbours && d <= reach && polygon::segment_inside(within, end(a), end(b)))
            {
                links.push((d, a, b));
            }
        }
    }
    links.sort_by(|x, y| x.0.total_cmp(&y.0).then((x.1, x.2).cmp(&(y.1, y.2))));
    // Which end every end is linked to, and the line every piece is part of.
    let mut linked: Vec<Option<usize>> = vec![None; 2 * pieces.len()];
    let mut line: Vec<usize> = (0..pieces.len()).collect();
    let root = |line: &[usize], mut i: usize| {
        while line[i] != i {
            i = line[i];
        }
        i
    };
    for (_, a, b) in links {
        let (ra, rb) = (root(&line, a / 2), root(&line, b / 2));
        if linked[a].is_none() && linked[b].is_none() && ra != rb {
            linked[a] = Some(b);
            linked[b] = Some(a);
            line[ra] = rb;
        }
    }
    // Every line from one of its free ends to the other.
    let mut done = vec![false; pieces.len()];
    let mut joined = Vec::new();
    for i in 0..pieces.len() {
        let start = match (linked[2 * i], linked[2 * i + 1]) {
            _ if done[i] => continue,
            (None, _) => 2 * i,
            (_, None) => 2 * i + 1,
            _ => continue,
        };
        let mut points: Vec<Point> = Vec::new();
        let mut from = Some(start);
        while let Some(e) = from {
            let piece = &pieces[e / 2].1;
            done[e / 2] = true;
            let ahead = points.len();
            points.extend_from_slice(piece);
            if e % 2 == 1 {
                points[ahead..].reverse();
            }
            // Pieces that meet share their point.
            if ahead > 0 && distance(points[ahead - 1], points[ahead]) < 1e-6 {
                points.remove(ahead);
            }
            from = linked[e ^ 1];
        }
        joined.push(points);
    }
    joined
}

/// Narrows `inner` to where `outer` holds and evens it out there: short
/// runs of it count as `outer` alone, short runs of `outer` alone between
/// two of it as part of it (see [`even_out`]).
fn narrow(inner: &mut [bool], outer: &[bool], lengths: &[f64]) {
    for (i, &o) in inner.iter_mut().zip(outer) {
        *i &= o;
    }
    even_out(inner, lengths, true);
    for (i, &o) in inner.iter_mut().zip(outer) {
        *i |= !o;
    }
    even_out(inner, lengths, false);
    for (i, &o) in inner.iter_mut().zip(outer) {
        *i &= o;
    }
}

/// Flips runs of `flags` that are shorter than [`MIN_OVERHANG_RUN`] (piece
/// `i` is `lengths[i]` long): runs of `false` between two runs of `true` if
/// `hangs` is false, otherwise runs of `true` anywhere.
// ponytail: the ends of a closed wall are evened out as if it were open, so
// an overhang across the seam counts as two shorter ones.
fn even_out(flags: &mut [bool], lengths: &[f64], hangs: bool) {
    let mut start = 0;
    while start < flags.len() {
        let end = (start..flags.len())
            .find(|&i| flags[i] != flags[start])
            .unwrap_or(flags.len());
        let short = lengths[start..end].iter().sum::<f64>() < MIN_OVERHANG_RUN;
        let between = start > 0 && end < flags.len();
        if flags[start] == hangs && short && (hangs || between) {
            flags[start..end].fill(!hangs);
        }
        start = end;
    }
}

/// Which paths of `layer` are reached by a travel that stays over the part
/// (`slice`), where retraction is skipped: those inside the part other than
/// its outer wall. With `support` (where support travels may go, see
/// [`support_travel_area`]) also support paths reached without leaving the
/// supports and the model, such as the lines inside the loop of a branch or
/// column, or the next branch beyond the model. Support travels that leave
/// them go round inside them where that is short (see [`combed`]).
fn travels_inside(layer: &Layer, slice: &Shapes, support: Option<&Shapes>) -> Vec<bool> {
    // The first path of a layer is reached from the layer below.
    let mut flags = vec![false];
    for pair in layer.paths.windows(2) {
        let (previous, path) = (&pair[0], &pair[1]);
        let hidden = matches!(
            path.kind,
            PathKind::InnerWall
                | PathKind::GapFill
                | PathKind::SolidInfill
                | PathKind::BottomSurface
                | PathKind::TopSurface
                | PathKind::Bridge
                | PathKind::SparseInfill
        );
        let within = match support {
            Some(area) if path.kind == PathKind::Support && previous.kind == PathKind::Support => {
                Some(area)
            }
            _ => hidden.then_some(slice),
        };
        let from = if previous.closed {
            previous.points.first()
        } else {
            previous.points.last()
        };
        flags.push(match (within, from, path.points.first()) {
            (Some(area), Some(&from), Some(&to)) => polygon::segment_inside(area, from, to),
            _ => false,
        });
    }
    flags
}

/// Which paths of `layer` are reached by a travel without retraction that
/// passes over top surface printed before it on the same layer, where the
/// nozzle would leave a visible string or scratch: those need a retraction
/// after all. `flags` and `routes` are what [`travels_inside`] and
/// [`combed`] found. Up to a line width does not count, since the nozzle
/// starts on the line it has just printed.
fn travels_over_tops(
    layer: &Layer,
    flags: &[bool],
    routes: &[Option<(Vec<Point>, bool)>],
    settings: &Settings,
) -> Vec<bool> {
    let mut over = vec![false; layer.paths.len()];
    // The lines of top surface printed so far, with their widths.
    let mut tops: Vec<(Point, Point, f64)> = Vec::new();
    for (index, path) in layer.paths.iter().enumerate() {
        let route = routes.get(index).and_then(Option::as_ref);
        let inside = route.map_or(flags[index], |(_, inside)| *inside);
        let from = index
            .checked_sub(1)
            .and_then(|previous| path_end(&layer.paths[previous]));
        if let (true, false, Some(&from), Some(&to)) =
            (inside, tops.is_empty(), from, path.points.first())
        {
            let corners = route.map_or(&[][..], |(corners, _)| corners);
            let mut last = from;
            let mut length = 0.0;
            for &corner in corners.iter().chain(std::iter::once(&to)) {
                length += tops
                    .iter()
                    .map(|&line| length_over(line, last, corner))
                    .sum::<f64>();
                last = corner;
            }
            over[index] = length > settings.line_width;
        }
        if path.kind == PathKind::TopSurface {
            let width = path.width.unwrap_or(settings.line_width);
            let closing = path
                .closed
                .then(|| Some((*path.points.last()?, *path.points.first()?)))
                .flatten();
            tops.extend(
                path.points
                    .windows(2)
                    .map(|pair| (pair[0], pair[1]))
                    .chain(closing)
                    .map(|(a, b)| (a, b, width)),
            );
        }
    }
    over
}

/// Length of the part of the straight way from `a` to `b` that lies over
/// the printed `line` (its ends and its width).
fn length_over(line: (Point, Point, f64), a: Point, b: Point) -> f64 {
    let (p, q, width) = line;
    let half = width / 2.0;
    if (0..2)
        .any(|i| a[i].max(b[i]) < p[i].min(q[i]) - half || a[i].min(b[i]) > p[i].max(q[i]) + half)
    {
        return 0.0;
    }
    let length = distance(p, q);
    if length <= 0.0 {
        return 0.0;
    }
    let along = [(q[0] - p[0]) / length, (q[1] - p[1]) / length];
    let start = [a[0] - p[0], a[1] - p[1]];
    let way = [b[0] - a[0], b[1] - a[1]];
    // The share of the way, from 0 to 1, that lies between the ends of the
    // line and between its sides.
    let (mut enter, mut leave) = (0.0_f64, 1.0_f64);
    for (at, step, low, high) in [
        (
            start[0] * along[0] + start[1] * along[1],
            way[0] * along[0] + way[1] * along[1],
            0.0,
            length,
        ),
        (
            start[1] * along[0] - start[0] * along[1],
            way[1] * along[0] - way[0] * along[1],
            -half,
            half,
        ),
    ] {
        if step == 0.0 {
            if at < low || at > high {
                return 0.0;
            }
            continue;
        }
        let (one, other) = ((low - at) / step, (high - at) / step);
        enter = enter.max(one.min(other));
        leave = leave.min(one.max(other));
    }
    (leave - enter).max(0.0) * distance(a, b)
}

/// Where supports go on every layer, and which part of that is filled
/// densely: below everything that hangs free, down to the bed or to the
/// model, with `support_top_z_distance` empty under the surface they carry,
/// `support_bottom_z_distance` empty above the model they stand on (see
/// [`gap_layers`]) and `support_xy_distance` to its sides (see
/// [`support_xy_distance`]). The dense part (the interface) is what lies
/// right under a carried surface, `support_interface_layers` deep, and with
/// `support_bottom_interface_layers` what lies that many layers above the
/// model a support stands on. No support passes through `blockers` (the
/// support blockers of all objects on every layer, see
/// [`support_volumes::SupportMasks::blockers`]): overhangs whose column
/// would reach one get none (see [`blocked_columns`]). Tree supports
/// (`support_style = tree`) replace the columns below the dense part by
/// branches, which keep out of the blockers as they keep out of the model.
fn support_areas(
    slices: &[Shapes],
    hanging: &[Shapes],
    heights: &[f64],
    cut_heights: &[f64],
    blockers: Option<&[Shapes]>,
    settings: &Settings,
) -> Vec<(Shapes, Shapes)> {
    let top = gap_layers(settings.support_top_z_distance, heights, settings);
    let bottom = gap_layers(settings.support_bottom_z_distance, heights, settings);
    let xy = support_xy_distance(settings);
    // Where no support may be depends only on the model, so all cores work
    // on it; the supports themselves grow downwards layer by layer.
    let model = parallel_map(slices.len(), |index| {
        let mut model = slices[index].clone();
        for below in slices[..index].iter().rev().take(bottom[index]) {
            model = polygon::union(&model, below);
        }
        model
    });
    let keep_out = parallel_map(slices.len(), |index| {
        if xy > 0.0 {
            polygon::offset(&model[index], xy)
        } else {
            model[index].clone()
        }
    });
    // The overhangs whose supports end on every layer: those `top[j]`
    // empty layers above it.
    let mut ending: Vec<Vec<usize>> = vec![Vec::new(); slices.len()];
    for (j, &gap) in top.iter().enumerate() {
        if let Some(index) = j.checked_sub(gap + 1) {
            ending[index].push(j);
        }
    }
    // What hangs free that far above every layer: where the supports
    // start. Model in the gap below an overhang (other than in the empty
    // layer right under it) leaves no room for a support.
    let mut starts = parallel_map(slices.len(), |index| {
        let mut start: Shapes = Vec::new();
        for &j in &ending[index] {
            let mut part = hanging[j].clone();
            for gap in slices.get(index + 1..j - 1).unwrap_or_default() {
                if part.is_empty() {
                    break;
                }
                part = polygon::difference(&part, gap);
            }
            start = if start.is_empty() {
                part
            } else {
                polygon::union(&start, &part)
            };
        }
        start
    });
    // Normal supports reach `support_expansion` beyond what they carry.
    if settings.support_style == SupportStyle::Normal && settings.support_expansion != 0.0 {
        let expansion = settings.support_expansion;
        starts = parallel_map(starts.len(), |index| {
            if starts[index].is_empty() {
                Vec::new()
            } else {
                polygon::offset(&starts[index], expansion)
            }
        });
    }
    // No support passes through a blocker, whatever object it carries.
    if let Some(blockers) = blockers {
        let shadow = blocked_columns(blockers, &keep_out);
        starts = parallel_map(starts.len(), |index| {
            if starts[index].is_empty() || shadow[index].is_empty() {
                starts[index].clone()
            } else {
                polygon::difference(&starts[index], &shadow[index])
            }
        });
    }
    let mut areas = match settings.support_style {
        SupportStyle::Normal => column_areas(&starts, &model, &keep_out),
        SupportStyle::Tree | SupportStyle::Organic => {
            tree::areas(&starts, &keep_out, blockers, cut_heights, settings)
        }
    };
    if settings.support_on_build_plate_only {
        on_the_plate(&mut areas, settings);
    }
    let dense_layers = settings.support_interface_layers as usize;
    let bottom_layers = settings.support_bottom_interface_layers as usize;
    parallel_map(areas.len(), |index| {
        let area = areas[index].clone();
        let mut carried = Vec::new();
        if !area.is_empty() {
            for above in starts.iter().skip(index).take(dense_layers) {
                carried = polygon::union(&carried, above);
            }
            // A support stands on the model `bottom` empty layers above it,
            // so the model that many layers and one more down and the
            // layers below that mark where it stands.
            let under = &slices[..index.saturating_sub(bottom[index])];
            for below in under.iter().rev().take(bottom_layers) {
                carried = polygon::union(&carried, below);
            }
        }
        let dense = polygon::intersection(&area, &carried);
        (area, dense)
    })
}

/// Keeps of the supports `areas` (on every layer) only what stands on the
/// build plate: from the first layer up, what rests on the kept support of
/// the layer below, so that a column standing on the model loses everything
/// above where it stands. Tree branches lean from one layer to the next, so
/// a branch is kept whole where it rests on a kept one.
// ponytail: a tree branch that stands partly on the model and partly on a
// kept branch is kept whole.
fn on_the_plate(areas: &mut [Shapes], settings: &Settings) {
    for index in 1..areas.len() {
        if areas[index].is_empty() {
            continue;
        }
        let (below, here) = (&areas[index - 1], &areas[index]);
        areas[index] = match settings.support_style {
            SupportStyle::Normal => polygon::intersection(here, below),
            SupportStyle::Tree | SupportStyle::Organic => {
                let below = polygon::offset(below, 0.5 * settings.line_width);
                (here.iter())
                    .filter(|branch| {
                        let on = polygon::intersection(&vec![(*branch).clone()], &below);
                        polygon::area(&on) > 0.01
                    })
                    .cloned()
                    .collect()
            }
        };
    }
}

/// Where a straight column starting on a layer would reach one of the
/// support `blockers` (on every layer) on its way down, unless `keep_out`
/// (the model and the space kept free around it) ends it before: the
/// blockers and everything above them up to the model.
// ponytail: tree branches could go round a blocker, but an overhang whose
// column would reach one gets no support even with tree supports, as the
// overhangs of the blocker's own object above it get none; a branch that
// could not get round would end on the blocker in the air.
fn blocked_columns(blockers: &[Shapes], keep_out: &[Shapes]) -> Vec<Shapes> {
    let mut shadow: Shapes = Vec::new();
    let mut blocked = vec![Vec::new(); blockers.len()];
    for index in 0..blockers.len() {
        if !shadow.is_empty() && !keep_out[index].is_empty() {
            shadow = polygon::difference(&shadow, &keep_out[index]);
        }
        if !blockers[index].is_empty() {
            shadow = polygon::union(&shadow, &blockers[index]);
        }
        blocked[index].clone_from(&shadow);
    }
    blocked
}

/// For every layer, how many empty layers right below it a gap of
/// `distance` millimetres between support and model takes: one for 0
/// (none with `support_soluble`), otherwise the distance in layers,
/// rounded, at least one (or none with `support_soluble`). Where all
/// layers above the first are `layer_height` thick, the distance is
/// divided by it; otherwise the layers below are counted while the
/// distance reaches at least to the middle of the next one, so that the
/// gap comes as close to the distance as their heights allow.
// ponytail: with layers of `layer_height` the first layer counts as one
// layer whatever its thickness, as before.
fn gap_layers(distance: f64, heights: &[f64], settings: &Settings) -> Vec<usize> {
    let least = usize::from(!settings.support_soluble);
    let layer_height = settings.layer_height;
    if distance <= 0.0 || layer_height <= 0.0 {
        return vec![least; heights.len()];
    }
    if heights.iter().skip(1).all(|&h| h == layer_height) {
        // At most 10 mm over at least 0.02 mm (see `Settings::limits`).
        // Rounded up when the supports make up the rest (see
        // `exact_support_gaps`).
        let layers = match settings.independent_support_layer_height {
            true => (distance / layer_height - 1e-9).ceil() as usize,
            false => (distance / layer_height + 0.5).floor() as usize,
        };
        let layers = layers.max(least);
        return vec![layers; heights.len()];
    }
    (0..heights.len())
        .map(|index| {
            let (mut sum, mut count) = (0.0, 0);
            let up = settings.independent_support_layer_height;
            for &below in heights[..index].iter().rev() {
                let enough = match up {
                    true => sum >= distance - 1e-9,
                    false => sum + 0.5 * below > distance,
                };
                if enough {
                    break;
                }
                sum += below;
                count += 1;
            }
            count.max(least)
        })
        .collect()
}

/// Distance between supports and the sides of the model:
/// `support_xy_distance`, or for 0 one line width (none with
/// `support_soluble`). A side gap smaller than the strip along a wall that
/// counts as carried by it (see `hanging` in `generate`) lets the supports
/// carry that strip too (see [`up_to_walls`]).
fn support_xy_distance(settings: &Settings) -> f64 {
    if settings.support_xy_distance > 0.0 || settings.support_soluble {
        settings.support_xy_distance
    } else {
        settings.line_width
    }
}

/// The overhangs `carried` of the last of three layers `slices` together
/// with the strip of `reach` between them and the walls of the layer
/// below: the part of the surface that counts as carried by those walls,
/// so that it does not need support of its own, but that a support allowed
/// to touch the walls carries as well. Only walls that stand upright (the
/// layer below them reaches as far, within `reach`) get the strip: a ledge
/// over a wall, not every step of a wall that leans out just beyond what
/// needs support.
// ponytail: the steps of such a leaning wall stay `reach` apart from it
// and, being thinner than a line, mostly get no support, as before;
// reaching them out to the wall too nearly doubled the support of a
// 3DBenchy with soluble supports.
fn up_to_walls(carried: &Shapes, slices: &[Shapes], reach: f64) -> Shapes {
    let [lower, below, slice] = slices else {
        return carried.clone();
    };
    let near = polygon::intersection(&polygon::offset(carried, reach), slice);
    let upright = polygon::intersection(&near, &polygon::offset(lower, reach));
    let strip = polygon::difference(&upright, below);
    polygon::union(carried, &strip)
}

/// Straight columns under everything that hangs free, starting on the
/// layers of `starts` and going down to the bed or to the `model`, clear of
/// `keep_out` (the model and the gap kept to its sides). A column goes on
/// down where it only kept its distance to the side of the model, so that
/// under a slope, whose edge moves away layer by layer, the columns of
/// neighbouring layers join up instead of leaving strips too thin to print.
fn column_areas(starts: &[Shapes], model: &[Shapes], keep_out: &[Shapes]) -> Vec<Shapes> {
    let mut areas: Vec<Shapes> = vec![Vec::new(); starts.len()];
    let mut column: Shapes = Vec::new();
    for index in (0..starts.len()).rev() {
        column = if column.is_empty() {
            starts[index].clone()
        } else {
            polygon::union(&starts[index], &column)
        };
        if column.is_empty() {
            continue;
        }
        column = tidy_support(polygon::difference(&column, &model[index]));
        areas[index] = tidy_support(polygon::difference(&column, &keep_out[index]));
    }
    areas
}

/// Drops support pieces too small to print and thins out the outlines.
/// Every layer adds the points of its own outline. Without thinning them out
/// a support under a round overhang ends up with tens of thousands of points
/// and takes seconds per model.
fn tidy_support(area: Shapes) -> Shapes {
    polygon::clean(area, MIN_SUPPORT_AREA, 0.0)
        .iter()
        .map(|shape| {
            shape
                .iter()
                .map(|contour| polygon::simplify(contour, SUPPORT_RESOLUTION))
                .filter(|contour| contour.len() > 2)
                .collect()
        })
        .collect()
}

/// Whether `work` is a piece of the brim.
fn is_brim(work: &Work) -> bool {
    matches!(
        work,
        Work::Loops(_, PathKind::Brim, ..) | Work::Polylines(_, PathKind::Brim, _)
    )
}

/// Adds `work` to what extruder `e` prints in `groups`, which stay in
/// ascending order of the extruders; nothing for no work.
fn add_work(groups: &mut Vec<(u32, Vec<Work>)>, e: u32, work: Vec<Work>) {
    if let Some(group) = groups.iter_mut().find(|(g, _)| *g == e) {
        group.1.extend(work);
    } else if !work.is_empty() {
        let at = groups
            .iter()
            .position(|(g, _)| *g > e)
            .unwrap_or(groups.len());
        groups.insert(at, (e, work));
    }
}

/// Geometry of one kind that still has to be put in printing order.
enum Work {
    /// Closed loops, their kind, the shortest loop worth printing and
    /// where they start: `seam_position` of the region for walls,
    /// [`SeamPosition::Nearest`] for everything else.
    Loops(Vec<Contour>, PathKind, f64, SeamPosition),
    /// Line segments, their kind and the distance up to which consecutive
    /// segments are joined into one path.
    Lines(Vec<[Point; 2]>, PathKind, f64),
    /// Open polylines, like `Lines`.
    Polylines(Vec<Vec<Point>>, PathKind, f64),
    /// Lines along the middle of narrow regions, and their kind.
    Centred(Vec<CentreLine>, PathKind),
    /// Line segments printed in the given order and direction, each a path
    /// of its own, and their kind.
    Ordered(Vec<[Point; 2]>, PathKind),
    /// Islands, each with the group it belongs to (`None`: alone), its
    /// loops and the line segments inside them, their kind, the shortest
    /// loop worth printing and the travel in mm that a retraction takes as
    /// long as. The nearest island comes next, its loops first and then
    /// its lines; one of another group than the island just printed counts
    /// as that much farther away, since the travel to it retracts.
    Islands(Vec<Island>, PathKind, f64, f64),
    /// Work whose lines are thicker than the layer: sparse infill combined
    /// over several layers, thick bridges. The height of all of them in mm.
    Combined(Vec<Work>, f64),
    /// The work of a region, whose line types may have widths of their own.
    Widths(Vec<Work>, LineWidths),
    /// Work whose loops start this many mm back along them from where
    /// their seam would be (`staggered_inner_seams`).
    Staggered(Vec<Work>, f64),
}

/// The widths of their own that the settings of a region give its line
/// types (`outer_wall_line_width` and the like), kept with its work: outer
/// wall, inner wall, sparse infill, solid infill, top surface, supports,
/// bridges (the nozzle diameter for `thick_bridges`); 0 for none.
#[derive(Debug, Clone, Copy, PartialEq)]
struct LineWidths([f64; 7]);

impl LineWidths {
    /// The widths `settings` give.
    fn of(settings: &Settings) -> Self {
        Self([
            settings.outer_wall_line_width,
            settings.inner_wall_line_width,
            settings.sparse_infill_line_width,
            settings.solid_infill_line_width,
            settings.top_surface_line_width,
            settings.support_line_width,
            match settings.thick_bridges {
                true => settings.nozzle_diameter,
                false => 0.0,
            },
        ])
    }

    /// The width of its own of `kind`, if it has one.
    fn get(&self, kind: PathKind) -> Option<f64> {
        let width = match kind {
            PathKind::OuterWall => self.0[0],
            PathKind::InnerWall => self.0[1],
            PathKind::SparseInfill => self.0[2],
            PathKind::SolidInfill | PathKind::BottomSurface => self.0[3],
            PathKind::TopSurface => self.0[4],
            PathKind::Support | PathKind::SupportInterface => self.0[5],
            PathKind::Bridge => self.0[6],
            _ => 0.0,
        };
        (width > 0.0).then_some(width)
    }
}

/// `work` of a region printed with `settings`, kept with the widths its
/// line types have of their own; nothing for no work. On a first layer with
/// a width of its own for everything, `settings` give none (see
/// [`widened`]). The paths get their widths before the overhanging walls
/// are split off the walls.
fn with_widths(work: Vec<Work>, settings: &Settings) -> Vec<Work> {
    if work.is_empty() {
        work
    } else {
        vec![Work::Widths(work, LineWidths::of(settings))]
    }
}

impl Work {
    /// Whether there is nothing to print.
    fn is_empty(&self) -> bool {
        match self {
            Work::Loops(loops, ..) => loops.is_empty(),
            Work::Lines(lines, ..) | Work::Ordered(lines, ..) => lines.is_empty(),
            Work::Polylines(lines, ..) => lines.is_empty(),
            Work::Centred(lines, ..) => lines.is_empty(),
            Work::Islands(islands, ..) => islands.is_empty(),
            Work::Combined(pieces, _) | Work::Widths(pieces, _) | Work::Staggered(pieces, _) => {
                pieces.iter().all(Work::is_empty)
            }
        }
    }
}

/// A line along the middle of a region too narrow for a wall: its points,
/// whether it returns to its first point, and the width it is extruded
/// with.
type CentreLine = (Vec<Point>, bool, f64);

/// What a layer prints for the whole model, whatever extruder its parts
/// take, kept apart by what may print with an extruder of its own.
struct SharedWork {
    /// Skirt and brim on the first layer.
    adhesion: Vec<Work>,
    /// The supports below their interface (`support_extruder`).
    support: Vec<Work>,
    /// The dense interface (`support_interface_extruder`).
    interface: Vec<Work>,
}

/// An island of [`Work::Islands`]: its group, its loops and its lines.
type Island = (Option<usize>, Vec<Contour>, Vec<[Point; 2]>);

/// Generates what a layer prints for the whole model, whatever extruder its
/// parts take: skirt and brim on the first layer, and supports. The loop
/// around a support piece that lies (nearly) all in the dense interface
/// belongs to the interface too, so that only interface touches the model.
fn shared_work(
    slices: &[Shapes],
    supports: &[(Shapes, Shapes)],
    heights: &[f64],
    index: usize,
    settings: &Settings,
    skirt: &Skirt,
) -> SharedWork {
    let width = width_of(settings, PathKind::Support);
    let mut shared = SharedWork {
        adhesion: Vec::new(),
        support: Vec::new(),
        interface: Vec::new(),
    };
    let support = supports.get(index).filter(|(area, _)| !area.is_empty());
    if index < skirt.layers {
        // Above the first layer the same skirt, without the brim.
        let first = supports.first().map(|(area, _)| area);
        let first = first.filter(|area| !area.is_empty());
        adhesion_work(
            &slices[0],
            first,
            &skirt.around,
            index == 0,
            settings,
            &skirt.parts,
            &mut shared.adhesion,
        );
    }
    if let Some((area, dense)) = support {
        // A loop around every support holds its lines together and makes
        // sure that a support too narrow for a line is printed at all.
        let inner = polygon::offset(area, -0.5 * width);
        let simplified = |shapes: &Shapes| -> Vec<Contour> {
            contours(shapes)
                .iter()
                .map(|contour| polygon::simplify(contour, PATH_RESOLUTION))
                .collect()
        };
        let loops = if !dense.is_empty() {
            let (under, rest): (Shapes, Shapes) = inner
                .iter()
                .cloned()
                .partition(|shape| lies_in(shape, dense));
            if !under.is_empty() {
                shared.interface.push(Work::Loops(
                    simplified(&under),
                    PathKind::SupportInterface,
                    width,
                    SeamPosition::Nearest,
                ));
            }
            simplified(&rest)
        } else {
            simplified(&inner)
        };
        // With thicker support layers the lines inside the body that all
        // layers of a group share are printed on its topmost layer only,
        // as thick as the group: `combined`, on this layer, if it is that.
        let group = support_layer_group(heights, index, settings.support_layer_height);
        let (shared_body, combined) = match &group {
            Some(group) => {
                let body = |i: usize| {
                    let (area, dense) = &supports[i];
                    polygon::difference(&polygon::offset(area, -0.5 * width), dense)
                };
                let mut common = body(*group.start());
                for i in group.clone().skip(1) {
                    if common.is_empty() {
                        break;
                    }
                    common = polygon::intersection(&common, &body(i));
                }
                let height: f64 = heights[group.clone()].iter().sum();
                let top = index == *group.end();
                (common, top.then_some(height))
            }
            None => (Vec::new(), None),
        };
        // The same direction on every layer, so the lines stack up to walls.
        let hatch = |shapes: &Shapes| {
            let (along, across) = support_directions(settings);
            let directions: &[HatchDirection] = match settings.support_pattern {
                SupportPattern::Lines => &[along],
                SupportPattern::Grid => &[along, across],
                SupportPattern::Hollow => &[],
            };
            let body = polygon::difference(&polygon::difference(shapes, dense), &shared_body);
            let spacing = settings.support_spacing;
            (directions.iter())
                .flat_map(|&d| polygon::hatch(&body, spacing, d, 0.5 * width))
                .collect::<Vec<_>>()
        };
        // Piece by piece (a branch of a tree, a column of grid supports),
        // every one with its lines right after its loop, instead of all
        // loops and then all lines: the pieces are toured once, not twice.
        // Pieces joined by the supports and the model of the layer (see
        // `support_travel_area`) are a group: the travels between them need
        // no retraction, so the next piece is one of the same group unless
        // one of another group is nearer by more than the travel that a
        // retraction (pulling back and pushing forward) takes as long as.
        let groups = support_travel_area(area, &slices[index], settings);
        let retraction = retraction_travel(settings);
        let islands = inner
            .iter()
            .map(|shape| {
                let group = shape
                    .first()
                    .and_then(|outline| outline.first())
                    .and_then(|&p| {
                        groups
                            .iter()
                            .position(|group| point_inside(std::slice::from_ref(group), p))
                    });
                let shape = vec![shape.clone()];
                let mut own = simplified(&shape);
                // Loops given to the interface above stay there.
                own.retain(|contour| loops.contains(contour));
                (group, own, hatch(&shape))
            })
            .filter(|(_, own, lines)| !own.is_empty() || !lines.is_empty())
            .collect();
        shared
            .support
            .push(Work::Islands(islands, PathKind::Support, width, retraction));
        if let Some(height) = combined.filter(|_| !shared_body.is_empty()) {
            let (along, across) = support_directions(settings);
            let directions: &[HatchDirection] = match settings.support_pattern {
                SupportPattern::Lines => &[along],
                SupportPattern::Grid => &[along, across],
                SupportPattern::Hollow => &[],
            };
            let lines = (directions.iter())
                .map(|&d| {
                    let lines =
                        polygon::hatch(&shared_body, settings.support_spacing, d, 0.5 * width);
                    Work::Lines(lines, PathKind::Support, 0.0)
                })
                .collect();
            shared.support.push(Work::Combined(lines, height));
        }
        let crossing = crossing_interface(supports, index);
        interface_work(
            &polygon::intersection(&inner, dense),
            &crossing,
            index,
            settings,
            &mut shared.interface,
        );
    }
    // Supports may have a width of their own.
    shared.support = with_widths(shared.support, settings);
    shared.interface = with_widths(shared.interface, settings);
    // The top of the interface, with no support on the layer above it:
    // ironed, across the support lines at 45 degrees.
    if let Some((area, dense)) = support.filter(|_| settings.support_ironing) {
        let inner = polygon::offset(&polygon::intersection(area, dense), -0.5 * width);
        let top = match supports.get(index + 1) {
            Some((above, _)) if !above.is_empty() => polygon::difference(&inner, above),
            _ => inner,
        };
        let top = polygon::clean(top, width * width, 0.0);
        if !top.is_empty() {
            let direction = HatchDirection::degrees(settings.support_angle + 45.0);
            let lines = polygon::hatch(&top, settings.ironing_spacing, direction, 0.5 * width);
            (shared.interface).push(Work::Lines(lines, PathKind::Ironing, 2.0 * width));
        }
    }
    shared
}

/// With `independent_support_layer_height` the gaps of the supports of
/// `layers` (the model's, of `heights`, `supports` their areas) are
/// exact, as if the supports had layers of their own; both were rounded up
/// to whole layers (see [`gap_layers`]). The lowest layer of a support
/// standing on the model reaches down by what `support_bottom_z_distance`
/// was rounded up by: its lines there are that much higher. Every top of
/// the supports gets a thin layer of interface as thick as
/// `support_top_z_distance` was rounded up by, right after the layer whose
/// supports it covers, with that layer's support extruder. With layers of
/// different heights a top ending under several surfaces makes up the
/// smallest of their differences, so that no gap gets too small.
fn exact_support_gaps(
    layers: &mut Vec<Layer>,
    supports: &[(Shapes, Shapes)],
    heights: &[f64],
    settings: &Settings,
) {
    let count = supports.len().min(layers.len()).min(heights.len());
    if !settings.independent_support_layer_height || count == 0 {
        return;
    }
    // The gap of `layers` empty layers right below layer `j` beyond
    // `distance`; none where it is close enough.
    let beyond = |distance: f64, j: usize, layers: usize| {
        let gap: f64 = heights[j.saturating_sub(layers)..j].iter().sum();
        let extra = gap - distance;
        (distance > 0.0 && extra >= 0.01).then_some(extra)
    };
    let width = width_of(settings, PathKind::Support);
    let distance = settings.support_bottom_z_distance;
    let bottom = gap_layers(distance, heights, settings);
    for index in 1..count {
        let Some(extra) = beyond(distance, index, bottom[index]) else {
            continue;
        };
        let (area, _) = &supports[index];
        let below = &supports[index - 1].0;
        // Where a support starts: on the model, not on the bed.
        let start = polygon::difference(area, &polygon::offset(below, 0.5 * width));
        let start = polygon::clean(start, width * width, 0.0);
        if !start.is_empty() {
            reach_down(&mut layers[index], &start, heights[index] + extra);
        }
    }
    // What the top of the supports on every layer makes up: the gaps of
    // the surfaces whose supports end there.
    let distance = settings.support_top_z_distance;
    let top = gap_layers(distance, heights, settings);
    let mut extras: Vec<Option<f64>> = vec![None; count];
    for (j, &gap) in top.iter().enumerate() {
        let Some(index) = j.checked_sub(gap + 1).filter(|&i| i < count) else {
            continue;
        };
        if let Some(extra) = beyond(distance, j, gap) {
            extras[index] = Some(extras[index].map_or(extra, |e: f64| e.min(extra)));
        }
    }
    let spacing = match settings.support_interface_spacing {
        s if s > 0.0 => s.max(width),
        _ => SUPPORT_INTERFACE_SPACING * width,
    };
    let (_, across) = support_directions(settings);
    for index in (0..count).rev() {
        let (area, _) = &supports[index];
        let Some(extra) = extras[index].filter(|_| !area.is_empty()) else {
            continue;
        };
        let top = match supports.get(index + 1) {
            Some((above, _)) if !above.is_empty() => polygon::difference(area, above),
            _ => area.clone(),
        };
        let top = polygon::clean(polygon::offset(&top, -0.5 * width), width * width, 0.0);
        if top.is_empty() {
            continue;
        }
        let layer = &layers[index];
        let support = (layer.paths.iter())
            .find(|p| matches!(p.kind, PathKind::Support | PathKind::SupportInterface));
        let Some(extruder) = support.map(|p| p.extruder) else {
            continue;
        };
        let last = layer.paths.last().and_then(|p| p.points.last());
        let mut position = last.copied().unwrap_or([0.0, 0.0]);
        let lines = polygon::hatch(&top, spacing, across, 0.5 * width);
        let mut paths = Vec::new();
        for piece in with_widths(
            vec![Work::Lines(lines, PathKind::SupportInterface, 0.0)],
            settings,
        ) {
            push_work(piece, &mut position, &mut paths, &NO_MARKS);
        }
        for path in &mut paths {
            path.extruder = extruder;
        }
        let thin = Layer {
            z: layer.z + extra,
            height: extra,
            paths,
            spiral: false,
        };
        layers.insert(index + 1, thin);
    }
}

/// The support lines of `layer` within `start` printed `height` high: cut
/// at its edge, the pieces inside get that height.
fn reach_down(layer: &mut Layer, start: &Shapes, height: f64) {
    let grown = polygon::offset(start, 1e-3);
    let mut paths = Vec::with_capacity(layer.paths.len());
    for path in std::mem::take(&mut layer.paths) {
        if !matches!(path.kind, PathKind::Support | PathKind::SupportInterface)
            || path.height.is_some()
        {
            paths.push(path);
            continue;
        }
        let mut line = path.points.clone();
        if path.closed
            && let Some(&first) = line.first()
        {
            line.push(first);
        }
        let line = [line];
        let inside = polygon::clip_polylines(&grown, &line);
        if inside.is_empty() {
            paths.push(path);
            continue;
        }
        // A box around the line, for what lies outside `start`.
        let (lo, hi) = line[0].iter().fold(
            ([f64::MAX, f64::MAX], [f64::MIN, f64::MIN]),
            |(lo, hi), p| {
                (
                    [lo[0].min(p[0]), lo[1].min(p[1])],
                    [hi[0].max(p[0]), hi[1].max(p[1])],
                )
            },
        );
        let corners = vec![
            [lo[0] - 1.0, lo[1] - 1.0],
            [hi[0] + 1.0, lo[1] - 1.0],
            [hi[0] + 1.0, hi[1] + 1.0],
            [lo[0] - 1.0, hi[1] + 1.0],
        ];
        let bounds = vec![vec![corners]];
        let outside = polygon::clip_polylines(&polygon::difference(&bounds, &grown), &line);
        let piece = |points: Vec<Point>, high: Option<f64>| Path {
            points,
            closed: false,
            height: high,
            ..path.clone()
        };
        paths.extend(outside.into_iter().map(|p| piece(p, None)));
        paths.extend(inside.into_iter().map(|p| piece(p, Some(height))));
    }
    layer.paths = paths;
}

/// The layers whose support lines are printed together with those of layer
/// `index` (`support_layer_height`): groups of consecutive layers from the
/// second one up, together at most `most` thick. `None` for a layer alone
/// in its group, and for 0.
fn support_layer_group(
    heights: &[f64],
    index: usize,
    most: f64,
) -> Option<std::ops::RangeInclusive<usize>> {
    if most <= 0.0 || index == 0 {
        return None;
    }
    let mut start = 1;
    while start < heights.len() {
        let (mut end, mut total) = (start, heights[start]);
        while end + 1 < heights.len() && total + heights[end + 1] <= most + 1e-9 {
            end += 1;
            total += heights[end];
        }
        if index <= end {
            return (end > start).then_some(start..=end);
        }
        start = end + 1;
    }
    None
}

/// Where a travel from one support piece of a layer to another needs no
/// retraction: over the supports (`support`) or the model (`slice`) of the
/// layer, joined across the gap kept between them (`support_xy_distance`,
/// up to half a line width more), so that the nozzle does not leave
/// printed material on the way from one branch or column to the next one
/// beside or beyond the model.
// ponytail: the model of the layer counts even where it hangs free on
// supports printed later; a travel over a gap no wider than the side
// distance plus half a line width does not retract.
fn support_travel_area(support: &Shapes, slice: &Shapes, settings: &Settings) -> Shapes {
    let gap = 0.5 * (support_xy_distance(settings) + 0.5 * settings.line_width);
    let joined = polygon::offset(&polygon::union(support, slice), gap);
    polygon::offset(&joined, -gap)
}

/// How far the nozzle travels in the time a retraction takes (pulling the
/// filament back and pushing it forward again), in mm: what a way round
/// that saves the retraction may cost.
// ponytail: z hop and wipe are not counted, and it is the retraction of
// the plate, not one that an extruder or a height range may have.
fn retraction_travel(settings: &Settings) -> f64 {
    let deretraction_speed = if settings.deretraction_speed > 0.0 {
        settings.deretraction_speed
    } else {
        settings.retraction_speed
    };
    settings.travel_speed
        * settings.retraction_length
        * (1.0 / settings.retraction_speed + 1.0 / deretraction_speed)
}

/// Whether at most a tenth of `shape` lies outside `area`.
fn lies_in(shape: &polygon::Shape, area: &Shapes) -> bool {
    let shape = vec![shape.clone()];
    let outside = polygon::area(&polygon::difference(&shape, area));
    outside <= 0.1 * polygon::area(&shape)
}

/// The part of the dense interface of layer `index` of `supports` that
/// lies on an odd number of interface layers: there the interface lines
/// run along the support lines (see [`interface_work`]). Interface under a
/// carried surface counts its layers from the bottom, so its lowest layer
/// crosses the support lines below it; interface standing on the model
/// (`support_bottom_interface_layers`) counts from the top, so its highest
/// layer crosses the support lines above it. Every interface layer crosses
/// the one below it.
fn crossing_interface(supports: &[(Shapes, Shapes)], index: usize) -> Shapes {
    let dense = |i: usize| supports.get(i).map(|(_, dense)| dense);
    let Some(here) = dense(index).filter(|d| !d.is_empty()) else {
        return Vec::new();
    };
    // From below: `odd` where the stack is an odd number of layers deep
    // under this layer; `on_model` where the stack ends on a layer with no
    // support under it.
    let mut odd: Shapes = Vec::new();
    let mut on_model: Shapes = Vec::new();
    let mut deeper = here.clone();
    for depth in 1..=index {
        let below = dense(index - depth).cloned().unwrap_or_default();
        let next = polygon::intersection(&deeper, &below);
        let ends = polygon::difference(&deeper, &next);
        if !ends.is_empty() {
            let support = supports
                .get(index - depth)
                .map_or(Vec::new(), |(area, _)| area.clone());
            on_model = polygon::union(&on_model, &polygon::difference(&ends, &support));
        }
        if depth % 2 == 1 {
            odd = polygon::union(&odd, &next);
        } else {
            odd = polygon::difference(&odd, &next);
        }
        if next.is_empty() {
            break;
        }
        deeper = next;
    }
    if on_model.is_empty() {
        return odd;
    }
    // From above, for the stacks that stand on the model.
    let mut odd_above: Shapes = Vec::new();
    let mut higher = polygon::intersection(here, &on_model);
    for depth in 1.. {
        let Some(above) = dense(index + depth) else {
            break;
        };
        let next = polygon::intersection(&higher, above);
        if depth % 2 == 1 {
            odd_above = polygon::union(&odd_above, &next);
        } else {
            odd_above = polygon::difference(&odd_above, &next);
        }
        if next.is_empty() {
            break;
        }
        higher = next;
    }
    polygon::union(
        &polygon::difference(&odd, &on_model),
        &polygon::intersection(&odd_above, &on_model),
    )
}

/// The direction of the support lines (`support_angle`) and the one across
/// them; at the usual 45 degrees with exact arithmetic.
fn support_directions(settings: &Settings) -> (HatchDirection, HatchDirection) {
    let angle = settings.support_angle;
    if angle == 45.0 {
        (HatchDirection::Diagonal45, HatchDirection::Diagonal135)
    } else {
        (
            HatchDirection::degrees(angle),
            HatchDirection::degrees(angle + 90.0),
        )
    }
}

/// The dense interface of a support in `area` (where the middles of its
/// lines may go), in `support_interface_pattern`: close lines across the
/// walls below carry the surface, concentric loops follow its outline, a
/// grid crosses lines in both directions. Lines cross the support lines
/// on the lowest interface layer and turn by 90 degrees from one interface
/// layer to the next: they run along the support lines in `odd` (see
/// [`crossing_interface`]), across them elsewhere.
// ponytail: concentric loops leave out narrow tails of wider parts of the
// interface (parts too narrow for any loop get lines instead); the loop
// around the whole support stays support where the piece it goes round
// is not nearly all interface.
fn interface_work(
    area: &Shapes,
    odd: &Shapes,
    index: usize,
    settings: &Settings,
    work: &mut Vec<Work>,
) {
    let width = width_of(settings, PathKind::Support);
    let spacing = if settings.support_interface_spacing > 0.0 {
        settings.support_interface_spacing.max(width)
    } else {
        SUPPORT_INTERFACE_SPACING * width
    };
    let kind = PathKind::SupportInterface;
    let pattern = settings.support_interface_pattern;
    let mut lined = area;
    let narrow: Shapes;
    if pattern == SupportInterfacePattern::Concentric {
        let (wide, rest): (Shapes, Shapes) = area
            .iter()
            .cloned()
            .partition(|shape| !polygon::offset(&vec![shape.clone()], -0.5 * spacing).is_empty());
        let (loops, _) = infill::concentric(&wide, spacing, width, false);
        work.push(Work::Loops(loops, kind, width, SeamPosition::Nearest));
        narrow = rest;
        lined = &narrow;
    }
    // Across the support lines and, where the interface lies on an odd
    // number of interface layers, along them.
    let (along, across) = support_directions(settings);
    if pattern == SupportInterfacePattern::Grid {
        // Both directions everywhere; which comes first still alternates.
        let (first, second) = if index.is_multiple_of(2) {
            (across, along)
        } else {
            (along, across)
        };
        for direction in [first, second] {
            let lines = polygon::hatch(area, spacing, direction, 0.5 * width);
            work.push(Work::Lines(lines, kind, 0.0));
        }
        return;
    }
    let mut lines = Vec::new();
    if odd.is_empty() {
        lines = polygon::hatch(lined, spacing, across, 0.5 * width);
    } else {
        let even = polygon::difference(lined, odd);
        lines.extend(polygon::hatch(&even, spacing, across, 0.5 * width));
        let odd = polygon::intersection(lined, odd);
        lines.extend(polygon::hatch(&odd, spacing, along, 0.5 * width));
    }
    work.push(Work::Lines(lines, kind, 0.0));
}

/// The walls of `slice`, where modifiers ask for walls of their own
/// (`wall_loops`, `wall_order`, `seam_position`, `only_one_wall_top`): the
/// part inside each of them and the rest each get their walls with their
/// settings, along the borders between them too, as in [`walls`]. The
/// fill areas of all parts together are the fill area of the layer.
fn modifier_walls(
    slice: &Shapes,
    model: &[Shapes],
    index: usize,
    settings: &Settings,
    modifiers: &[(Shapes, Settings)],
) -> (Vec<Work>, Shapes, bool) {
    let own_walls = |inside: &Settings| {
        inside.wall_loops != settings.wall_loops
            || inside.wall_order != settings.wall_order
            || inside.seam_position != settings.seam_position
            || inside.only_one_wall_top != settings.only_one_wall_top
    };
    let own: Vec<&(Shapes, Settings)> = modifiers.iter().filter(|(_, s)| own_walls(s)).collect();
    if own.is_empty() {
        return walls(slice, model, index, settings);
    }
    let taken = own
        .iter()
        .fold(Shapes::new(), |all, (area, _)| polygon::union(&all, area));
    let mut parts = vec![(polygon::difference(slice, &taken), settings)];
    parts.extend(
        own.iter()
            .map(|(area, inside)| (polygon::intersection(slice, area), inside)),
    );
    let (mut work, mut fill_area, mut thin) = (Vec::new(), Shapes::new(), false);
    for (part, part_settings) in parts {
        if part.is_empty() {
            continue;
        }
        let (part_work, part_fill, part_thin) = walls(&part, model, index, part_settings);
        work.extend(part_work);
        fill_area = polygon::union(&fill_area, &part_fill);
        thin |= part_thin;
    }
    (work, fill_area, thin)
}

/// The walls of one layer `slice` of a region with `settings`, in the
/// order they are printed, with the lines in narrow parts and gaps; the
/// area left inside them for infill; and whether a noticeable part of the
/// slice is too narrow to be covered by a wall. `model` is the whole model
/// on every layer. With `wall_generator = arachne` the strips and rings of
/// even thickness that the walls fill get as many walls as fit, as wide
/// as the thickness needs (see [`even_walls`]), and tapering strips lines
/// along their middle as many as their thickness holds at every place (see
/// [`tapered_walls`]).
fn walls(
    slice: &Shapes,
    model: &[Shapes],
    index: usize,
    settings: &Settings,
) -> (Vec<Work>, Shapes, bool) {
    if settings.wall_generator != WallGenerator::Arachne {
        return fixed_walls(slice, model, index, settings);
    }
    let mut rest = Shapes::new();
    let mut even = Vec::new();
    let mut tapered = Vec::new();
    for shape in slice {
        if let Some(own) = even_walls(shape, index, settings) {
            even.push((shape.clone(), own));
        } else if let Some(work) = tapered_walls(shape, index, settings) {
            tapered.extend(work);
        } else {
            rest.push(shape.clone());
        }
    }
    if even.is_empty() && tapered.is_empty() {
        return fixed_walls(slice, model, index, settings);
    }
    let (mut work, fill_area, mut thin) = match rest.is_empty() {
        true => (Vec::new(), Shapes::new(), false),
        false => fixed_walls(&rest, model, index, settings),
    };
    // The walls fill the strip; nothing is left for infill.
    for (shape, own) in even {
        let (strip, _, strip_thin) = fixed_walls(&vec![shape], model, index, &own);
        work.push(Work::Widths(strip, LineWidths::of(&own)));
        thin |= strip_thin;
    }
    // So do the lines of tapering strips.
    work.extend(tapered);
    (work, fill_area, thin)
}

/// The settings for the walls of `shape` on layer `index` when it is a
/// strip or ring of even thickness that `settings` fill with walls (with a
/// line along the middle for an odd number): as many walls as the
/// thickness holds lines of about `line_width`, all as wide as needed to
/// fill it exactly, the way Arachne spreads the thickness over its walls.
/// None for anything else, for a single line (see [`split_wide`]) and when
/// the widths would hardly change.
// ponytail: the thickness is that of a strip of the shape's area and
// perimeter, and the shape counts as even when shrinking it by a little
// more than half of that leaves nothing.
fn even_walls(shape: &polygon::Shape, index: usize, settings: &Settings) -> Option<Settings> {
    let walls = wall_count(settings, index) as usize;
    let width = settings.line_width;
    if walls == 0 || width <= 0.0 {
        return None;
    }
    let one = vec![shape.clone()];
    let area = polygon::area(&one);
    let half_perimeter: f64 = shape.iter().map(|c| line_length(c, true)).sum::<f64>() / 2.0;
    // A strip of length l and thickness t: area l t, half perimeter l + t.
    let disc = half_perimeter * half_perimeter - 4.0 * area;
    if area <= 0.0 || disc < 0.0 {
        return None;
    }
    let thickness = (half_perimeter - disc.sqrt()) / 2.0;
    let lines = (thickness / width).round() as usize;
    if !(2..=2 * walls).contains(&lines) {
        return None;
    }
    let bead = thickness / lines as f64;
    if (bead - width).abs() < 0.02 * width
        || !polygon::offset(&one, -0.55 * thickness - 0.01).is_empty()
    {
        return None;
    }
    let mut own = settings.clone();
    own.wall_loops = (lines / 2) as u32;
    own.alternate_extra_wall = false;
    own.line_width = bead;
    own.outer_wall_line_width = bead;
    own.inner_wall_line_width = bead;
    own.solid_infill_line_width = bead;
    // Nothing is left for infill: the middle of an odd number is a gap.
    own.infill_overlap = 0.0;
    own.wall_generator = WallGenerator::Classic;
    Some(own)
}

/// The walls of `slice` with lines of the widths `settings` give, as
/// [`walls`] describes.
fn fixed_walls(
    slice: &Shapes,
    model: &[Shapes],
    index: usize,
    settings: &Settings,
) -> (Vec<Work>, Shapes, bool) {
    let width = settings.line_width;
    let walls = wall_count(settings, index) as usize;
    let mut work = Vec::new();
    // Wall 0 is the outer one; walls and infill may have widths of their own.
    let wall_width = |k: usize| {
        let kind = if k == 0 {
            PathKind::OuterWall
        } else {
            PathKind::InnerWall
        };
        width_of(settings, kind)
    };
    // How far inside the contour the inner edge of wall k - 1 lies; with
    // equal widths exactly k widths, as without widths of their own.
    let (outer, inner) = (wall_width(0), wall_width(1));
    let edge = |k: usize| match k {
        0 => 0.0,
        _ => k as f64 * inner + (outer - inner),
    };
    let solid_width = width_of(settings, PathKind::SolidInfill);

    // Walls: centre lines half a width inside the contour, then one width
    // further in for every additional loop. Printed from the inside out.
    let mut wall_shapes: Vec<Shapes> = (0..walls)
        .map(|k| match k {
            0 => polygon::offset(slice, -0.5 * outer),
            _ => polygon::offset(slice, -((0.5 + k as f64) * inner + (outer - inner))),
        })
        .collect();
    // Where the area a wall has to cover (the slice, or what lies inside the
    // previous wall) is between one and two widths wide, the wall's centre
    // area is narrower than a width: its loop runs out and back with its
    // sides closer than a width and deposits up to twice the material. Those
    // parts are what shrinking the centre area by half a width and growing it
    // back does not reach; long ones are taken out of the wall, so that the
    // missed regions below get a line of their own width instead.
    for (k, centre) in wall_shapes.iter_mut().enumerate() {
        if centre.is_empty() {
            break;
        }
        let width = wall_width(k);
        let shrunk = polygon::offset(centre, -(0.5 * width - FOLD_MARGIN));
        let folds: Shapes = polygon::difference(centre, &polygon::offset(&shrunk, 0.5 * width))
            .into_iter()
            .filter(|shape| line_length(&shape[0], true) >= 2.0 * MIN_FOLD_LENGTH * width)
            .collect();
        if !folds.is_empty() {
            *centre = polygon::difference(centre, &polygon::offset(&folds, FOLD_MARGIN));
        }
    }

    let overlap = settings.infill_overlap / 100.0;
    let fill_area = fill_area(slice, settings, index);

    // Wall k covers its centre line grown by half a width, but nothing of
    // the area k + 1 widths inside the contour; the infill covers the fill
    // area grown back to the innermost wall. So what the area k widths
    // inside (the slice itself for k = 0) has beyond the grown wall k, or
    // beyond the grown fill area for k = walls, is covered by nothing:
    // regions too narrow for the outer wall (thin walls), gaps between
    // walls and gaps between the walls and the infill. Rounded corners
    // always lose a little; only regions wide and long enough get a line.
    let reaches = wall_shapes
        .iter()
        .enumerate()
        .map(|(k, centre)| (centre, 0.5 * wall_width(k)))
        .chain(std::iter::once((
            &fill_area,
            (0.5 - overlap).max(0.0) * solid_width,
        )));
    let mut thin_lines = Vec::new();
    let mut gap_lines = Vec::new();
    let total = polygon::area(slice);
    let mut covered = total;
    for (k, (centre, reach)) in reaches.enumerate() {
        // The lines in what wall k misses are as wide as it; those between
        // the walls and the infill as the inner walls.
        let width = wall_width(k);
        let eroded;
        let inside = if k == 0 {
            slice
        } else {
            eroded = polygon::offset(slice, -edge(k));
            &eroded
        };
        // Further in there is nothing either.
        if inside.is_empty() {
            break;
        }
        let inside_area = polygon::area(inside);
        // Growing a shape is slow; most of the time an estimate shows that
        // nothing worth a line is missed.
        // With Arachne, thin parts of the model get lines from
        // `min_feature_size` on, at least `min_bead_width` wide.
        let arachne = k == 0 && settings.wall_generator == WallGenerator::Arachne;
        let (thinnest, narrowest) = match arachne {
            true => (
                0.01 * settings.min_feature_size * settings.nozzle_diameter,
                0.01 * settings.min_bead_width * settings.nozzle_diameter,
            ),
            false => (MIN_THIN_WIDTH * width, 0.0),
        };
        let least = thinnest * width;
        let estimate = inside_area - grown_area(centre, reach) - corner_loss(inside, reach);
        let reached = if estimate < least {
            None
        } else {
            Some(polygon::offset(centre, reach))
        };
        let missed_area = reached
            .as_ref()
            .map_or(estimate, |r| inside_area - polygon::area(r));
        if k == 0 {
            covered = total - missed_area.max(0.0);
        }
        let Some(reached) = reached.filter(|_| missed_area >= least) else {
            continue;
        };
        let missed = polygon::difference(inside, &reached);
        let (lines, regions) = centre_lines_from(missed, width, thinnest, narrowest);
        let lines = match settings.wall_generator {
            WallGenerator::Arachne => split_wide(
                lines,
                SPLIT_WIDTH * width,
                0.01 * settings.wall_transition_length * settings.nozzle_diameter,
            ),
            WallGenerator::Classic => lines,
        };
        if k == 0 {
            covered += polygon::area(&regions);
            thin_lines = lines;
        } else {
            gap_lines.extend(lines);
        }
    }
    // What the outer wall and the lines in narrow regions do not cover is
    // lost. Report only a noticeable share.
    let thin = total - covered > (0.02 * total).max(outer * outer);

    // With only one wall on top surfaces, the inner walls and the gaps
    // between them give way to the top surface where nothing lies above;
    // the fill area reaches out to the outer wall there.
    let top = match model.get(index + 1) {
        _ if !settings.only_one_wall_top || walls < 2 || index == 0 => Vec::new(),
        Some(above) => top_strips(&polygon::difference(slice, above), settings),
        None => top_strips(slice, settings),
    };
    let keep = if top.is_empty() {
        Vec::new()
    } else {
        polygon::difference(&polygon::offset(slice, width), &top)
    };
    if !top.is_empty() {
        gap_lines = gap_lines
            .into_iter()
            .flat_map(|(mut points, closed, width)| {
                if closed {
                    points.push(points[0]);
                }
                polygon::clip_polylines(&keep, &[points])
                    .into_iter()
                    .map(move |piece| (piece, false, width))
            })
            .collect();
    }
    let fill_area = if top.is_empty() {
        fill_area
    } else {
        let one_wall = polygon::offset(slice, -(outer + (0.5 - overlap) * solid_width));
        polygon::union(&fill_area, &polygon::intersection(&one_wall, &top))
    };

    // Wall 0 is the outer one.
    let mut order: Vec<usize> = (0..walls).collect();
    if settings.wall_order == WallOrder::InnerOuter {
        order.reverse();
    }
    // The pieces of the inner walls cut back for a top surface, with their
    // wall, joined after the last inner wall is printed.
    let last_inner = order.iter().rev().copied().find(|&k| k > 0);
    let mut cut: Vec<(usize, Vec<Point>)> = Vec::new();
    for k in order {
        let kind = if k == 0 {
            PathKind::OuterWall
        } else {
            PathKind::InnerWall
        };
        let mut loops: Vec<Contour> = contours(&wall_shapes[k])
            .iter()
            .map(|contour| polygon::simplify(contour, PATH_RESOLUTION))
            .collect();
        // The first layer stays smooth, so that it sticks.
        if k == 0 && settings.fuzzy_skin && index > 0 {
            loops = loops
                .iter()
                .enumerate()
                .map(|(number, contour)| fuzz(contour, index, number, settings))
                .collect();
        }
        if settings.seam_position == SeamPosition::Random {
            loops = loops
                .into_iter()
                .enumerate()
                .map(|(number, contour)| {
                    let at = noise(index as u64, k as u64, number as u64 + SEAM_SEED);
                    starting_at(contour, at)
                })
                .collect();
        }
        let width = wall_width(k);
        // Inner walls that cross a top surface keep only their parts off it.
        let mut pieces = Vec::new();
        if k > 0 && !top.is_empty() {
            loops.retain(|contour| {
                let mut line = contour.clone();
                line.push(contour[0]);
                let line = [line];
                if polygon::clip_polylines(&top, &line).is_empty() {
                    return true;
                }
                pieces.extend(
                    polygon::clip_polylines(&keep, &line)
                        .into_iter()
                        .filter(|piece| line_length(piece, false) >= width)
                        .map(|piece| (k, piece)),
                );
                false
            });
        }
        let walls = Work::Loops(loops, kind, width, settings.seam_position);
        work.push(match settings.staggered_inner_seams && k > 0 {
            true => Work::Staggered(vec![walls], k as f64 * width),
            false => walls,
        });
        cut.extend(pieces);
        if Some(k) == last_inner && !cut.is_empty() {
            // Within the outer wall.
            let within = polygon::offset(slice, -edge(1));
            let joined = join_cut_walls(std::mem::take(&mut cut), 2.0 * width, &within);
            work.push(Work::Polylines(joined, kind, 0.0));
        }
        if k == 0 && !thin_lines.is_empty() {
            work.push(Work::Centred(std::mem::take(&mut thin_lines), kind));
        }
    }
    if !gap_lines.is_empty() {
        work.push(Work::Centred(gap_lines, PathKind::GapFill));
    }
    (work, fill_area, thin)
}

/// Generates the walls and infill of one layer of a region, in the order
/// they are printed. `slices` is the region on every layer, `model` the
/// whole model, which carries the region where it bridges. `lightning` are
/// the lines of lightning infill planned for the layer (see
/// [`lightning_infill`]). `modifiers` are the parts of the region inside
/// modifiers on this layer, with their settings (see
/// [`objects::modifiers_at`]). `layers` gives the settings of the other
/// layers of the region. The flag tells whether a noticeable part of the
/// layer is too narrow to be covered by a wall.
#[allow(clippy::too_many_arguments)]
fn region_work(
    slices: &[Shapes],
    model: &[Shapes],
    heights: &[f64],
    index: usize,
    lightning: &[[Point; 2]],
    settings: &Settings,
    modifiers: &[(Shapes, Settings)],
    layers: &LayerSettings,
) -> (Vec<Work>, bool) {
    let slice = &*printed_slice(slices, index, settings);
    let width = settings.line_width;
    let solid_width = width_of(settings, PathKind::SolidInfill);
    let (mut work, fill_area, thin) = modifier_walls(slice, model, index, settings, modifiers);

    if fill_area.is_empty() {
        return (work, thin);
    }
    // Top and bottom surfaces are those of the whole model: where a region
    // of one extruder or object sits on another, neither gets a shell.
    let (solid, sparse) = split_solid_sparse(model, heights, index, &fill_area, settings);
    let (solid, sparse) = if modifiers.is_empty() {
        (solid, sparse)
    } else {
        let split = (solid, sparse);
        modifier_shells(
            model, heights, index, &fill_area, split, settings, modifiers,
        )
    };
    // Small pieces of sparse infill are filled solid.
    let (solid, sparse) = if settings.min_sparse_infill_area > 0.0 {
        let (small, sparse): (Shapes, Shapes) = sparse.into_iter().partition(|shape| {
            polygon::area(std::slice::from_ref(shape)) < settings.min_sparse_infill_area
        });
        (polygon::union(&solid, &small), sparse)
    } else {
        (solid, sparse)
    };
    // Sparse infill combined over several layers.
    let (sparse, combined) = combined_sparse(
        slices, model, heights, index, sparse, settings, modifiers, layers,
    );

    let turn = if index.is_multiple_of(2) { 0.0 } else { 90.0 };
    let direction = HatchDirection::degrees(settings.infill_angle + turn);
    let other = HatchDirection::degrees(settings.infill_angle + turn + 90.0);
    let min_length = 0.5 * width;

    let (solid, sparse) = if index > 0 {
        let (bridges, solid, sparse) =
            split_bridges(&model[index - 1], &fill_area, solid, sparse, width);
        // Thick bridges are round strands as wide as the nozzle and that far
        // apart; their height gives them the cross section of a circle.
        let (spacing, round) = match settings.thick_bridges {
            true => {
                let d = settings.nozzle_diameter;
                (d, Some(std::f64::consts::FRAC_PI_4 * d))
            }
            false => (width, None),
        };
        // Where the walls of the layer start in `work`.
        let mut first_walls = 0;
        for (bridge, across, anchored) in bridges {
            // A bridge without anchors at both ends grows out from what
            // carries it instead, line by line.
            if !anchored && settings.extra_perimeters_on_overhangs {
                let lines = overhang_perimeters(&bridge, &model[index - 1], width);
                // One after the other, in the order they grow, and before
                // the walls, which then lean on them instead of hanging in
                // the air.
                let grown: Vec<Work> = (lines.into_iter())
                    .map(|l| Work::Polylines(vec![l], PathKind::Bridge, 0.0))
                    .collect();
                let count = grown.len();
                work.splice(first_walls..first_walls, grown);
                first_walls += count;
                continue;
            }
            let lines = polygon::hatch(&bridge, spacing, across, min_length);
            let lines = Work::Lines(lines, PathKind::Bridge, 2.0 * spacing);
            work.push(match round {
                Some(height) => Work::Combined(vec![lines], height),
                None => lines,
            });
        }
        (solid, sparse)
    } else {
        (solid, sparse)
    };
    // The bottom surface on the bed and the top surfaces may have a pattern
    // of their own.
    // Bottom and top surfaces are line types of their own. Above the first
    // layer whatever has nothing below it is a bridge (see `split_bridges`).
    let angle = settings.infill_angle + turn;
    let (solid, bottom) = match index {
        0 => infill::surface(
            solid,
            None,
            settings.bottom_surface_pattern,
            angle,
            solid_width,
            PathKind::BottomSurface,
        ),
        _ => (solid, Vec::new()),
    };
    work.extend(bottom);
    let (solid, surface) = match index {
        0 => (solid, Vec::new()),
        _ => infill::surface(
            solid,
            model.get(index + 1),
            settings.top_surface_pattern,
            angle,
            width_of(settings, PathKind::TopSurface),
            PathKind::TopSurface,
        ),
    };
    // The rest in its own pattern, all of it a surface without anything
    // above that counts; straight lines need no split.
    let (solid, inside) = infill::surface(
        solid,
        None,
        settings.internal_solid_pattern,
        angle,
        solid_width,
        PathKind::SolidInfill,
    );
    work.extend(inside);
    let solid_lines = polygon::hatch(&solid, solid_width, direction, min_length);
    // Joined by straight links; following the boundary instead (as sparse
    // rectilinear infill does) saves a few travels but adds many points.
    work.push(Work::Lines(
        solid_lines,
        PathKind::SolidInfill,
        2.0 * solid_width,
    ));
    work.extend(surface);

    // The sparse infill, inside modifiers with their settings.
    for (part, own) in sparse_parts(&sparse, settings, modifiers) {
        sparse_infill(&mut work, &part, &fill_area, index, lightning, own);
    }
    if let Some((parts, height)) = combined {
        for (area, own) in parts {
            let mut tall = Vec::new();
            sparse_infill(&mut tall, &area, &fill_area, index, lightning, own);
            work.push(Work::Combined(tall, height));
        }
    }
    if settings.ironing {
        // The part of the fill area that nothing covers: the top surface.
        // The lines cross those of the solid infill below them.
        let top = match model.get(index + 1) {
            Some(above) => polygon::difference(&fill_area, above),
            None => fill_area.clone(),
        };
        // Only the topmost surface: the parts of the model that end on
        // this layer, with nothing of them on the layer above.
        let top = match (settings.ironing_type, model.get(index + 1)) {
            (slicer_profiles::IroningType::Top, Some(above)) => {
                let ending: Shapes = model[index]
                    .iter()
                    .filter(|&part| polygon::intersection(&vec![part.clone()], above).is_empty())
                    .cloned()
                    .collect();
                polygon::intersection(&top, &ending)
            }
            _ => top,
        };
        let top = polygon::clean(top, width * width, 0.0);
        if !top.is_empty() {
            let lines = polygon::hatch(&top, settings.ironing_spacing, other, min_length);
            work.push(Work::Lines(lines, PathKind::Ironing, 2.0 * width));
        }
    }
    (work, thin)
}

/// Appends the sparse infill of `sparse`, part of the fill area
/// `fill_area` of layer `index`, with the density, pattern and angle of
/// `settings`; `lightning` are the lines of lightning infill planned for
/// the layer.
fn sparse_infill(
    work: &mut Vec<Work>,
    sparse: &Shapes,
    fill_area: &Shapes,
    index: usize,
    lightning: &[[Point; 2]],
    settings: &Settings,
) {
    let width = width_of(settings, PathKind::SparseInfill);
    let turn = if index.is_multiple_of(2) { 0.0 } else { 90.0 };
    let direction = HatchDirection::degrees(settings.infill_angle + turn);
    let other = HatchDirection::degrees(settings.infill_angle + turn + 90.0);
    let min_length = 0.5 * settings.line_width;
    let density = settings.infill_density / 100.0;
    // Sparse lines overlap the innermost wall by `infill_overlap` of their
    // own width, not of the solid infill's that the fill area is spaced for.
    let overlap = settings.infill_overlap / 100.0;
    let shift = (0.5 - overlap) * (width_of(settings, PathKind::SolidInfill) - width);
    let moved;
    let (sparse, fill_area) = if shift != 0.0 && density > 0.0 && density < 1.0 {
        moved = along_walls(sparse, fill_area, shift);
        (&moved.0, &moved.1)
    } else {
        (sparse, fill_area)
    };
    if density > 0.0 {
        if density >= 1.0 {
            let width = width_of(settings, PathKind::SolidInfill);
            let lines = polygon::hatch(sparse, width, direction, min_length);
            work.push(Work::Lines(lines, PathKind::SolidInfill, 2.0 * width));
        } else {
            // Top of the layer, as in `generate_cancellable`.
            let z = settings.first_layer_height + index as f64 * settings.layer_height;
            let parallel = match settings.infill_pattern {
                InfillPattern::Rectilinear => Some(direction),
                InfillPattern::AlignedRectilinear => {
                    Some(HatchDirection::degrees(settings.infill_angle))
                }
                InfillPattern::CrossHatch => {
                    let block = ((z / (width / density)).floor() as i64).rem_euclid(2);
                    Some(HatchDirection::degrees(
                        settings.infill_angle + 90.0 * block as f64,
                    ))
                }
                _ => None,
            };
            match settings.infill_pattern {
                InfillPattern::Rectilinear
                | InfillPattern::AlignedRectilinear
                | InfillPattern::CrossHatch => {
                    // Line ends up to two spacings apart along the boundary
                    // are connected; the other patterns would cross lines.
                    let spacing = width / density;
                    let direction = parallel.unwrap_or(direction);
                    let lines = polygon::hatch(sparse, spacing, direction, min_length);
                    if settings.infill_connect {
                        let lines =
                            infill::connect(sparse, &lines, 2.0 * spacing, fill_area, width / 4.0);
                        work.push(Work::Polylines(lines, PathKind::SparseInfill, 0.0));
                    } else {
                        work.push(Work::Lines(lines, PathKind::SparseInfill, 0.0));
                    }
                }
                InfillPattern::Grid => {
                    // Two directions share the material, so each is half as dense.
                    for d in [direction, other] {
                        let lines = polygon::hatch(sparse, 2.0 * width / density, d, min_length);
                        work.push(Work::Lines(lines, PathKind::SparseInfill, 0.0));
                    }
                }
                InfillPattern::Triangles => {
                    let spacing = 3.0 * width / density;
                    let angle = settings.infill_angle;
                    for lines in infill::triangles(sparse, spacing, angle, min_length) {
                        work.push(Work::Lines(lines, PathKind::SparseInfill, 0.0));
                    }
                }
                InfillPattern::TriHexagon => {
                    // As much material as triangles; the middle set is not
                    // moved to meet the crossings of the other two.
                    let spacing = 3.0 * width / density;
                    for turn in [0.0, 60.0, 120.0] {
                        let d = HatchDirection::degrees(settings.infill_angle + turn);
                        let lines = polygon::hatch(sparse, spacing, d, min_length);
                        work.push(Work::Lines(lines, PathKind::SparseInfill, 0.0));
                    }
                }
                InfillPattern::Honeycomb3d => {
                    // Zig-zags are longer than straight lines: on average
                    // by about 15 %, so the rows lie that much farther apart.
                    let spacing = 1.15 * width / density;
                    let angle = settings.infill_angle;
                    let lines = infill::honeycomb_3d(sparse, spacing, z, angle, min_length);
                    work.push(Work::Polylines(lines, PathKind::SparseInfill, 0.0));
                }
                InfillPattern::HilbertCurve => {
                    let lines = infill::hilbert(sparse, width / density, min_length);
                    work.push(Work::Polylines(lines, PathKind::SparseInfill, 0.0));
                }
                InfillPattern::Gyroid => {
                    let angle = settings.infill_angle;
                    let lines = infill::gyroid(sparse, width / density, z, angle, min_length);
                    work.push(Work::Polylines(lines, PathKind::SparseInfill, 0.0));
                }
                InfillPattern::Honeycomb => {
                    let angle = settings.infill_angle;
                    let lines = infill::honeycomb(sparse, width / density, angle, min_length);
                    work.push(Work::Polylines(lines, PathKind::SparseInfill, 0.0));
                }
                InfillPattern::Cubic => {
                    // Three directions share the material, like triangles.
                    let spacing = 3.0 * width / density;
                    let angle = settings.infill_angle;
                    for lines in infill::cubic(sparse, spacing, z, angle, min_length) {
                        work.push(Work::Lines(lines, PathKind::SparseInfill, 0.0));
                    }
                }
                InfillPattern::Concentric => {
                    let (loops, _) = infill::concentric(sparse, width / density, width, false);
                    work.push(Work::Loops(
                        loops,
                        PathKind::SparseInfill,
                        width,
                        SeamPosition::Nearest,
                    ));
                }
                InfillPattern::Lightning => {
                    // Planned on the sparse area before bridges were taken
                    // out of it; what reaches into a bridge goes.
                    let lines: Vec<Vec<Point>> = lightning.iter().map(|l| l.to_vec()).collect();
                    let lines = polygon::clip_polylines(sparse, &lines);
                    work.push(Work::Polylines(lines, PathKind::SparseInfill, 0.0));
                }
            }
        }
    }
}

/// `sparse`, part of `fill_area`, with its edges along the walls moved
/// `shift` mm out towards them (in for a negative shift), and the fill
/// area moved alike. Its edges along the rest of the fill area (solid
/// infill, bridges) stay.
fn along_walls(sparse: &Shapes, fill_area: &Shapes, shift: f64) -> (Shapes, Shapes) {
    let moved = polygon::offset(fill_area, shift);
    let sparse = if shift > 0.0 {
        let rest = polygon::difference(fill_area, sparse);
        let grown = polygon::intersection(&polygon::offset(sparse, shift), &moved);
        polygon::difference(&grown, &rest)
    } else {
        polygon::intersection(sparse, &moved)
    };
    (sparse, moved)
}

/// `contour` with a point every `fuzzy_skin_point_distance` along it, each
/// moved sideways by a random amount of up to half the
/// `fuzzy_skin_thickness` either way. The amounts come from the layer, the
/// number of the contour and of the point, so every run is the same.
fn fuzz(contour: &[Point], layer: usize, number: usize, settings: &Settings) -> Contour {
    let step = settings.fuzzy_skin_point_distance;
    let half = settings.fuzzy_skin_thickness / 2.0;
    let mut points = Vec::new();
    let mut count: u64 = 0;
    for (i, &a) in contour.iter().enumerate() {
        let b = contour[(i + 1) % contour.len()];
        let length = distance(a, b);
        if length < 1e-9 {
            continue;
        }
        // Right of the direction of travel: away from the material.
        let normal = [(b[1] - a[1]) / length, -(b[0] - a[0]) / length];
        let parts = (length / step).ceil().max(1.0) as usize;
        for k in 0..parts {
            let t = k as f64 / parts as f64;
            let shift = (2.0 * noise(layer as u64, number as u64, count) - 1.0) * half;
            count += 1;
            points.push([
                a[0] + (b[0] - a[0]) * t + normal[0] * shift,
                a[1] + (b[1] - a[1]) * t + normal[1] * shift,
            ]);
        }
    }
    points
}

/// A number from 0 to 1 that looks random but depends only on the three
/// inputs (SplitMix64 on their mix).
/// Keeps the random seams apart from the random points of fuzzy skin.
const SEAM_SEED: u64 = 1 << 32;

/// `contour` turned to start at the point `share` (0 to 1) of the way
/// round it, with a corner put there if none is.
fn starting_at(mut contour: Contour, share: f64) -> Contour {
    let n = contour.len();
    let wanted = share * line_length(&contour, true);
    let mut walked = 0.0;
    for j in 0..n {
        let (a, b) = (contour[j], contour[(j + 1) % n]);
        let step = distance(a, b);
        if walked + step > wanted && step > 0.0 {
            let t = (wanted - walked) / step;
            let at = [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t];
            // Close to a corner the corner itself will do.
            if distance(at, a) < PATH_RESOLUTION {
                contour.rotate_left(j);
            } else if distance(at, b) < PATH_RESOLUTION {
                contour.rotate_left((j + 1) % n);
            } else {
                contour.insert(j + 1, at);
                contour.rotate_left(j + 1);
            }
            return contour;
        }
        walked += step;
    }
    contour
}

fn noise(a: u64, b: u64, c: u64) -> f64 {
    let mut x = a
        .wrapping_mul(0x9e37_79b9_7f4a_7c15)
        .wrapping_add(b.wrapping_mul(0xc2b2_ae3d_27d4_eb4f))
        .wrapping_add(c.wrapping_mul(0x1656_67b1_9e37_79f9));
    x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    x ^= x >> 31;
    (x >> 11) as f64 / (1u64 << 53) as f64
}

/// The outline layer `index` of a region is printed with: the first layer
/// squashes out wider than the model, so it is printed that much smaller.
fn printed_slice<'a>(
    slices: &'a [Shapes],
    index: usize,
    settings: &Settings,
) -> std::borrow::Cow<'a, Shapes> {
    if index == 0 && settings.elephant_foot_compensation > 0.0 {
        std::borrow::Cow::Owned(polygon::offset(
            &slices[0],
            -settings.elephant_foot_compensation,
        ))
    } else {
        std::borrow::Cow::Borrowed(&slices[index])
    }
}

/// `settings` with `width` as the line width on the first layer (`index`
/// 0), unchanged on the others or without `width`.
fn widened(settings: &Settings, index: usize, width: Option<f64>) -> Cow<'_, Settings> {
    match width {
        Some(width) if index == 0 => Cow::Owned(Settings {
            line_width: width,
            outer_wall_line_width: 0.0,
            inner_wall_line_width: 0.0,
            sparse_infill_line_width: 0.0,
            solid_infill_line_width: 0.0,
            top_surface_line_width: 0.0,
            support_line_width: 0.0,
            ..settings.clone()
        }),
        _ => Cow::Borrowed(settings),
    }
}

/// The parts of a layer inside modifiers with their settings (see
/// [`objects::modifiers_at`]), each `widened` like the layer: on the first
/// layer their lines are laid for `width` too, which they are printed with.
fn widened_modifiers(
    modifiers: Vec<(Shapes, Settings)>,
    index: usize,
    width: Option<f64>,
) -> Vec<(Shapes, Settings)> {
    match width {
        Some(_) if index == 0 => modifiers
            .into_iter()
            .map(|(area, own)| {
                let own = widened(&own, index, width).into_owned();
                (area, own)
            })
            .collect(),
        _ => modifiers,
    }
}

/// The XY compensation of `settings`: by how much outer outlines move
/// outwards (`xy_contour_compensation`) and holes grow
/// (`xy_hole_compensation`).
fn compensation(settings: &Settings) -> (f64, f64) {
    (
        settings.xy_contour_compensation,
        settings.xy_hole_compensation,
    )
}

/// `slices` with the outer outlines of every layer moved and its holes
/// grown by the [`compensation`] that `values` gives for it, every layer on
/// its own core.
fn compensated(slices: Vec<Shapes>, values: impl Fn(usize) -> (f64, f64) + Sync) -> Vec<Shapes> {
    if (0..slices.len()).all(|index| values(index) == (0.0, 0.0)) {
        return slices;
    }
    parallel_map(slices.len(), |index| {
        let (outline, hole) = values(index);
        if outline == 0.0 && hole == 0.0 {
            return slices[index].clone();
        }
        let pieces: Shapes = slices[index]
            .iter()
            .flat_map(|shape| {
                let Some((outer, holes)) = shape.split_first() else {
                    return Shapes::new();
                };
                let body = polygon::offset(&vec![vec![outer.clone()]], outline);
                let cut = polygon::offset(&polygon::from_loops(holes), hole);
                polygon::difference(&body, &cut)
            })
            .collect();
        // Outlines grown into each other become one.
        polygon::union(&pieces, &Shapes::new())
    })
}

/// The walls of layer `index`: `wall_loops`, and one more on every other
/// layer with `alternate_extra_wall`.
fn wall_count(settings: &Settings, index: usize) -> u32 {
    let extra = settings.alternate_extra_wall
        && index % 2 == 1
        && settings.wall_loops > 0
        && settings.infill_density > 0.0
        && !settings.spiral_vase;
    settings.wall_loops + u32::from(extra)
}

/// The area the centre lines of the infill of a slice go into. They stay
/// half a width away from the inner edge of the innermost wall, so line
/// ends and the links between lines do not deposit material twice. The
/// overlap setting pushes them back out.
fn fill_area(slice: &Shapes, settings: &Settings, index: usize) -> Shapes {
    let overlap = settings.infill_overlap / 100.0;
    let count = wall_count(settings, index);
    let walls = f64::from(count);
    let solid = width_of(settings, PathKind::SolidInfill);
    // Walls as wide as the solid infill, and what wider or narrower ones
    // add: with equal widths exactly what it is without widths of their own.
    let wider = match count {
        0 => 0.0,
        n => {
            (width_of(settings, PathKind::OuterWall) - solid)
                + f64::from(n - 1) * (width_of(settings, PathKind::InnerWall) - solid)
        }
    };
    // Spaced for the solid infill; sparse infill of another width moves its
    // edges along the walls (see `along_walls`).
    let inset = (walls + 0.5 - overlap) * solid + wider;
    polygon::offset(slice, -inset)
}

/// The parts of `open`, the area of a layer with nothing above it, that
/// get only the outer wall with `only_one_wall_top`: all but the strips
/// narrower than `min_width_top_surface` (three line widths for 0), which
/// keep their walls.
fn top_strips(open: &Shapes, settings: &Settings) -> Shapes {
    let reach = match settings.min_width_top_surface {
        0.0 => 1.5 * settings.line_width,
        least => 0.5 * least,
    };
    let wide = polygon::offset(&polygon::offset(open, -reach), reach);
    if wide.is_empty() {
        return wide;
    }
    // Growing back once more restores the corners the opening rounded off.
    polygon::intersection(open, &polygon::offset(&wide, reach))
}

/// Width of the lines of `kind` when the settings give them one of their
/// own (`outer_wall_line_width` and the like); `None` prints them at
/// `line_width`.
fn own_width(settings: &Settings, kind: PathKind) -> Option<f64> {
    LineWidths::of(settings).get(kind)
}

/// Width of the lines of `kind`: their own or `line_width`.
fn width_of(settings: &Settings, kind: PathKind) -> f64 {
    own_width(settings, kind).unwrap_or(settings.line_width)
}

/// Lightning infill of every layer of a region (see [`lightning::plan`]),
/// or nothing when the region has another pattern or no sparse infill. The
/// support points lie as far apart as rectilinear lines at the density.
/// `group` gives the settings of every layer by the height of its middle
/// (`cut_heights`); layers with another pattern have no sparse area.
/// `model` is the whole model, whose top and bottom surfaces end it.
// ponytail: the sparse areas are worked out here and again for the work of
// every layer, which costs part of the infill time twice. With height
// ranges of different lightning densities the lowest one sets the spacing
// for the whole region.
fn lightning_infill(
    slices: &[Shapes],
    model: &[Shapes],
    heights: &[f64],
    cut_heights: &[f64],
    group: &objects::Group,
) -> Vec<Vec<[Point; 2]>> {
    let lightning = |settings: &Settings| {
        let density = settings.infill_density / 100.0;
        settings.infill_pattern == InfillPattern::Lightning && density > 0.0 && density < 1.0
    };
    let at = |index: usize| group.at(cut_heights.get(index).copied().unwrap_or(0.0));
    let Some(first) = (0..slices.len()).map(at).find(|s| lightning(s)) else {
        return Vec::new();
    };
    let sparse = parallel_map(slices.len(), |index| {
        let settings = at(index);
        if !lightning(settings) {
            return Vec::new();
        }
        let fill_area = fill_area(&printed_slice(slices, index, settings), settings, index);
        if fill_area.is_empty() {
            return fill_area;
        }
        split_solid_sparse(model, heights, index, &fill_area, settings).1
    });
    let width = width_of(first, PathKind::SparseInfill);
    let density = first.infill_density / 100.0;
    lightning::plan(&sparse, heights, width / density, 0.5 * first.line_width)
}

/// The settings of every layer of a region and the modifiers on it, for
/// work on one layer that looks at others: the group of objects of the
/// region (number `number` among the groups), the modifiers of all groups
/// and the height of every layer's middle.
pub(crate) struct LayerSettings<'a> {
    group: &'a objects::Group,
    number: usize,
    modifiers: &'a [objects::ModifierArea],
    cut_heights: &'a [f64],
}

impl LayerSettings<'_> {
    /// The settings of layer `index`, those of its height range.
    fn at(&self, index: usize) -> &Settings {
        let z = self.cut_heights.get(index).copied().unwrap_or(0.0);
        self.group.at(z)
    }

    /// The parts of the region inside modifiers on layer `index`, with
    /// their settings (see [`objects::modifiers_at`]).
    fn modifiers(&self, index: usize) -> Vec<(Shapes, Settings)> {
        let z = self.cut_heights.get(index).copied().unwrap_or(0.0);
        objects::modifiers_at(self.modifiers, self.number, index, z, self.group.at(z))
    }
}

/// Whether sparse infill printed with `a` looks like that printed with
/// `b`: the same values of the settings a modifier may change for it.
fn same_sparse(a: &Settings, b: &Settings) -> bool {
    (
        a.infill_density,
        a.infill_pattern,
        a.infill_angle,
        a.infill_connect,
    ) == (
        b.infill_density,
        b.infill_pattern,
        b.infill_angle,
        b.infill_connect,
    )
}

/// Whether `infill_combination` may put a layer printed with `a` and one
/// printed with `b` into one group: the same sparse infill, combined in
/// the same way.
fn combine_alike(a: &Settings, b: &Settings) -> bool {
    let sparse = |s: &Settings| {
        (
            s.infill_combination,
            s.infill_combination_max_layer_height,
            s.infill_overlap,
            s.min_sparse_infill_area,
            width_of(s, PathKind::SparseInfill),
            width_of(s, PathKind::SolidInfill),
        )
    };
    same_sparse(a, b) && sparse(a) == sparse(b)
}

/// `sparse`, a sparse infill area, by the settings its parts are printed
/// with: first the part with `settings`, then the parts inside those
/// `modifiers` that change the sparse infill, with theirs. Where modifiers
/// overlap, the earlier one counts.
fn sparse_parts<'a>(
    sparse: &Shapes,
    settings: &'a Settings,
    modifiers: &'a [(Shapes, Settings)],
) -> Vec<(Shapes, &'a Settings)> {
    let mut rest = Cow::Borrowed(sparse);
    let mut parts = Vec::new();
    for (area, inside) in modifiers {
        if same_sparse(inside, settings) {
            continue;
        }
        let part = polygon::intersection(&rest, area);
        if !part.is_empty() {
            rest = Cow::Owned(polygon::difference(&rest, area));
            parts.push((part, inside));
        }
    }
    parts.insert(0, (rest.into_owned(), settings));
    parts
}

/// With `infill_combination`, splits `sparse`, the sparse infill area of
/// layer `index`, into what the layer prints itself and what it leaves to
/// the sparse infill combined over its layers (see [`combined_layers`]):
/// for each of its parts by settings ([`sparse_parts`], with `modifiers`),
/// the area that is sparse with the same settings on all of them and has
/// the model below the lowest one. Inside a modifier that changes the
/// sparse infill the layers combine with the modifier's settings, where it
/// covers all of them. The topmost layer prints these areas, each with its
/// settings, with the height of all of them, the second value; it is
/// `None` on the others. Lightning infill is never combined: its lines on
/// a layer stand on those of the layer below, which a combined layer would
/// leave out.
#[allow(clippy::too_many_arguments)]
fn combined_sparse<'a>(
    slices: &[Shapes],
    model: &[Shapes],
    heights: &[f64],
    index: usize,
    sparse: Shapes,
    settings: &'a Settings,
    modifiers: &'a [(Shapes, Settings)],
    layers: &LayerSettings,
) -> (Shapes, Option<CombinedParts<'a>>) {
    let combines = |s: &Settings| {
        let density = s.infill_density / 100.0;
        s.infill_pattern != InfillPattern::Lightning && density > 0.0 && density < 1.0
    };
    if !settings.infill_combination || sparse.is_empty() {
        return (sparse, None);
    }
    let mine = sparse_parts(&sparse, settings, modifiers);
    if !mine
        .iter()
        .any(|(area, own)| !area.is_empty() && combines(own))
    {
        return (sparse, None);
    }
    let Some(group) = combined_layers(heights, index, layers) else {
        return (sparse, None);
    };
    // Every layer of the group works the areas out in the same order, so
    // that they agree on them exactly.
    let (lowest, topmost) = (*group.start(), *group.end());
    let mut combined: Vec<Shapes> = mine
        .iter()
        .map(|(area, own)| match !area.is_empty() && combines(own) {
            true => model[lowest - 1].clone(),
            false => Shapes::new(),
        })
        .collect();
    for layer in group.clone() {
        let own = layers.at(layer);
        let inside = layers.modifiers(layer);
        let fill = fill_area(&printed_slice(slices, layer, own), own, layer);
        let split = split_solid_sparse(model, heights, layer, &fill, own);
        let (_, area) = match inside.is_empty() {
            true => split,
            false => modifier_shells(model, heights, layer, &fill, split, own, &inside),
        };
        let area: Shapes = if own.min_sparse_infill_area > 0.0 {
            area.into_iter()
                .filter(|shape| {
                    polygon::area(std::slice::from_ref(shape)) >= own.min_sparse_infill_area
                })
                .collect()
        } else {
            area
        };
        let theirs = sparse_parts(&area, own, &inside);
        for (sum, (_, kind)) in combined.iter_mut().zip(&mine) {
            if sum.is_empty() {
                continue;
            }
            let mut alike = theirs.iter().filter(|(_, s)| same_sparse(s, kind));
            let same = match (alike.next(), alike.next()) {
                (None, _) => Shapes::new(),
                (Some((one, _)), None) => one.clone(),
                (Some((one, _)), Some((two, _))) => alike
                    .fold(polygon::union(one, two), |all, (more, _)| {
                        polygon::union(&all, more)
                    }),
            };
            *sum = polygon::intersection(sum, &same);
        }
    }
    let width = settings.line_width;
    let mut own = sparse;
    let mut parts = Vec::new();
    for (sum, (_, kind)) in combined.into_iter().zip(&mine) {
        let sum = polygon::clean(sum, width * width, 0.0);
        if sum.is_empty() {
            continue;
        }
        own = polygon::difference(&own, &sum);
        parts.push((sum, *kind));
    }
    if parts.is_empty() {
        return (own, None);
    }
    let top = (index == topmost).then(|| (parts, group.map(|l| heights[l]).sum()));
    (own, top)
}

/// Sparse infill areas combined over several layers, each with the
/// settings it is printed with, and the height of all those layers.
type CombinedParts<'a> = (Vec<(Shapes, &'a Settings)>, f64);

/// The layers whose sparse infill `infill_combination` combines with that
/// of layer `index`: groups of consecutive layers from the second one up,
/// together at most `infill_combination_max_layer_height` thick (the
/// nozzle diameter for 0), all with alike settings ([`combine_alike`]), so
/// that a group stops where a height range changes the sparse infill.
/// `None` for a layer alone in its group.
fn combined_layers(
    heights: &[f64],
    index: usize,
    layers: &LayerSettings,
) -> Option<std::ops::RangeInclusive<usize>> {
    let mut start = 1;
    while start < heights.len() {
        let settings = layers.at(start);
        let most = match settings.infill_combination_max_layer_height {
            most if most > 0.0 => most,
            _ => settings.nozzle_diameter,
        } + 1e-9;
        let (mut end, mut total) = (start, heights[start]);
        while end + 1 < heights.len()
            && total + heights[end + 1] <= most
            && combine_alike(settings, layers.at(end + 1))
        {
            end += 1;
            total += heights[end];
        }
        if index <= end {
            return (index >= start && end > start).then_some(start..=end);
        }
        start = end + 1;
    }
    None
}

/// Splits the fill area of a layer into the part that needs solid infill
/// (top and bottom surfaces) and the part that gets sparse infill.
fn split_solid_sparse(
    slices: &[Shapes],
    heights: &[f64],
    index: usize,
    fill_area: &Shapes,
    settings: &Settings,
) -> (Shapes, Shapes) {
    // Without enough layers below or above, the whole layer is a surface.
    let Some((bottom, top)) = shell_layers(heights, index, settings) else {
        return (fill_area.clone(), Vec::new());
    };
    // Interior is what is covered by every layer within reach above and
    // below; with `ensure_vertical_shell_thickness` by the inside of its
    // walls.
    let walls = f64::from(settings.wall_loops) * settings.line_width;
    let mut interior = fill_area.clone();
    for neighbour in (index - bottom..index).chain(index + 1..=index + top) {
        let cover = match settings.ensure_vertical_shell_thickness && walls > 0.0 {
            true => &polygon::offset(&slices[neighbour], -walls),
            false => &slices[neighbour],
        };
        interior = polygon::intersection(&interior, cover);
        if interior.is_empty() {
            break;
        }
    }
    // Shrink and regrow to drop slivers too thin to fill, then keep them solid.
    let width = settings.line_width;
    let interior = polygon::intersection(
        &polygon::offset(&polygon::offset(&interior, -width), width),
        fill_area,
    );
    // Regrowing rounds the corners of the interior. The bits it leaves in
    // the corners of the fill area are no surface; they stay sparse.
    let solid = polygon::clean(
        polygon::difference(fill_area, &interior),
        width * width,
        0.0,
    );
    if solid.is_empty() {
        return (solid, fill_area.clone());
    }
    let sparse = polygon::difference(fill_area, &solid);
    (solid, sparse)
}

/// The solid and sparse parts of the fill area of a layer, `split` as
/// [`split_solid_sparse`] found them with `settings`, with the shells
/// inside `modifiers` (parts of the layer with their settings) as thick as
/// their `top_layers` and `bottom_layers` ask for. The surfaces are those
/// of the region in `slices`, so a modifier starts or ends none.
fn modifier_shells(
    slices: &[Shapes],
    heights: &[f64],
    index: usize,
    fill_area: &Shapes,
    split: (Shapes, Shapes),
    settings: &Settings,
    modifiers: &[(Shapes, Settings)],
) -> (Shapes, Shapes) {
    let (mut solid, sparse) = split;
    let mut changed = false;
    for (area, inside) in modifiers {
        let shells = |s: &Settings| (s.top_layer_count(), s.bottom_layer_count());
        if shells(inside) == shells(settings) || polygon::intersection(fill_area, area).is_empty() {
            continue;
        }
        let (own, _) = split_solid_sparse(slices, heights, index, fill_area, inside);
        solid = polygon::union(
            &polygon::difference(&solid, area),
            &polygon::intersection(&own, area),
        );
        changed = true;
    }
    if !changed {
        return (solid, sparse);
    }
    let sparse = polygon::difference(fill_area, &solid);
    (solid, sparse)
}

/// How many layers below and above layer `index` form its bottom and top
/// shell, or `None` when there are not enough of them and the layer is a
/// surface itself. With adaptive layers, and where layer heights of height
/// ranges make the layers around it thinner or thicker than
/// `layer_height`, the shells keep the thickness they have with constant
/// layers, `bottom_layers` or `top_layers` (or as many more as
/// `bottom_shell_thickness` and `top_shell_thickness` take) times
/// `layer_height`, however many layers that takes.
fn shell_layers(heights: &[f64], index: usize, settings: &Settings) -> Option<(usize, usize)> {
    let bottom = settings.bottom_layer_count() as usize;
    let top = settings.top_layer_count() as usize;
    // The first layer has a height of its own either way.
    let near = heights
        .get(index.saturating_sub(bottom).max(1)..(index + top + 1).min(heights.len()))
        .unwrap_or_default();
    if !settings.adaptive_layers && near.iter().all(|&h| h == settings.layer_height) {
        let surface = (bottom > 0 && index < bottom) || (top > 0 && index + top >= heights.len());
        return (!surface).then_some((bottom, top));
    }
    let count = |layers: &mut dyn Iterator<Item = &f64>, layer_count: usize| {
        let wanted = layer_count as f64 * settings.layer_height - 1e-6;
        let (mut total, mut count) = (0.0, 0);
        for height in layers {
            if total >= wanted {
                break;
            }
            total += height;
            count += 1;
        }
        (total >= wanted).then_some(count)
    };
    let below = count(&mut heights[..index].iter().rev(), bottom)?;
    let above = count(&mut heights[index + 1..].iter(), top)?;
    Some((below, above))
}

/// Whether `point` lies inside the shapes (even-odd).
pub(crate) fn point_inside(shapes: &[polygon::Shape], point: Point) -> bool {
    let mut inside = false;
    for contour in shapes.iter().flatten() {
        for (i, &p) in contour.iter().enumerate() {
            let q = contour[(i + 1) % contour.len()];
            if (p[1] > point[1]) != (q[1] > point[1])
                && point[0] < p[0] + (point[1] - p[1]) / (q[1] - p[1]) * (q[0] - p[0])
            {
                inside = !inside;
            }
        }
    }
    inside
}

/// The directions the lines of a bridge can run in: every 15 degrees, the
/// four with exact arithmetic first, then along and across the longest edge
/// of the area, so a straight bridge at any angle gets lines straight across.
// ponytail: an area whose longest edge says nothing about how it is carried
// (a curved one, say) gets the best of the 15 degree steps.
fn bridge_directions(shape: &[Contour]) -> Vec<HatchDirection> {
    let mut directions: Vec<HatchDirection> = [
        0.0, 90.0, 45.0, 135.0, 15.0, 30.0, 60.0, 75.0, 105.0, 120.0, 150.0, 165.0,
    ]
    .into_iter()
    .map(HatchDirection::degrees)
    .collect();
    // Unit vector of the first longest edge: square root only, no angles.
    let mut longest = (0.0, [1.0, 0.0]);
    for contour in shape {
        for (i, &p) in contour.iter().enumerate() {
            let q = contour[(i + 1) % contour.len()];
            let length = distance(p, q);
            if length > longest.0 {
                longest = (length, [(q[0] - p[0]) / length, (q[1] - p[1]) / length]);
            }
        }
    }
    let [cos, sin] = longest.1;
    directions.push(HatchDirection::Angle(cos, sin));
    directions.push(HatchDirection::Angle(-sin, cos));
    directions
}

/// Whether an area that hangs free is a bridge short enough to print
/// without supports: in one direction nearly all lines across it go on over
/// the layer below at both ends, and none is longer than the setting allows.
fn spans_freely(shape: &[Contour], below: &Shapes, settings: &Settings) -> bool {
    let width = settings.line_width;
    let area = vec![shape.to_vec()];
    bridge_directions(shape).into_iter().any(|direction| {
        let (mut total, mut loose, mut longest) = (0.0, 0.0, 0.0_f64);
        for [a, b] in polygon::hatch(&area, width, direction, 0.0) {
            let length = distance(a, b);
            if length == 0.0 {
                continue;
            }
            // The area ends half a line before the layer below begins.
            let step = 2.0 * width / length;
            let beyond = |from: Point, to: Point| {
                [
                    to[0] + (to[0] - from[0]) * step,
                    to[1] + (to[1] - from[1]) * step,
                ]
            };
            total += length;
            longest = longest.max(length);
            if !(point_inside(below, beyond(a, b)) && point_inside(below, beyond(b, a))) {
                loose += length;
            }
        }
        total > 0.0 && loose <= 0.1 * total && longest <= settings.support_bridge_length
    })
}

/// Takes the bridges out of the solid and sparse areas of a layer: solid
/// areas at least a line wide with nothing below, grown a little onto what
/// carries them. Every bridge comes with the direction in which most of its
/// lines rest on the layer below at both ends (see `bridge_directions`).
fn split_bridges(
    below: &Shapes,
    fill_area: &Shapes,
    solid: Shapes,
    sparse: Shapes,
    width: f64,
) -> (Vec<(Shapes, HatchDirection, bool)>, Shapes, Shapes) {
    if solid.is_empty() {
        return (Vec::new(), solid, sparse);
    }
    // Shrinking and regrowing drops the strips a sloped surface leaves on
    // every layer.
    let air = polygon::difference(&solid, below);
    let air = polygon::offset(&polygon::offset(&air, -0.5 * width), 0.5 * width);
    if air.is_empty() {
        return (Vec::new(), solid, sparse);
    }
    let area = polygon::intersection(&polygon::offset(&air, BRIDGE_ANCHOR * width), fill_area);
    let bridges = area
        .iter()
        .map(|shape| {
            let bridge = vec![shape.clone()];
            let mut best = (f64::INFINITY, HatchDirection::Diagonal45, 0.0);
            for direction in bridge_directions(shape) {
                // Length of the lines with an end in the air.
                let lines = polygon::hatch(&bridge, width, direction, 0.0);
                let loose: f64 = (lines.iter())
                    .filter(|line| !line.iter().all(|&end| point_inside(below, end)))
                    .map(|line| distance(line[0], line[1]))
                    .sum();
                if loose < best.0 - 1e-6 {
                    let total = lines.iter().map(|line| distance(line[0], line[1])).sum();
                    best = (loose, direction, total);
                }
            }
            // Anchored where at most a quarter of the lines hang loose.
            (bridge, best.1, best.0 <= 0.25 * best.2)
        })
        .collect();
    (
        bridges,
        polygon::difference(&solid, &area),
        polygon::difference(&sparse, &area),
    )
}

/// Lines over `overhang` (an area with nothing below it) that grow out from
/// `below`, the layer under it, as Orca's extra perimeters on overhangs
/// do: the edge of `below` grown by half a line `width`, then by one width
/// more for every line, each cut to the overhang, in that order, so that
/// every line rests on the one before.
fn overhang_perimeters(overhang: &Shapes, below: &Shapes, width: f64) -> Vec<Vec<Point>> {
    let mut lines = Vec::new();
    let reach = 0.5 * width;
    // ponytail: at most this many lines out from the edge; an overhang
    // reaching further keeps a part without lines.
    for k in 0..MAX_OVERHANG_PERIMETERS {
        let grown = polygon::offset(below, reach + k as f64 * width);
        let edges: Vec<Vec<Point>> = contours(&grown)
            .into_iter()
            .map(|mut c| {
                if let Some(&first) = c.first() {
                    c.push(first);
                }
                c
            })
            .collect();
        let pieces: Vec<Vec<Point>> = polygon::clip_polylines(overhang, &edges)
            .into_iter()
            .filter(|piece| line_length(piece, false) >= width)
            .collect();
        if pieces.is_empty() && polygon::difference(overhang, &grown).is_empty() {
            break;
        }
        lines.extend(pieces);
    }
    lines
}

/// How high the skirt goes and what it goes around above the first layer.
struct Skirt {
    /// Number of layers with a skirt (`skirt_height`, all with
    /// `draft_shield`).
    layers: usize,
    /// With a draft shield the corners of the convex hull of everything on
    /// any layer, so that the shield stays outside of what grows wider
    /// higher up; empty otherwise.
    around: Vec<Point>,
    /// With groups of objects that have a brim of their own: the first
    /// layer of every group with its settings, each of which gets its brim;
    /// empty if every object has the plate's.
    parts: Vec<BrimPart>,
}

/// The first layer of a group of objects and the settings of its brim.
struct BrimPart {
    /// What the group has on the first layer.
    area: Shapes,
    /// Its settings; only the brim's count.
    settings: Settings,
}

impl Skirt {
    fn plan(slices: &[Shapes], supports: &[(Shapes, Shapes)], settings: &Settings) -> Skirt {
        if !settings.draft_shield || settings.skirt_loops == 0 {
            return Skirt {
                layers: settings.skirt_height.max(1) as usize,
                around: Vec::new(),
                parts: Vec::new(),
            };
        }
        let hulls = parallel_map(slices.len(), |index| {
            let points: Vec<Point> = outer_contours(&slices[index])
                .into_iter()
                .chain(supports.get(index).map_or(Vec::new(), |(a, _)| contours(a)))
                .flatten()
                .collect();
            polygon::convex_hull(&points)
        });
        let points: Vec<Point> = hulls.into_iter().flatten().collect();
        Skirt {
            layers: slices.len(),
            around: polygon::convex_hull(&points),
            parts: Vec::new(),
        }
    }
}

/// The loops of the skirt around the convex hull of `slice`, `support` and
/// the points `around`, the outermost first. A loop that would leave the
/// bed is left out, so that nothing is printed beside it; the inner loops
/// that fit stay.
fn skirt_loops(
    slice: &Shapes,
    support: Option<&Shapes>,
    around: &[Point],
    settings: &Settings,
) -> Vec<Vec<Vec<Point>>> {
    let mut loops = skirt_rings(slice, support, around, settings);
    loops.retain(|ring| ring.iter().flatten().all(|&point| on_bed(point, settings)));
    loops
}

/// Whether a point (bed coordinates, mm) lies on the bed, with the width of
/// a hair to spare for rounding.
fn on_bed(point: Point, settings: &Settings) -> bool {
    const SLACK: f64 = 1e-6;
    let (width, depth) = (settings.bed_size_x, settings.bed_size_y);
    if settings.bed_round {
        let radius = 0.5 * width;
        let (dx, dy) = (point[0] - radius, point[1] - 0.5 * depth);
        return dx * dx + dy * dy <= (radius + SLACK) * (radius + SLACK);
    }
    (-SLACK..=width + SLACK).contains(&point[0]) && (-SLACK..=depth + SLACK).contains(&point[1])
}

/// How many of the skirt loops leave the bed, and so are not printed.
fn skirt_loops_off_bed(
    slice: &Shapes,
    support: Option<&Shapes>,
    around: &[Point],
    settings: &Settings,
) -> usize {
    (skirt_rings(slice, support, around, settings).into_iter())
        .filter(|ring| !ring.iter().flatten().all(|&point| on_bed(point, settings)))
        .count()
}

/// All loops of the skirt, the outermost first, wherever they lie.
fn skirt_rings(
    slice: &Shapes,
    support: Option<&Shapes>,
    around: &[Point],
    settings: &Settings,
) -> Vec<Vec<Vec<Point>>> {
    let width = settings.line_width;
    // Outside an outer brim and the gap to it.
    let brim = match settings.brim_type {
        BrimType::Inner => 0.0,
        BrimType::Outer | BrimType::Ears | BrimType::OuterAndInner => {
            (settings.brim_width / width).round() * width + settings.brim_object_gap
        }
    };
    let start = brim + settings.skirt_distance;
    // The skirt goes around the convex hull of everything on the first
    // layer, supports included. Following a detailed outline at a distance
    // of millimetres is very slow to compute (14 s for an outline of 5000
    // points). Holes do not matter to the hull.
    let points: Vec<Point> = slice
        .iter()
        .chain(support.into_iter().flatten())
        .flatten()
        .flatten()
        .chain(around)
        .copied()
        .collect();
    let hull: Shapes = vec![vec![polygon::convex_hull(&points)]];
    (0..settings.skirt_loops as usize)
        .rev()
        .map(|k| outer_contours(&polygon::offset(&hull, start + (0.5 + k as f64) * width)))
        .collect()
}

/// Whether a line of the skirt would be printed over `area`.
fn skirt_crosses(
    slice: &Shapes,
    support: Option<&Shapes>,
    around: &[Point],
    area: &Shapes,
    settings: &Settings,
) -> bool {
    let lines: Vec<Vec<Point>> = skirt_loops(slice, support, around, settings)
        .into_iter()
        .flatten()
        .map(|mut line| {
            line.extend(line.first().copied());
            line
        })
        .collect();
    let reached = polygon::offset(area, 0.5 * settings.line_width);
    !polygon::clip_polylines(&reached, &lines).is_empty()
}

/// Skirt and, with `brim`, brim, around `slice`; the skirt also around
/// `support` and the points `around` (see [`skirt_loops`]).
fn adhesion_work(
    slice: &Shapes,
    support: Option<&Shapes>,
    around: &[Point],
    brim: bool,
    settings: &Settings,
    parts: &[BrimPart],
    work: &mut Vec<Work>,
) {
    if !parts.is_empty() {
        // The skirt goes round everything; every group has its own brim,
        // kept off the other groups.
        let skirt_only = Settings {
            brim_width: 0.0,
            ..settings.clone()
        };
        adhesion_work(slice, support, around, false, &skirt_only, &[], work);
        if brim {
            for (k, part) in parts.iter().enumerate() {
                let own = Settings {
                    line_width: settings.line_width,
                    skirt_loops: 0,
                    ..part.settings.clone()
                };
                let mut laid = Vec::new();
                adhesion_work(&part.area, None, &[], true, &own, &[], &mut laid);
                let others: Shapes = parts
                    .iter()
                    .enumerate()
                    .filter(|&(j, _)| j != k)
                    .fold(Shapes::new(), |all, (_, other)| {
                        polygon::union(&all, &other.area)
                    });
                let near = own.brim_width + own.brim_object_gap + 2.0 * own.line_width;
                let free = polygon::difference(
                    &polygon::offset(&part.area, near),
                    &polygon::offset(&others, 0.5 * own.line_width),
                );
                work.extend(
                    laid.into_iter()
                        .filter_map(|w| away_from(w, &free, own.line_width)),
                );
            }
        }
        return;
    }
    let width = settings.line_width;
    // Ignore holes: adhesion aids go around the outside only.
    let outlines: Shapes = slice
        .iter()
        .filter_map(|s| s.first().map(|o| vec![o.clone()]))
        .collect();
    let brim_loops = (settings.brim_width / width).round() as usize;
    let (outer, inner) = match settings.brim_type {
        BrimType::Outer | BrimType::Ears => (true, false),
        BrimType::Inner => (false, true),
        BrimType::OuterAndInner => (true, true),
    };

    let gap = match outer {
        true => settings.brim_object_gap,
        false => 0.0,
    };
    for loops in skirt_loops(slice, support, around, settings) {
        work.push(Work::Loops(
            loops,
            PathKind::Skirt,
            width,
            SeamPosition::Nearest,
        ));
    }
    if !brim || brim_loops == 0 {
        return;
    }
    let ears = (settings.brim_type == BrimType::Ears).then(|| brim_ears(&outlines, settings));
    for k in (0..brim_loops).rev().filter(|_| outer) {
        let loops = outer_contours(&polygon::offset(&outlines, gap + (0.5 + k as f64) * width));
        let Some(ears) = &ears else {
            work.push(Work::Loops(
                loops,
                PathKind::Brim,
                width,
                SeamPosition::Nearest,
            ));
            continue;
        };
        // Only the pieces of the loops in the ears.
        let lines: Vec<Vec<Point>> = loops
            .into_iter()
            .map(|mut line| {
                line.push(line[0]);
                line
            })
            .collect();
        let pieces: Vec<Vec<Point>> = polygon::clip_polylines(ears, &lines)
            .into_iter()
            .filter(|piece| line_length(piece, false) >= width)
            .collect();
        work.push(Work::Polylines(pieces, PathKind::Brim, 0.0));
    }
    if inner {
        // Inside the holes, from the middle of a hole towards its edge, and
        // round the parts inside a hole.
        let holes = polygon::difference(&outlines, slice);
        for k in (0..brim_loops).rev() {
            let reach = settings.brim_object_gap + (0.5 + k as f64) * width;
            let loops = contours(&polygon::offset(&holes, -reach));
            work.push(Work::Loops(
                loops,
                PathKind::Brim,
                width,
                SeamPosition::Nearest,
            ));
        }
    }
}

/// The brim `work` cut to what lies in `free`; brim loops that run over
/// something else become lines.
fn away_from(work: Work, free: &Shapes, width: f64) -> Option<Work> {
    let lines: Vec<Vec<Point>> = match work {
        Work::Loops(loops, PathKind::Brim, ..) => loops
            .into_iter()
            .map(|mut line| {
                line.extend(line.first().copied());
                line
            })
            .collect(),
        Work::Polylines(lines, PathKind::Brim, _) => lines,
        _ => return None,
    };
    let pieces: Vec<Vec<Point>> = polygon::clip_polylines(free, &lines)
        .into_iter()
        .filter(|piece| line_length(piece, false) >= width)
        .collect();
    Some(Work::Polylines(pieces, PathKind::Brim, 0.0))
}

/// The area of the brim ears around `outlines` with `brim_type = ears`:
/// a disc a line width wider than the brim and its gap around every
/// outward corner sharper than `brim_ears_max_angle`, measured over
/// `brim_ears_detection_length` of the outline on either side.
fn brim_ears(outlines: &Shapes, settings: &Settings) -> Shapes {
    // A corner between edges at an angle `a` turns by 180 - a degrees.
    let (_, cos) = polygon::sin_cos_degrees(180.0 - settings.brim_ears_max_angle);
    let least = 1.0 - cos;
    let radius = settings.brim_width + settings.brim_object_gap + settings.line_width;
    let mut discs = Vec::new();
    for contour in outer_contours(outlines) {
        let contour = polygon::simplify(&contour, PATH_RESOLUTION);
        let sharpness = corners(&contour, settings.brim_ears_detection_length);
        let n = contour.len();
        for j in 0..n {
            let (before, here, after) = (
                sharpness[(j + n - 1) % n],
                sharpness[j],
                sharpness[(j + 1) % n],
            );
            // The sharpest point of every corner.
            if here > 0.0 && here >= least && here >= before && here >= after {
                let centre = contour[j];
                discs.push(
                    (0..EAR_SIDES)
                        .map(|i| {
                            let (sin, cos) = polygon::sin_cos_degrees(
                                f64::from(i) * 360.0 / f64::from(EAR_SIDES),
                            );
                            [centre[0] + radius * cos, centre[1] + radius * sin]
                        })
                        .collect::<Contour>(),
                );
            }
        }
    }
    polygon::from_oriented_loops(&discs)
}

/// Number of sides of the polygon a brim ear is.
const EAR_SIDES: u32 = 32;

fn contours(shapes: &Shapes) -> Vec<Contour> {
    shapes.iter().flatten().cloned().collect()
}

fn outer_contours(shapes: &Shapes) -> Vec<Contour> {
    shapes.iter().filter_map(|s| s.first().cloned()).collect()
}

/// About the area of `shapes` grown by `reach` (Steiner's formula: area,
/// plus contour length times the reach, plus a disc of that radius per
/// shape and minus one per hole), less what the polygonal arcs of a real
/// offset may fall short of round ones.
// ponytail: exact only where the grown shape neither merges with itself nor
// fills a sharp inward corner; there it comes out too large, and a missed
// region of up to about reach² per such place goes unnoticed.
fn grown_area(shapes: &Shapes, reach: f64) -> f64 {
    let mut grown = polygon::area(shapes);
    for shape in shapes {
        for (i, contour) in shape.iter().enumerate() {
            let disc = std::f64::consts::PI * reach * reach;
            let disc = if i == 0 { disc } else { -disc };
            grown += reach * line_length(contour, true) + disc - ARC_SHORTFALL * reach;
        }
    }
    grown
}

/// At least two thirds of the area that rounding the outward corners of
/// `shapes` to a radius of `reach` cuts off, counting only corners where
/// the outline turns by up to 90 degrees. No line fits in what those lose.
fn corner_loss(shapes: &Shapes, reach: f64) -> f64 {
    let mut loss = 0.0;
    for contour in shapes.iter().flatten() {
        let n = contour.len();
        for j in 0..n {
            let (p, q, r) = (contour[(j + n - 1) % n], contour[j], contour[(j + 1) % n]);
            let (a, b) = ([q[0] - p[0], q[1] - p[1]], [r[0] - q[0], r[1] - q[1]]);
            let (cross, dot) = (a[0] * b[1] - a[1] * b[0], a[0] * b[0] + a[1] * b[1]);
            let lengths = distance(p, q) * distance(q, r);
            // Material lies to the left: a left turn is an outward corner.
            if cross <= 0.0 || dot < 0.0 || lengths == 0.0 {
                continue;
            }
            // Between corner and arc: reach² (tan x - x) for a turn by 2x.
            // As x < (2 sin x + tan x) / 3, two thirds of tan x - sin x are
            // less, and need no trigonometry.
            let tan = cross / (lengths + dot);
            let sin = ((1.0 - dot / lengths) / 2.0).max(0.0).sqrt();
            loss += reach * reach * (tan - sin) * 2.0 / 3.0;
        }
    }
    loss
}

/// Lines along the middle of the regions in `missed` (their medial axis,
/// see [`slicer_core::medial`]) where they are at least [`MIN_THIN_WIDTH`]
/// line widths wide, branched where a region branches, and the regions that
/// got one. Free-ended lines shorter than a line width are dropped. A line
/// is as wide as the region round it (twice its distance to the outline),
/// in pieces whose widths differ by up to [`WIDTH_STEP`] line widths; all
/// widths of a region are scaled so that its lines deposit its area, and
/// none is wider than [`MAX_CENTRED_WIDTH`] line widths.
fn centre_lines(missed: Shapes, width: f64) -> (Vec<CentreLine>, Shapes) {
    centre_lines_from(missed, width, MIN_THIN_WIDTH * width, 0.0)
}

/// [`centre_lines`] in regions from `least` millimetres wide on, with no
/// line narrower than `narrowest`.
fn centre_lines_from(
    missed: Shapes,
    width: f64,
    least: f64,
    narrowest: f64,
) -> (Vec<CentreLine>, Shapes) {
    let mut lines = Vec::new();
    let mut regions = Vec::new();
    for region in polygon::clean(missed, least * width, 0.0) {
        let axis = medial::medial_axis(&region, AXIS_SPACING * width, 0.5 * least, width);
        let found: Vec<CentreLine> = axis
            .iter()
            .flat_map(|line| width_pieces(line, WIDTH_STEP * width))
            .collect();
        let deposit: f64 = found
            .iter()
            .map(|(points, closed, w)| line_length(points, *closed) * w)
            .sum();
        if deposit > 0.0 {
            let scale = polygon::area(std::slice::from_ref(&region)) / deposit;
            let widest = MAX_CENTRED_WIDTH * width;
            lines.extend(found.into_iter().map(|(points, closed, w)| {
                (points, closed, (w * scale).max(narrowest).min(widest))
            }));
            regions.push(region);
        }
    }
    (lines, regions)
}

/// Lines along the middle of narrow regions, with those wider than `most`
/// each replaced by two lines half as wide, a quarter of its width to
/// either side of it, so that together they cover the same. Where such a
/// line goes on as a single line, the two part from it gradually, as in
/// Arachne: over `transition` millimetres from the end they share with it
/// they come apart from the middle.
fn split_wide(lines: Vec<CentreLine>, most: f64, transition: f64) -> Vec<CentreLine> {
    // The ends of the lines that stay single.
    let single: Vec<Point> = (lines.iter())
        .filter(|(points, _, width)| *width <= most && points.len() >= 2)
        .flat_map(|(points, ..)| [points[0], points[points.len() - 1]])
        .collect();
    let joins = |p: Point| single.iter().any(|&q| distance(p, q) < 1e-6);
    let mut out = Vec::with_capacity(lines.len());
    for (points, closed, width) in lines {
        if width <= most || points.len() < 2 {
            out.push((points, closed, width));
            continue;
        }
        // How far each point lies along the line from either end, for the
        // ends that go on as a single line.
        let n = points.len();
        let mut along = vec![0.0; n];
        for i in 1..n {
            along[i] = along[i - 1] + distance(points[i - 1], points[i]);
        }
        let total = along[n - 1];
        let (from_start, from_end) = match closed {
            true => (false, false),
            false => (joins(points[0]), joins(points[n - 1])),
        };
        let part = |i: usize| {
            let mut f: f64 = 1.0;
            if transition > 0.0 {
                if from_start {
                    f = f.min(along[i] / transition);
                }
                if from_end {
                    f = f.min((total - along[i]) / transition);
                }
            }
            f.clamp(0.0, 1.0)
        };
        let across = across(&points, closed);
        for side in [1.0, -1.0] {
            let shift = side * width / 4.0;
            let moved = (points.iter().zip(&across).enumerate())
                .map(|(i, (p, a))| {
                    let s = shift * part(i);
                    [p[0] + s * a[0], p[1] + s * a[1]]
                })
                .collect();
            out.push((moved, closed, width / 2.0));
        }
    }
    out
}

/// The direction across a line at every one of its `points`: the mean of
/// the normals of the segments meeting there.
fn across(points: &[Point], closed: bool) -> Vec<Point> {
    let n = points.len();
    let normal = |a: Point, b: Point| {
        let d = distance(a, b).max(1e-12);
        [-(b[1] - a[1]) / d, (b[0] - a[0]) / d]
    };
    (0..n)
        .map(|i| {
            let before = match i {
                0 if closed => Some(normal(points[n - 1], points[0])),
                0 => None,
                _ => Some(normal(points[i - 1], points[i])),
            };
            let after = match i {
                _ if i + 1 < n => Some(normal(points[i], points[i + 1])),
                _ if closed => Some(normal(points[i], points[0])),
                _ => None,
            };
            let sum = match (before, after) {
                (Some(a), Some(b)) => [a[0] + b[0], a[1] + b[1]],
                (Some(a), None) | (None, Some(a)) => a,
                (None, None) => [0.0, 0.0],
            };
            let length = (sum[0] * sum[0] + sum[1] * sum[1]).sqrt().max(1e-12);
            [sum[0] / length, sum[1] / length]
        })
        .collect()
}

/// With Arachne, the walls of `shape` on layer `index` when it is a
/// tapering strip that `settings` fill with walls: along its middle (its
/// medial axis), in pieces of about the same thickness, as many lines side
/// by side as the thickness there holds lines of about `line_width`, at
/// most twice the wall count, all as wide as needed to fill it; the lines
/// next to the outline are outer walls. The widths are scaled so that the
/// lines deposit the shape's area. None where shrinking the shape by its
/// walls leaves something, for shapes that are not strips (shorter than
/// four times their thickness) and where no line comes about.
///
/// Where the number of lines changes from one piece to the next, the piece
/// with more lines takes them over gradually, as Arachne does: over
/// `wall_transition_length` from the shared end, in steps, the new lines
/// grow out of the middle while the others move over. Where the thickness
/// changes faster than a wedge of `wall_transition_angle` (as in sharp
/// corners), there is no such transition: the lines keep `line_width`, as
/// many as fit, and what is left in the middle stays open.
// ponytail: the transition goes in TRANSITION_STEPS pieces of constant
// width each, since a line has one width; Arachne varies it along the line.
fn tapered_walls(shape: &polygon::Shape, index: usize, settings: &Settings) -> Option<Vec<Work>> {
    let walls = wall_count(settings, index) as usize;
    let width = settings.line_width;
    if walls == 0 || width <= 0.0 {
        return None;
    }
    let one = vec![shape.clone()];
    if !polygon::offset(&one, -(walls as f64) * width).is_empty() {
        return None;
    }
    let area = polygon::area(&one);
    let half_perimeter: f64 = shape.iter().map(|c| line_length(c, true)).sum::<f64>() / 2.0;
    let disc = half_perimeter * half_perimeter - 4.0 * area;
    if area <= 0.0 || disc < 0.0 {
        return None;
    }
    let thickness = (half_perimeter - disc.sqrt()) / 2.0;
    if half_perimeter - thickness < 4.0 * thickness {
        return None;
    }
    let least = 0.01 * settings.min_feature_size * settings.nozzle_diameter;
    let narrowest = 0.01 * settings.min_bead_width * settings.nozzle_diameter;
    let axis = medial::medial_axis(shape, AXIS_SPACING * width, 0.5 * least.max(1e-3), width);
    let lines: Vec<Vec<CentreLine>> = (axis.iter())
        .map(|line| width_pieces(line, WIDTH_STEP * width))
        .collect();
    let deposit: f64 = (lines.iter().flatten())
        .map(|(points, closed, w)| line_length(points, *closed) * w)
        .sum();
    if deposit <= 0.0 {
        return None;
    }
    let scale = area / deposit;
    let transition = 0.01 * settings.wall_transition_length * settings.nozzle_diameter;
    // The fastest change of thickness along the middle that still gets
    // transitions: the two sides of a wedge of that angle.
    let steepest = 2.0 * (0.5 * settings.wall_transition_angle.to_radians()).sin();
    let count = settings.wall_distribution_count as usize;
    let number = |w: f64| ((w / width).round() as usize).clamp(1, 2 * walls);
    // The widths of the lines across a piece `w` thick, `lines` of them;
    // false for gaps.
    let layout = |w: f64, lines: usize| -> Vec<(f64, bool)> {
        match lines {
            1 => vec![(w, true)],
            _ => (bead_widths(w, lines, width, count).into_iter())
                .map(|b| (b, true))
                .collect(),
        }
    };
    let (mut outer, mut inner) = (Vec::new(), Vec::new());
    for pieces in &lines {
        let n = pieces.len();
        let cyclic = n > 1 && pieces[0].0.first() == pieces[n - 1].0.last();
        let info: Vec<(f64, f64)> = (pieces.iter())
            .map(|(points, closed, w)| (w * scale, line_length(points, *closed)))
            .collect();
        let neighbour = |i: usize, after: bool| match (after, i) {
            (false, 0) => cyclic.then_some(n - 1),
            (false, _) => Some(i - 1),
            (true, _) if i + 1 < n => Some(i + 1),
            (true, _) => cyclic.then_some(0),
        };
        let slope = |i: usize, j: usize| {
            (info[i].0 - info[j].0).abs() / (0.5 * (info[i].1 + info[j].1)).max(1e-9)
        };
        let steep = |i: usize| {
            [false, true]
                .iter()
                .filter_map(|&after| neighbour(i, after))
                .any(|j| slope(i, j) > steepest)
        };
        for (i, (points, closed, _)) in pieces.iter().enumerate() {
            let (w, length) = info[i];
            if steep(i) {
                // As many lines of line width as fit, from both sides.
                let fit = ((w / width).floor() as usize).clamp(1, 2 * walls);
                let full = match fit {
                    1 => vec![(w, true)],
                    _ => {
                        let side = vec![(width, true); fit / 2];
                        let gap = 0.5 * (w - fit as f64 * width).max(0.0);
                        let mut out = side.clone();
                        out.push((gap, false));
                        if fit % 2 == 1 {
                            out.push((width, true));
                        }
                        out.push((gap, false));
                        out.extend(side);
                        out
                    }
                };
                place(points, *closed, w, &full, narrowest, &mut outer, &mut inner);
                continue;
            }
            let here = number(w);
            let full = layout(w, here);
            // The fewer lines of a neighbour at either end, if they are
            // taken over here.
            let fewer = |after: bool| {
                let j = neighbour(i, after)?;
                let there = number(info[j].0);
                (there < here && !steep(j) && transition > 0.0)
                    .then(|| stretch(&layout(w, there), here))
            };
            let (start, end) = (fewer(false), fewer(true));
            let zones = match (&start, &end) {
                (Some(_), Some(_)) => transition.min(0.5 * length),
                _ => transition.min(length),
            };
            // Cut the piece: transition steps at either end, the rest in one.
            let mut cuts = Vec::new();
            let step = zones / TRANSITION_STEPS as f64;
            if let Some(from) = &start {
                for k in 0..TRANSITION_STEPS {
                    let t = (k as f64 + 0.5) / TRANSITION_STEPS as f64;
                    cuts.push((k as f64 * step, (k + 1) as f64 * step, Some((from, t))));
                }
            }
            let a = if start.is_some() { zones } else { 0.0 };
            let b = if end.is_some() {
                length - zones
            } else {
                length
            };
            if b - a > 1e-6 {
                cuts.push((a, b, None));
            }
            if let Some(from) = &end {
                for k in (0..TRANSITION_STEPS).rev() {
                    let t = (k as f64 + 0.5) / TRANSITION_STEPS as f64;
                    let to = length - k as f64 * step;
                    cuts.push((to - step, to, Some((from, t))));
                }
            }
            if cuts.len() == 1 {
                place(points, *closed, w, &full, narrowest, &mut outer, &mut inner);
                continue;
            }
            for (from, to, blend) in cuts {
                let part = sub_line(points, from, to);
                let mixed: Vec<(f64, bool)> = match blend {
                    None => full.clone(),
                    Some((fewer, t)) => (fewer.iter().zip(&full))
                        .map(|(&(f, _), &(g, _))| ((1.0 - t) * f + t * g, true))
                        .collect(),
                };
                place(&part, false, w, &mixed, narrowest, &mut outer, &mut inner);
            }
        }
    }
    let mut work = Vec::new();
    if !inner.is_empty() {
        work.push(Work::Centred(inner, PathKind::InnerWall));
    }
    if !outer.is_empty() {
        work.push(Work::Centred(outer, PathKind::OuterWall));
    }
    (!work.is_empty()).then_some(work)
}

/// How many steps a transition between numbers of lines takes.
const TRANSITION_STEPS: usize = 4;

/// The lines `fewer` (widths across, from one side to the other) as `lines`
/// lines: the same lines on either side, the middle one (if their number is
/// odd) split into as many equal parts as are missing, or lines of no width
/// in the middle (if it is even). Side by side they cover the same.
fn stretch(fewer: &[(f64, bool)], lines: usize) -> Vec<(f64, bool)> {
    let side = fewer.len() / 2;
    let middle: f64 = fewer[side..fewer.len() - side].iter().map(|b| b.0).sum();
    let parts = lines - 2 * side;
    let mut out = fewer[..side].to_vec();
    out.extend(vec![(middle / parts as f64, true); parts]);
    out.extend_from_slice(&fewer[fewer.len() - side..]);
    out
}

/// Lines along `points` (a piece of the middle of a strip `w` thick), side
/// by side across it with the widths `beads` (false for gaps): the first and
/// last as outer walls, the others as inner walls. Lines thinner than half
/// of `narrowest` are left out, the others are at least that wide.
fn place(
    points: &[Point],
    closed: bool,
    w: f64,
    beads: &[(f64, bool)],
    narrowest: f64,
    outer: &mut Vec<CentreLine>,
    inner: &mut Vec<CentreLine>,
) {
    if beads.len() == 1 {
        outer.push((points.to_vec(), closed, w.max(narrowest)));
        return;
    }
    let across = across(points, closed);
    let mut edge = -0.5 * w;
    let last = beads.len() - 1;
    for (k, &(bead, printed)) in beads.iter().enumerate() {
        let shift = edge + 0.5 * bead;
        edge += bead;
        if !printed || bead < 0.5 * narrowest {
            continue;
        }
        let moved = (points.iter().zip(&across))
            .map(|(p, a)| [p[0] + shift * a[0], p[1] + shift * a[1]])
            .collect();
        match k == 0 || k == last {
            true => outer.push((moved, closed, bead.max(narrowest))),
            false => inner.push((moved, closed, bead.max(narrowest))),
        }
    }
}

/// The part of the open line `points` from `from` to `to` millimetres
/// along it.
fn sub_line(points: &[Point], from: f64, to: f64) -> Vec<Point> {
    let mut out = Vec::new();
    let mut along = 0.0;
    for s in points.windows(2) {
        let d = distance(s[0], s[1]);
        let at = |x: f64| {
            let f = ((x - along) / d.max(1e-12)).clamp(0.0, 1.0);
            [
                s[0][0] + f * (s[1][0] - s[0][0]),
                s[0][1] + f * (s[1][1] - s[0][1]),
            ]
        };
        if along + d >= from && along <= to {
            if out.is_empty() {
                out.push(at(from));
            }
            if along + d <= to {
                out.push(s[1]);
            } else {
                out.push(at(to));
                break;
            }
        }
        along += d;
    }
    out
}

/// The widths of `lines` lines side by side across a thickness `w`, from
/// one side to the other: the middle ones, up to `count` walls from the
/// middle on either side (one line in the middle for an odd number), share
/// what the others, `width` wide each, leave; all are equal where the
/// middle ones would get too thin or too wide for that.
fn bead_widths(w: f64, lines: usize, width: f64, count: usize) -> Vec<f64> {
    let middle = match lines % 2 {
        0 => (2 * count).min(lines),
        _ => (2 * count).saturating_sub(1).max(1).min(lines),
    };
    let fixed = lines - middle;
    let shared = (w - fixed as f64 * width) / middle as f64;
    if fixed == 0 || !(0.5 * width..=1.5 * width).contains(&shared) {
        return vec![w / lines as f64; lines];
    }
    (0..lines)
        .map(|k| match k < fixed / 2 || k >= lines - fixed / 2 {
            true => width,
            false => shared,
        })
        .collect()
}

/// An axis line in pieces of about the same width, each thinned out: a
/// piece ends where the widths along it (twice the radii) would differ by
/// more than `step`, and is as wide as their mean along its length.
fn width_pieces(line: &medial::AxisLine, step: f64) -> Vec<CentreLine> {
    let mut points = line.points.clone();
    let mut radii = line.radii.clone();
    if line.closed {
        points.push(points[0]);
        radii.push(radii[0]);
    }
    let segments = points.len() - 1;
    let widths: Vec<f64> = (0..segments).map(|i| radii[i] + radii[i + 1]).collect();
    let mut pieces = Vec::new();
    let mut start = 0;
    let (mut low, mut high) = (f64::INFINITY, f64::NEG_INFINITY);
    for i in 0..=segments {
        let ends = i == segments || (i > start && widths[i].max(high) - widths[i].min(low) > step);
        if ends {
            let (mut length, mut sum) = (0.0, 0.0);
            for k in start..i {
                let d = distance(points[k], points[k + 1]);
                length += d;
                sum += d * widths[k];
            }
            let mean = if length > 0.0 {
                sum / length
            } else {
                widths[start]
            };
            pieces.push((points[start..=i].to_vec(), mean));
            start = i;
            (low, high) = (f64::INFINITY, f64::NEG_INFINITY);
        }
        if i < segments {
            (low, high) = (low.min(widths[i]), high.max(widths[i]));
        }
    }
    if line.closed && pieces.len() == 1 {
        let (_, mean) = pieces[0];
        let points = polygon::simplify(&line.points, PATH_RESOLUTION);
        return vec![(points, true, mean)];
    }
    pieces
        .into_iter()
        .map(|(points, mean)| {
            (
                polygon::simplify_open(&points, PATH_RESOLUTION),
                false,
                mean,
            )
        })
        .collect()
}

/// The rearmost of the points that `allowed` lets through (largest Y, then
/// smallest X). Points almost as far back as the rearmost one count as
/// equally far back; otherwise rounding would move the seam along a straight
/// rear edge from layer to layer.
fn rearmost(points: &[Point], allowed: impl Fn(usize) -> bool) -> usize {
    let back = (0..points.len())
        .filter(|&j| allowed(j))
        .map(|j| points[j][1])
        .fold(f64::MIN, f64::max);
    let mut rear = None;
    for (j, p) in points.iter().enumerate() {
        let better = rear.is_none_or(|r: usize| p[0] < points[r][0]);
        if allowed(j) && p[1] >= back - SEAM_TOLERANCE && better {
            rear = Some(j);
        }
    }
    rear.unwrap_or(0)
}

/// How sharply a closed loop turns around each of its points, measured over
/// `reach` millimetres of path on either side, so that a corner rounded off
/// by many short edges counts like a sharp one: one minus the cosine of the
/// angle between the chord from the point `reach` behind to this point and
/// the chord from this point to the one `reach` ahead. Positive where the
/// loop turns left, which is an outward corner (outer contours run
/// counter-clockwise, holes clockwise), negative where it turns right, an
/// inward corner.
// ponytail: chords, not the true total turn: a rounded corner measures a
// little blunter than a sharp one of the same angle, turns of more than
// 180 degrees within the reach are not told apart from smaller ones, and
// corners closer together than `reach` blur into one.
fn corners(points: &[Point], reach: f64) -> Vec<f64> {
    let n = points.len();
    let perimeter: f64 = (0..n)
        .map(|j| distance(points[j], points[(j + 1) % n]))
        .sum();
    let reach = reach.min(perimeter / 4.0);
    if reach <= 0.0 {
        return vec![0.0; n];
    }
    // The point `reach` along the loop from point `j`, ahead or behind.
    let along = |j: usize, ahead: bool| {
        let mut k = j;
        let mut left = reach;
        for _ in 0..n {
            let next = if ahead { (k + 1) % n } else { (k + n - 1) % n };
            let (p, q) = (points[k], points[next]);
            let d = distance(p, q);
            if d >= left {
                let t = left / d;
                return [p[0] + t * (q[0] - p[0]), p[1] + t * (q[1] - p[1])];
            }
            left -= d;
            k = next;
        }
        points[k]
    };
    (0..n)
        .map(|j| {
            let (p, q, r) = (along(j, false), points[j], along(j, true));
            let (a, b) = ([q[0] - p[0], q[1] - p[1]], [r[0] - q[0], r[1] - q[1]]);
            let lengths = distance(p, q) * distance(q, r);
            if lengths == 0.0 {
                return 0.0;
            }
            let sharpness = 1.0 - (a[0] * b[0] + a[1] * b[1]) / lengths;
            if a[0] * b[1] - a[1] * b[0] < 0.0 {
                -sharpness
            } else {
                sharpness
            }
        })
        .collect()
}

/// Appends closed loops, always continuing with the loop whose nearest
/// vertex is closest to the current position. Where a loop starts is up to
/// `seam`, among the points that `marks` (painting and seam points) leave;
/// loops shorter than the line `width` are dropped.
fn push_loops(
    mut loops: Vec<Contour>,
    kind: PathKind,
    width: f64,
    seam: SeamPosition,
    marks: &SeamMarks,
    position: &mut Point,
    paths: &mut Vec<Path>,
) {
    loops.retain(|l| l.len() >= 3);
    while !loops.is_empty() {
        let mut best = (0, 0, f64::INFINITY);
        for (i, contour) in loops.iter().enumerate() {
            for (j, &p) in contour.iter().enumerate() {
                let d = distance(*position, p);
                if d < best.2 {
                    best = (i, j, d);
                }
            }
        }
        let mut points = loops.swap_remove(best.0);
        // Painting and seam points may add points to the loop and leave
        // only some to the seam.
        let restriction = seam_paint::restrict(marks, &mut points, width);
        let allowed = |j: usize| restriction.as_ref().is_none_or(|r| r.allowed[j]);
        // Seams keep off what hangs over nothing, where the loop leaves
        // room.
        let supported = |j: usize| !point_inside(&marks.hanging, points[j]);
        let avoid = !marks.hanging.is_empty()
            && (0..points.len()).any(|j| allowed(j) && supported(j))
            && (0..points.len()).any(|j| allowed(j) && !supported(j));
        let ok = |j: usize| allowed(j) && (!avoid || supported(j));
        let corner = || {
            // Inward corners hide the seam best, so they win over any
            // outward corner; among the sharpest of one kind, the rearmost.
            let turn = corners(&points, SEAM_CORNER_REACH * width);
            let sharpest_of = |side: f64| {
                (0..points.len())
                    .filter(|&j| ok(j))
                    .map(|j| side * turn[j])
                    .fold(0.0, f64::max)
            };
            let inward = sharpest_of(-1.0);
            let (side, sharpest) = if inward >= MIN_SEAM_CORNER {
                (-1.0, inward)
            } else {
                (1.0, sharpest_of(1.0))
            };
            if sharpest < MIN_SEAM_CORNER {
                rearmost(&points, ok)
            } else {
                rearmost(&points, |j| {
                    ok(j) && side * turn[j] >= sharpest - SEAM_CORNER_TOLERANCE
                })
            }
        };
        let mut start = match seam {
            SeamPosition::Rear => rearmost(&points, ok),
            SeamPosition::Corner => corner(),
            SeamPosition::Aligned => {
                let nearest_to = |target: Point| {
                    (0..points.len()).filter(|&j| ok(j)).min_by(|&a, &b| {
                        distance(points[a], target).total_cmp(&distance(points[b], target))
                    })
                };
                // The seam of the layer below that is nearest to the loop,
                // if it lies close enough to belong to it.
                let below = (marks.below.iter())
                    .filter_map(|&seam| {
                        nearest_to(seam).map(|j| (distance(points[j], seam), j, seam))
                    })
                    .min_by(|a, b| a.0.total_cmp(&b.0))
                    .filter(|&(d, ..)| d <= SEAM_ALIGN_REACH * width);
                let start = corner();
                match below {
                    Some((_, j, seam))
                        if distance(points[start], seam) > SEAM_CORNER_REACH * width =>
                    {
                        j
                    }
                    _ => start,
                }
            }
            SeamPosition::Nearest if restriction.is_some() || avoid => (0..points.len())
                .filter(|&j| ok(j))
                .fold(None, |nearest: Option<usize>, j| match nearest {
                    Some(n) if distance(*position, points[n]) <= distance(*position, points[j]) => {
                        nearest
                    }
                    _ => Some(j),
                })
                .unwrap_or(0),
            SeamPosition::Nearest => best.1,
            // The loop starts where `region_work` turned it to, or at the
            // first point after that the marks leave.
            SeamPosition::Random => (0..points.len()).find(|&j| ok(j)).unwrap_or(0),
        };
        if let Some(restriction) = &restriction {
            start = restriction.finish(&mut points, start);
        }
        points.rotate_left(start);
        let path = Path {
            kind,
            points,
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
        if path.length() >= width {
            *position = path.points[0];
            paths.push(path);
        }
    }
}

/// Has the closed loop `points` start `by` mm back along it from its first
/// point, adding a point there; loops no longer than twice that keep their
/// start.
fn start_back(points: &mut Vec<Point>, by: f64) {
    if by <= 0.0 || points.len() < 3 || line_length(points, true) <= 2.0 * by {
        return;
    }
    let mut left = by;
    // Back from the first point: to the last, the one before, ...
    let mut at = points[0];
    for j in (1..points.len()).rev() {
        let d = distance(at, points[j]);
        if (d - left).abs() <= 1e-9 {
            points.rotate_left(j);
            return;
        }
        if d > left {
            let t = left / d;
            let point = [
                at[0] + (points[j][0] - at[0]) * t,
                at[1] + (points[j][1] - at[1]) * t,
            ];
            // The new point goes between `j` and the one after it.
            points.insert(j + 1, point);
            points.rotate_left(j + 1);
            return;
        }
        left -= d;
        at = points[j];
    }
}

/// Appends open lines (segments or polylines), always continuing with the
/// nearest end. Lines starting within `join_distance` of the previous end
/// are joined into one path.
fn push_lines<L: AsRef<[Point]>>(
    mut lines: Vec<L>,
    kind: PathKind,
    join_distance: f64,
    position: &mut Point,
    paths: &mut Vec<Path>,
) {
    lines.retain(|line| !line.as_ref().is_empty());
    let mut current: Option<Path> = None;
    while !lines.is_empty() {
        let mut best = (0, false, f64::INFINITY);
        for (i, line) in lines.iter().enumerate() {
            let line = line.as_ref();
            for (reversed, end) in [(false, line[0]), (true, line[line.len() - 1])] {
                let d = distance(*position, end);
                if d < best.2 {
                    best = (i, reversed, d);
                }
            }
        }
        // Keep the order of the remaining lines stable so ties resolve the
        // same way on every run.
        let mut line = lines.remove(best.0).as_ref().to_vec();
        if best.1 {
            line.reverse();
        }
        let end = line[line.len() - 1];
        match &mut current {
            Some(path) if best.2 <= join_distance => path.points.extend(line),
            _ => {
                paths.extend(current.take());
                current = Some(Path {
                    kind,
                    points: line,
                    closed: false,
                    travel_inside: false,
                    extruder: 0,
                    object: NO_OBJECT,
                    width: None,
                    height: None,
                    travel: Vec::new(),
                    hanging: false,
                    overhang: 0,
                    loop_length: None,
                });
            }
        }
        *position = end;
    }
    paths.extend(current);
}

/// Appends lines along the middle of narrow regions, always continuing with
/// the nearest end of an open line or the nearest point of a loop.
fn push_centred(
    mut lines: Vec<CentreLine>,
    kind: PathKind,
    position: &mut Point,
    paths: &mut Vec<Path>,
) {
    while !lines.is_empty() {
        let mut best = (0, 0, f64::INFINITY);
        for (i, (points, closed, _)) in lines.iter().enumerate() {
            for (j, &p) in points.iter().enumerate() {
                let end = j == 0 || j + 1 == points.len();
                let d = distance(*position, p);
                if (*closed || end) && d < best.2 {
                    best = (i, j, d);
                }
            }
        }
        let (mut points, closed, width) = lines.remove(best.0);
        if closed {
            points.rotate_left(best.1);
        } else if best.1 > 0 {
            points.reverse();
        }
        *position = if closed {
            points[0]
        } else {
            points[points.len() - 1]
        };
        paths.push(Path {
            kind,
            points,
            closed,
            travel_inside: false,
            extruder: 0,
            object: NO_OBJECT,
            width: Some(width),
            height: None,
            travel: Vec::new(),
            hanging: false,
            overhang: 0,
            loop_length: None,
        });
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::field_reassign_with_default)]
    use super::tool_order::by_least_purge as printing_order;
    use super::*;
    use slicer_core::{SeamPaint, SupportPaint};
    use slicer_profiles::SurfacePattern;
    use slicer_profiles::ToolchangeOrdering;

    fn extruded_length(layer: &Layer, kind: PathKind) -> f64 {
        layer
            .paths
            .iter()
            .filter(|p| p.kind == kind)
            .map(Path::length)
            .sum()
    }

    #[test]
    fn cube_has_expected_layers_and_structure() {
        let settings = Settings::default();
        let toolpaths = generate(&Mesh::cuboid(20.0, 20.0, 20.0), &settings).unwrap();
        assert_eq!(toolpaths.layers.len(), 100);
        assert!((toolpaths.layers[0].z - 0.2).abs() < 1e-9);
        assert!((toolpaths.layers[99].z - 20.0).abs() < 1e-6);

        let kinds = |i: usize| -> Vec<PathKind> {
            let mut kinds: Vec<PathKind> =
                toolpaths.layers[i].paths.iter().map(|p| p.kind).collect();
            kinds.dedup();
            kinds
        };
        use PathKind::*;
        assert_eq!(kinds(0), [Skirt, InnerWall, OuterWall, BottomSurface]);
        assert_eq!(kinds(3), [InnerWall, OuterWall, SolidInfill]);
        assert_eq!(kinds(4), [InnerWall, OuterWall, SparseInfill]);
        assert_eq!(kinds(94), [InnerWall, OuterWall, SparseInfill]);
        assert_eq!(kinds(95), [InnerWall, OuterWall, SolidInfill]);

        // Outer wall centre line of a 20 mm square, half a line width inside.
        let outer = extruded_length(&toolpaths.layers[50], OuterWall);
        assert!(
            (outer - 4.0 * (20.0 - settings.line_width)).abs() < 1e-3,
            "{outer}"
        );
    }

    #[test]
    fn model_is_centred_and_stays_on_the_bed() {
        let settings = Settings::default();
        let mut mesh = Mesh::cuboid(20.0, 30.0, 2.0);
        mesh.translate([-500.0, 300.0, 40.0]);
        let toolpaths = generate(&mesh, &settings).unwrap();
        assert_eq!(toolpaths.layers.len(), 10);
        let points: Vec<Point> = toolpaths
            .layers
            .iter()
            .flat_map(|l| &l.paths)
            .filter(|p| p.kind == PathKind::OuterWall)
            .flat_map(|p| p.points.clone())
            .collect();
        let min_x = points.iter().map(|p| p[0]).fold(f64::INFINITY, f64::min);
        let max_y = points
            .iter()
            .map(|p| p[1])
            .fold(f64::NEG_INFINITY, f64::max);
        assert!((min_x - (100.0 + 0.225)).abs() < 1e-3, "{min_x}");
        assert!((max_y - (125.0 - 0.225)).abs() < 1e-3, "{max_y}");
    }

    #[test]
    fn objects_placed_as_given_keep_their_positions() {
        let settings = Settings {
            skirt_loops: 0,
            ..Settings::default()
        };
        // One floats above the bed and is put down; the other is taller.
        let mut low = Mesh::cuboid(10.0, 10.0, 2.0);
        low.translate([20.0, 30.0, 7.0]);
        let mut tall = Mesh::cuboid(10.0, 20.0, 4.0);
        tall.translate([150.0, 100.0, 0.0]);
        let stop = AtomicBool::new(false);
        let mut diagnostics = Diagnostics::new();
        let objects = [low, tall];
        let toolpaths = generate_plate(
            &objects,
            Placement::AsGiven,
            &settings,
            &mut diagnostics,
            &stop,
        )
        .unwrap();
        assert!(diagnostics.is_empty(), "{:?}", diagnostics.codes());
        assert_eq!(toolpaths.layers.len(), 20);
        let centres = |layer: &Layer| -> Vec<Point> {
            layer
                .paths
                .iter()
                .filter(|p| p.kind == PathKind::OuterWall)
                .map(|p| {
                    let (lo, hi) =
                        p.points
                            .iter()
                            .fold(([f64::MAX; 2], [f64::MIN; 2]), |(lo, hi), q| {
                                (
                                    [lo[0].min(q[0]), lo[1].min(q[1])],
                                    [hi[0].max(q[0]), hi[1].max(q[1])],
                                )
                            });
                    [(lo[0] + hi[0]) / 2.0, (lo[1] + hi[1]) / 2.0]
                })
                .collect()
        };
        let mut first = centres(&toolpaths.layers[0]);
        first.sort_by(|a, b| a[0].total_cmp(&b[0]));
        assert_eq!(first.len(), 2);
        assert!(distance(first[0], [25.0, 35.0]) < 1e-6, "{first:?}");
        assert!(distance(first[1], [155.0, 110.0]) < 1e-6, "{first:?}");
        assert_eq!(centres(&toolpaths.layers[15]).len(), 1);

        // Centred, the two keep their distance and the group moves.
        let centred = generate_plate(
            &objects,
            Placement::Centre,
            &settings,
            &mut diagnostics,
            &stop,
        )
        .unwrap();
        assert_eq!(centres(&centred.layers[0]).len(), 1, "the low one floats");

        let mut off = objects.clone();
        off[1].translate([70.0, 0.0, 0.0]);
        let error = generate_plate(&off, Placement::AsGiven, &settings, &mut diagnostics, &stop)
            .unwrap_err();
        assert_eq!(slicer_core::Diagnose::code(&error), "slicing.outside_bed");
    }

    #[test]
    fn overlapping_shells_extrude_their_union_once() {
        // The gear of the reference models: a hub cylinder runs through the
        // gear. The mesh volume counts the overlap twice; the print must not.
        let mut gear = slicer_core::primitives::extrude(
            &slicer_core::primitives::gear_contour(16, 18.0, 3.0),
            [0.0, 0.0],
            6.0,
            1,
            0.0,
        );
        let hub = slicer_core::primitives::cylinder(8.0, 10.0, 48);
        let overlap = hub.volume() * 6.0 / 10.0;
        gear.merge(&hub);
        let mut settings = Settings::default();
        settings.infill_density = 100.0;
        settings.skirt_loops = 0;
        let toolpaths = generate(&gear, &settings).unwrap();
        let volume: f64 = toolpaths
            .layers
            .iter()
            .flat_map(|l| l.paths.iter().map(move |p| (l.height, p)))
            .map(|(h, p)| p.length() * p.width.unwrap_or(settings.line_width) * h)
            .sum();
        let union = gear.volume() - overlap;
        assert!((volume / union - 1.0).abs() < 0.03, "{volume} of {union}");
        assert!(
            volume / gear.volume() < 0.9,
            "the overlap was printed twice"
        );
    }

    #[test]
    fn solid_cube_extrudes_its_own_volume() {
        let mut settings = Settings::default();
        settings.infill_density = 100.0;
        settings.skirt_loops = 0;
        settings.infill_overlap = 0.0;
        let toolpaths = generate(&Mesh::cuboid(20.0, 20.0, 10.0), &settings).unwrap();
        // Nominal volume: every millimetre of path deposits width x height.
        let volume: f64 = toolpaths
            .layers
            .iter()
            .map(|l| l.paths.iter().map(Path::length).sum::<f64>() * settings.line_width * l.height)
            .sum();
        let ratio = volume / 4000.0;
        assert!(
            (ratio - 1.0).abs() < 0.03,
            "extruded {volume} mm3, ratio {ratio}"
        );
    }

    #[test]
    fn steps_get_solid_infill_where_exposed() {
        // A wide base with a narrow tower: the base top around the tower
        // must be solid, the part under the tower stays sparse.
        let mut base = Mesh::cuboid(30.0, 30.0, 5.0);
        let mut tower = Mesh::cuboid(10.0, 10.0, 10.0);
        tower.translate([10.0, 10.0, 5.0]);
        let offset = base.vertices.len() as u32;
        base.vertices.extend(tower.vertices);
        base.triangles
            .extend(tower.triangles.iter().map(|t| t.map(|i| i + offset)));

        let settings = Settings::default();
        let toolpaths = generate(&base, &settings).unwrap();
        // Layer 24 is the last base layer (z = 5.0), layer 15 is deep inside.
        let top_of_base = &toolpaths.layers[24];
        let solid = extruded_length(top_of_base, PathKind::SolidInfill)
            + extruded_length(top_of_base, PathKind::TopSurface);
        let sparse = extruded_length(top_of_base, PathKind::SparseInfill);
        assert!(solid > 1000.0, "{solid}");
        assert!(sparse > 1.0, "{sparse}");
        assert_eq!(
            extruded_length(&toolpaths.layers[12], PathKind::SolidInfill),
            0.0
        );
    }

    #[test]
    fn supports_end_exactly_the_top_distance_below() {
        // A shelf 5 mm up, hanging out 15 mm from a pillar, on supports
        // 0.3 mm below it with layers of 0.2 mm.
        let mut mesh = Mesh::cuboid(10.0, 20.0, 5.0);
        let mut shelf = Mesh::cuboid(25.0, 20.0, 2.0);
        shelf.translate([0.0, 0.0, 5.0]);
        mesh.merge(&shelf);
        let layers = |independent: bool| -> Vec<Layer> {
            let settings = Settings {
                supports: true,
                support_top_z_distance: 0.3,
                independent_support_layer_height: independent,
                ..Settings::default()
            };
            generate(&mesh, &settings).unwrap().layers
        };
        let plain = layers(false);
        assert!(
            plain
                .iter()
                .all(|l| (l.height - 0.2).abs() < 1e-9 || l.z < 0.3)
        );
        let exact = layers(true);
        assert_eq!(exact.len(), plain.len() + 1);
        let thin: Vec<&Layer> = exact
            .iter()
            .filter(|l| (l.height - 0.1).abs() < 1e-9)
            .collect();
        assert_eq!(thin.len(), 1);
        let thin = thin[0];
        assert!(!thin.paths.is_empty());
        assert!(
            thin.paths
                .iter()
                .all(|p| p.kind == PathKind::SupportInterface)
        );
        // Its top lies 0.3 mm below the bottom of the shelf.
        assert!((thin.z - 4.7).abs() < 1e-6, "{}", thin.z);
        // The layers stay in order.
        assert!(exact.windows(2).all(|w| w[0].z < w[1].z));
    }

    #[test]
    fn arachne_walls_follow_a_tapering_strip() {
        // A strip 20 mm long, 0.5 mm thin at one end and 1.7 mm at the
        // other: one or two lines at the thin end, four at the thick one,
        // all about a line width wide; classic walls keep their width instead.
        let strip = [[0.0, -0.25], [20.0, -0.85], [20.0, 0.85], [0.0, 0.25]];
        let mesh = slicer_core::primitives::extrude(&strip, [10.0, 0.0], 2.0, 1, 0.0);
        let walls = |generator: WallGenerator| -> Vec<Path> {
            let settings = Settings {
                wall_generator: generator,
                ..Settings::default()
            };
            let toolpaths = generate(&mesh, &settings).unwrap();
            (toolpaths.layers[5].paths.iter())
                .filter(|p| matches!(p.kind, PathKind::OuterWall | PathKind::InnerWall))
                .cloned()
                .collect()
        };
        let arachne = walls(WallGenerator::Arachne);
        // How many lines cross the strip at x from its thin end (the model
        // sits in the middle of the bed).
        let start = (arachne.iter().flat_map(|p| &p.points)).fold(f64::MAX, |m, p| m.min(p[0]));
        let crossing = |x: f64| {
            let x = start + x;
            (arachne.iter())
                .filter(|p| {
                    p.points
                        .windows(2)
                        .any(|s| (s[0][0] - x) * (s[1][0] - x) <= 0.0)
                })
                .count()
        };
        assert_eq!(crossing(19.0), 4, "{arachne:?}");
        assert!(crossing(2.0) <= 2, "{}", crossing(2.0));
        let widths: Vec<f64> = arachne.iter().filter_map(|p| p.width).collect();
        assert!(widths.len() == arachne.len(), "{widths:?}");
        // Up to one and a half line widths stay one line.
        assert!(
            widths.iter().all(|&w| (0.3..0.7).contains(&w)),
            "{widths:?}"
        );
        // The thick end has inner walls.
        assert!(arachne.iter().any(|p| p.kind == PathKind::InnerWall));
        let classic = walls(WallGenerator::Classic);
        assert!(classic.iter().any(|p| p.closed));
    }

    /// The walls of layer 5 of `outline` extruded 2 mm high, with Arachne
    /// and `change` applied to the settings.
    fn arachne_walls(outline: &[Point], change: impl Fn(&mut Settings)) -> Vec<Path> {
        let mesh = slicer_core::primitives::extrude(outline, [10.0, 0.0], 2.0, 1, 0.0);
        let mut settings = Settings {
            wall_generator: WallGenerator::Arachne,
            ..Settings::default()
        };
        change(&mut settings);
        let toolpaths = generate(&mesh, &settings).unwrap();
        (toolpaths.layers[5].paths.iter())
            .filter(|p| matches!(p.kind, PathKind::OuterWall | PathKind::InnerWall))
            .cloned()
            .collect()
    }

    /// What the lines `paths` cover: length times width.
    fn covered(paths: &[Path]) -> f64 {
        (paths.iter())
            .map(|p| line_length(&p.points, p.closed) * p.width.unwrap_or(0.0))
            .sum()
    }

    #[test]
    fn arachne_moves_lines_over_gradually() {
        // Three lines become four: the middle one splits into two halves
        // that side by side cover the same; two lines become three: a line
        // of no width comes in between.
        let three = [(0.45, true), (0.6, true), (0.45, true)];
        let four = stretch(&three, 4);
        assert_eq!(four.len(), 4);
        assert!((four[1].0 - 0.3).abs() < 1e-9 && (four[2].0 - 0.3).abs() < 1e-9);
        assert_eq!(four[0], three[0]);
        let three = stretch(&[(0.5, true), (0.5, true)], 3);
        assert!(three[1].0.abs() < 1e-9 && (three[0].0 - 0.5).abs() < 1e-9);
        // On a strip tapering from 0.5 to 1.7 mm the number of lines changes
        // in steps, so there are more, shorter lines than with abrupt
        // changes, and both cover the strip.
        let strip = [[0.0, -0.25], [20.0, -0.85], [20.0, 0.85], [0.0, 0.25]];
        let gradual = arachne_walls(&strip, |_| {});
        let abrupt = arachne_walls(&strip, |s| s.wall_transition_length = 0.0);
        assert!(
            gradual.len() > abrupt.len(),
            "{} {}",
            gradual.len(),
            abrupt.len()
        );
        let area = 20.0 * (0.5 + 1.7) / 2.0;
        for paths in [&gradual, &abrupt] {
            let c = covered(paths);
            assert!((c - area).abs() < 0.15 * area, "{c} {area}");
        }
    }

    #[test]
    fn arachne_leaves_steep_wedges_open_in_the_middle() {
        // A wedge from 0.2 to 1.7 mm over 6 mm tapers faster than a wedge of
        // 10 degrees: its lines keep their width and the middle stays open,
        // so they cover less than with a threshold of 59 degrees, where
        // they fill it.
        let wedge = [[0.0, -0.1], [6.0, -0.85], [6.0, 0.85], [0.0, 0.1]];
        let steep = covered(&arachne_walls(&wedge, |_| {}));
        let filled = covered(&arachne_walls(&wedge, |s| s.wall_transition_angle = 59.0));
        let area = 6.0 * (0.2 + 1.7) / 2.0;
        assert!(steep < 0.95 * filled, "{steep} {filled}");
        assert!((filled - area).abs() < 0.15 * area, "{filled} {area}");
    }

    #[test]
    fn arachne_spreads_the_thickness_over_the_middle_walls() {
        // Four lines over 2 mm with 0.45 mm walls: the outer two keep their
        // width, the middle two share the rest; with two walls from the
        // middle all four are equal.
        let beads = bead_widths(2.0, 4, 0.45, 1);
        assert_eq!(beads.len(), 4);
        assert!((beads[0] - 0.45).abs() < 1e-9 && (beads[3] - 0.45).abs() < 1e-9);
        assert!((beads[1] - 0.55).abs() < 1e-9 && (beads[2] - 0.55).abs() < 1e-9);
        assert!(
            bead_widths(2.0, 4, 0.45, 2)
                .iter()
                .all(|b| (b - 0.5).abs() < 1e-9)
        );
        // Three lines: one in the middle takes the rest.
        let beads = bead_widths(1.5, 3, 0.45, 1);
        assert!((beads[1] - 0.6).abs() < 1e-9, "{beads:?}");
        // The middle would get too thin: all equal.
        let beads = bead_widths(1.1, 3, 0.45, 1);
        assert!(
            beads.iter().all(|b| (b - 1.1 / 3.0).abs() < 1e-9),
            "{beads:?}"
        );
    }

    #[test]
    fn arachne_prints_features_from_min_feature_size() {
        // A fin 0.15 mm thin: too thin for a classic line, enough for
        // Arachne's 25 % of the 0.4 mm nozzle, at 85 % of it wide.
        let mesh = Mesh::cuboid(20.0, 0.15, 2.0);
        let lines = |generator: WallGenerator| -> Vec<f64> {
            let settings = Settings {
                wall_generator: generator,
                ..Settings::default()
            };
            let toolpaths = generate(&mesh, &settings).unwrap();
            (toolpaths.layers[5].paths.iter())
                .map(|p| p.width.unwrap_or(settings.line_width))
                .collect()
        };
        assert!(lines(WallGenerator::Classic).is_empty());
        let arachne = lines(WallGenerator::Arachne);
        assert!(!arachne.is_empty());
        assert!(
            arachne.iter().all(|&w| (w - 0.34).abs() < 1e-9),
            "{arachne:?}"
        );
    }

    #[test]
    fn arachne_lines_part_gradually() {
        // A single line that goes on as one twice as wide: the two halves
        // start in its middle and are a quarter of the width to either side
        // after the transition length.
        let line = |x0: f64, x1: f64| {
            (0..=10)
                .map(|i| [x0 + (x1 - x0) * i as f64 / 10.0, 0.0])
                .collect()
        };
        let lines = vec![(line(0.0, 5.0), false, 0.5), (line(5.0, 10.0), false, 1.0)];
        let split = split_wide(lines, 0.675, 1.2);
        assert_eq!(split.len(), 3);
        for (points, _, width) in &split[1..] {
            assert!((width - 0.5).abs() < 1e-9);
            assert!(points[0][1].abs() < 1e-9, "{:?}", points[0]);
            for p in points.iter().filter(|p| p[0] >= 6.2 - 1e-9) {
                assert!((p[1].abs() - 0.25).abs() < 1e-9, "{p:?}");
            }
            let middle = points
                .iter()
                .find(|p| (p[0] - 5.0).abs() > 1e-9 && p[0] < 6.2)
                .unwrap();
            assert!(
                middle[1].abs() > 0.0 && middle[1].abs() < 0.25,
                "{middle:?}"
            );
        }
        // Without a transition they part at once.
        let lines = vec![(line(0.0, 5.0), false, 0.5), (line(5.0, 10.0), false, 1.0)];
        let split = split_wide(lines, 0.675, 0.0);
        assert!(
            split[1..]
                .iter()
                .all(|(p, ..)| (p[0][1].abs() - 0.25).abs() < 1e-9)
        );
    }

    #[test]
    fn exact_support_gaps_follow_layers_of_different_heights() {
        // Four layers of 0.2 mm, then 0.1 mm; a support on the first five
        // carries a surface 0.25 mm above it.
        let heights: Vec<f64> = [[0.2; 4].as_slice(), &[0.1; 6]].concat();
        let square = vec![vec![vec![
            [0.0, 0.0],
            [10.0, 0.0],
            [10.0, 10.0],
            [0.0, 10.0],
        ]]];
        let supports: Vec<(Shapes, Shapes)> = (0..10)
            .map(|i| match i <= 4 {
                true => (square.clone(), Vec::new()),
                false => (Vec::new(), Vec::new()),
            })
            .collect();
        let mut z = 0.0;
        let mut layers: Vec<Layer> = (heights.iter())
            .enumerate()
            .map(|(i, &h)| {
                z += h;
                let paths = match i <= 4 {
                    true => vec![Path {
                        kind: PathKind::Support,
                        points: vec![[1.0, 1.0], [9.0, 1.0]],
                        closed: false,
                        travel_inside: false,
                        extruder: 2,
                        object: NO_OBJECT,
                        width: None,
                        height: None,
                        travel: Vec::new(),
                        hanging: false,
                        overhang: 0,
                        loop_length: None,
                    }],
                    false => Vec::new(),
                };
                Layer {
                    z,
                    height: h,
                    paths,
                    spiral: false,
                }
            })
            .collect();
        let settings = Settings {
            supports: true,
            support_top_z_distance: 0.25,
            support_bottom_z_distance: 0.0,
            independent_support_layer_height: true,
            ..Settings::default()
        };
        exact_support_gaps(&mut layers, &supports, &heights, &settings);
        assert_eq!(layers.len(), 11);
        // Three layers of 0.1 mm make the gap; 0.05 mm on the support at
        // 0.9 mm makes it 0.25 mm up to the surface at 1.2 mm.
        let thin = &layers[5];
        assert!((thin.height - 0.05).abs() < 1e-9, "{}", thin.height);
        assert!((thin.z - 0.95).abs() < 1e-9, "{}", thin.z);
        assert!(!thin.paths.is_empty());
        assert!(thin.paths.iter().all(|p| p.extruder == 2));
        assert!((layers[8].z - thin.z - 0.25).abs() < 1e-9);
    }

    #[test]
    fn supports_start_exactly_the_bottom_distance_above() {
        // A shelf over a base plate, carried by a pillar at one end; the
        // supports under the shelf stand on the plate, 0.3 mm above it with
        // layers of 0.2 mm.
        let mut mesh = Mesh::cuboid(30.0, 20.0, 2.0);
        let mut pillar = Mesh::cuboid(10.0, 20.0, 5.0);
        pillar.translate([0.0, 0.0, 2.0]);
        mesh.merge(&pillar);
        let mut shelf = Mesh::cuboid(30.0, 20.0, 2.0);
        shelf.translate([0.0, 0.0, 7.0]);
        mesh.merge(&shelf);
        let settings = Settings {
            supports: true,
            support_bottom_z_distance: 0.3,
            independent_support_layer_height: true,
            ..Settings::default()
        };
        let layers = generate(&mesh, &settings).unwrap().layers;
        let support = |l: &Layer| {
            (l.paths.iter())
                .filter(|p| matches!(p.kind, PathKind::Support | PathKind::SupportInterface))
                .count()
        };
        // Two empty layers over the plate, then the first support layer
        // at 2.6 mm reaching down to 2.3 mm.
        let lowest = layers
            .iter()
            .find(|l| l.z > 2.01 && support(l) > 0)
            .unwrap();
        assert!((lowest.z - 2.6).abs() < 1e-6, "{}", lowest.z);
        let high: Vec<f64> = (lowest.paths.iter()).filter_map(|p| p.height).collect();
        assert!(!high.is_empty());
        assert!(high.iter().all(|&h| (h - 0.3).abs() < 1e-9), "{high:?}");
        // Higher up the support lines are as high as their layer.
        let above = layers.iter().find(|l| (l.z - 4.0).abs() < 1e-6).unwrap();
        assert!(support(above) > 0 && above.paths.iter().all(|p| p.height.is_none()));
    }

    #[test]
    fn unanchored_overhangs_grow_from_their_anchor() {
        // A shelf hanging 15 mm out from a pillar: its bridge has one end
        // in the air whichever way it runs.
        let mut mesh = Mesh::cuboid(10.0, 20.0, 5.0);
        let mut shelf = Mesh::cuboid(25.0, 20.0, 2.0);
        shelf.translate([0.0, 0.0, 5.0]);
        mesh.merge(&shelf);
        let bridges = |extra: bool| -> Vec<Path> {
            let settings = Settings {
                extra_perimeters_on_overhangs: extra,
                ..Settings::default()
            };
            let toolpaths = generate(&mesh, &settings).unwrap();
            (toolpaths.layers[25].paths.iter())
                .filter(|p| p.kind == PathKind::Bridge)
                .cloned()
                .collect()
        };
        // Without: lines across, most of them running out into the air.
        assert!(!bridges(false).is_empty());
        // With: lines along the edge of the pillar, each one a line width
        // further out than the one before.
        let grown = bridges(true);
        assert!(grown.len() > 20, "{}", grown.len());
        let middle = |p: &Path| p.points.iter().map(|q| q[0]).sum::<f64>() / p.points.len() as f64;
        let xs: Vec<f64> = grown.iter().map(middle).collect();
        assert!(xs.windows(2).all(|w| w[1] >= w[0] - 1e-6), "{xs:?}");
        // Out over most of the 15 mm the shelf hangs out.
        assert!(xs.last().unwrap() - xs[0] > 12.0, "{xs:?}");
        // They come before the walls, which lean on them.
        let settings = Settings {
            extra_perimeters_on_overhangs: true,
            ..Settings::default()
        };
        let toolpaths = generate(&mesh, &settings).unwrap();
        let paths = &toolpaths.layers[25].paths;
        let first = |kind: PathKind| paths.iter().position(|p| p.kind == kind).unwrap();
        assert!(first(PathKind::Bridge) < first(PathKind::OuterWall));
        // A deck between two pillars is anchored at both ends and keeps
        // its lines.
        let mut mesh = Mesh::cuboid(5.0, 20.0, 5.0);
        let mut pillar = Mesh::cuboid(5.0, 20.0, 5.0);
        pillar.translate([25.0, 0.0, 0.0]);
        mesh.merge(&pillar);
        let mut deck = Mesh::cuboid(30.0, 20.0, 2.0);
        deck.translate([0.0, 0.0, 5.0]);
        mesh.merge(&deck);
        let settings = Settings {
            extra_perimeters_on_overhangs: true,
            ..Settings::default()
        };
        let toolpaths = generate(&mesh, &settings).unwrap();
        let mut bridge = (toolpaths.layers[25].paths.iter()).filter(|p| p.kind == PathKind::Bridge);
        assert!(bridge.clone().count() > 0 && bridge.all(|p| !p.closed));
    }

    #[test]
    fn bridges_run_from_support_to_support() {
        // Two pillars 20 mm apart carry a deck. Turned by a quarter or by
        // 30 or 20 degrees, the lines of the bridge must turn with it.
        for degrees in [0.0_f64, 90.0, 30.0, 20.0] {
            let mut mesh = Mesh::cuboid(5.0, 20.0, 5.0);
            let mut pillar = Mesh::cuboid(5.0, 20.0, 5.0);
            pillar.translate([25.0, 0.0, 0.0]);
            mesh.merge(&pillar);
            let mut deck = Mesh::cuboid(30.0, 20.0, 2.0);
            deck.translate([0.0, 0.0, 5.0]);
            mesh.merge(&deck);
            mesh.rotate_z(degrees.to_radians());
            let (sin, cos) = degrees.to_radians().sin_cos();
            let toolpaths = generate(&mesh, &Settings::default()).unwrap();
            // Supports go under a bridge only if it is longer than allowed.
            for (limit, expected) in [(10.0, true), (25.0, false)] {
                let mut settings = Settings::default();
                settings.supports = true;
                settings.support_bridge_length = limit;
                let supported = generate(&mesh, &settings)
                    .unwrap()
                    .layers
                    .iter()
                    .flat_map(|layer| &layer.paths)
                    .any(|path| path.kind == PathKind::Support);
                assert_eq!(supported, expected, "{degrees} degrees, limit {limit}");
            }
            // Layer 25 is the lowest layer of the deck.
            let mut along = 0.0;
            let mut long = 0.0;
            for path in &toolpaths.layers[25].paths {
                if path.kind != PathKind::Bridge {
                    continue;
                }
                for pair in path.points.windows(2) {
                    let length = distance(pair[0], pair[1]);
                    if length < 2.0 {
                        continue;
                    }
                    long += length;
                    let (dx, dy) = (pair[1][0] - pair[0][0], pair[1][1] - pair[0][1]);
                    if (dx * sin - dy * cos).abs() < 1e-6 * length {
                        along += length;
                        // From pillar to pillar, and a little onto both.
                        assert!(length > 20.5, "{degrees} degrees: {length}");
                    }
                }
            }
            assert!(long > 500.0, "{degrees} degrees: {long}");
            assert!(along > 0.95 * long, "{degrees} degrees: {along} of {long}");
        }
    }

    /// A square plate with a square through-hole. Winding is not
    /// consistent, which the slicer must tolerate.
    fn frame(outer: f64, hole: f64, height: f64) -> Mesh {
        let inset = (outer - hole) / 2.0;
        let ring = |lo: f64, hi: f64, z: f64| [[lo, lo, z], [hi, lo, z], [hi, hi, z], [lo, hi, z]];
        let mut mesh = Mesh::default();
        for z in [0.0, height] {
            mesh.vertices.extend(ring(0.0, outer, z));
            mesh.vertices.extend(ring(inset, outer - inset, z));
        }
        for k in 0..4u32 {
            let n = (k + 1) % 4;
            for base in [0, 4] {
                // Side walls: outer (base 0) and hole (base 4).
                mesh.triangles.push([base + k, base + n, base + n + 8]);
                mesh.triangles.push([base + k, base + n + 8, base + k + 8]);
            }
            for level in [0, 8] {
                // Bottom and top rings between outer and hole contour.
                mesh.triangles.push([level + k, level + n, level + n + 4]);
                mesh.triangles
                    .push([level + k, level + n + 4, level + k + 4]);
            }
        }
        mesh
    }

    #[test]
    fn the_first_layer_may_print_wider_lines() {
        let mesh = Mesh::cuboid(20.0, 20.0, 2.0);
        let settings = Settings {
            first_layer_line_width: 0.6,
            ..Settings::default()
        };
        let toolpaths = generate(&mesh, &settings).unwrap();
        let (first, second) = (&toolpaths.layers[0], &toolpaths.layers[1]);
        assert!(first.paths.iter().all(|p| p.width == Some(0.6)));
        assert!(second.paths.iter().all(|p| p.width.is_none()));
        // The outer wall keeps its outside on the outline: its middle lies
        // half the wider line inside.
        let lowest_x = |layer: &Layer| {
            layer
                .paths
                .iter()
                .filter(|p| p.kind == PathKind::OuterWall)
                .flat_map(|p| p.points.iter())
                .map(|p| p[0])
                .fold(f64::INFINITY, f64::min)
        };
        let edge = lowest_x(second) - 0.5 * settings.line_width;
        assert!((lowest_x(first) - 0.3 - edge).abs() < 0.01);
        // Fewer, wider lines of infill cover the same area.
        let plain = generate(&mesh, &Settings::default()).unwrap();
        let length = |layer: &Layer| extruded_length(layer, PathKind::BottomSurface);
        let ratio = length(first) / length(&plain.layers[0]);
        assert!((ratio - 0.45 / 0.6).abs() < 0.05, "{ratio}");
        // On a raft its lowest layer is the wider one.
        let rafted = Settings {
            raft_layers: 2,
            ..settings.clone()
        };
        let toolpaths = generate(&mesh, &rafted).unwrap();
        assert!(
            toolpaths.layers[0]
                .paths
                .iter()
                .all(|p| p.width == Some(0.6))
        );
        assert!(toolpaths.layers[2].paths.iter().all(|p| p.width.is_none()));
    }

    #[test]
    fn line_types_may_have_widths_of_their_own() {
        let mesh = Mesh::cuboid(20.0, 20.0, 3.0);
        let settings = Settings {
            outer_wall_line_width: 0.5,
            inner_wall_line_width: 0.4,
            sparse_infill_line_width: 0.6,
            solid_infill_line_width: 0.55,
            top_surface_line_width: 0.42,
            first_layer_line_width: 0.6,
            ..Settings::default()
        };
        let toolpaths = generate(&mesh, &settings).unwrap();
        let widths = |layer: &Layer, kind: PathKind| -> Vec<Option<f64>> {
            let mut found: Vec<Option<f64>> = layer
                .paths
                .iter()
                .filter(|p| p.kind == kind)
                .map(|p| p.width)
                .collect();
            found.dedup();
            found
        };
        let last = toolpaths.layers.len() - 1;
        let (first, middle, top) = (
            &toolpaths.layers[0],
            &toolpaths.layers[last / 2],
            &toolpaths.layers[last],
        );
        // The first layer keeps its own width for everything.
        assert!(first.paths.iter().all(|p| p.width == Some(0.6)));
        assert_eq!(widths(middle, PathKind::OuterWall), [Some(0.5)]);
        assert_eq!(widths(middle, PathKind::InnerWall), [Some(0.4)]);
        assert_eq!(widths(middle, PathKind::SparseInfill), [Some(0.6)]);
        assert_eq!(
            widths(&toolpaths.layers[1], PathKind::SolidInfill),
            [Some(0.55)]
        );
        assert_eq!(widths(top, PathKind::TopSurface), [Some(0.42)]);
        // Each wall lies its own width further in: the outer one half its
        // width inside the outline, the next one its width and half the
        // inner width.
        let lowest_x = |layer: &Layer, kind: PathKind| {
            layer
                .paths
                .iter()
                .filter(|p| p.kind == kind)
                .flat_map(|p| p.points.iter())
                .map(|p| p[0])
                .fold(f64::INFINITY, f64::min)
        };
        let plain = generate(&mesh, &Settings::default()).unwrap();
        let outline = lowest_x(&plain.layers[last / 2], PathKind::OuterWall) - 0.225;
        assert!((lowest_x(middle, PathKind::OuterWall) - outline - 0.25).abs() < 0.01);
        assert!((lowest_x(middle, PathKind::InnerWall) - outline - 0.7).abs() < 0.01);
        // Wider sparse lines lie further apart at the same density.
        let length = |layer: &Layer| extruded_length(layer, PathKind::SparseInfill);
        let ratio = length(middle) / length(&plain.layers[last / 2]);
        assert!((ratio - 0.45 / 0.6).abs() < 0.1, "{ratio}");
    }

    #[test]
    fn top_surfaces_may_get_only_the_outer_wall() {
        // A plate with a column on it: the plate's top surface around the
        // column and the column's top get only the outer wall.
        let mut mesh = Mesh::cuboid(20.0, 20.0, 2.0);
        let mut column = Mesh::cuboid(6.0, 6.0, 2.0);
        column.translate([7.0, 7.0, 2.0]);
        mesh.merge(&column);
        let settings = Settings {
            wall_loops: 3,
            only_one_wall_top: true,
            ..Settings::default()
        };
        let toolpaths = generate(&mesh, &settings).unwrap();
        let plain = generate(
            &mesh,
            &Settings {
                only_one_wall_top: false,
                ..settings.clone()
            },
        )
        .unwrap();
        let count =
            |layer: &Layer, kind: PathKind| layer.paths.iter().filter(|p| p.kind == kind).count();
        let plate_top = toolpaths.layers.iter().rposition(|l| l.z < 2.001).unwrap();
        let last = toolpaths.layers.len() - 1;
        for index in [plate_top, last] {
            let layer = &toolpaths.layers[index];
            assert_eq!(count(layer, PathKind::InnerWall), 0, "layer {index}");
            assert_eq!(count(layer, PathKind::OuterWall), 1, "layer {index}");
            assert!(count(layer, PathKind::TopSurface) > 0, "layer {index}");
            assert!(count(&plain.layers[index], PathKind::InnerWall) > 0);
            // The top surface reaches out to the outer wall.
            let lowest_x = |layer: &Layer| {
                layer
                    .paths
                    .iter()
                    .filter(|p| p.kind == PathKind::TopSurface)
                    .flat_map(|p| p.points.iter())
                    .map(|p| p[0])
                    .fold(f64::INFINITY, f64::min)
            };
            let moved = lowest_x(&plain.layers[index]) - lowest_x(layer);
            assert!((moved - 2.0 * settings.line_width).abs() < 0.1, "{moved}");
        }
        // Below the top surfaces the walls stay.
        for index in [plate_top - 1, last - 1] {
            assert_eq!(
                count(&toolpaths.layers[index], PathKind::InnerWall),
                count(&plain.layers[index], PathKind::InnerWall)
            );
            assert_eq!(toolpaths.layers[index].paths, plain.layers[index].paths);
        }
        // The plate's top surface round the column is 7 mm wide, with room
        // for a circle of about 8.2 mm in its corners: with a minimum of 9 mm
        // it keeps its walls, the column's top 6 mm across as well.
        let wide = generate(
            &mesh,
            &Settings {
                min_width_top_surface: 9.0,
                ..settings.clone()
            },
        )
        .unwrap();
        for index in [plate_top, last] {
            assert_eq!(wide.layers[index].paths, plain.layers[index].paths);
        }
    }

    #[test]
    fn inner_walls_cut_back_for_a_top_surface_turn_into_each_other() {
        // A plate with a wall along its back edge: on the plate's top layer
        // the two inner walls end at the front of the wall, where each
        // turns into the other.
        let mut mesh = Mesh::cuboid(20.0, 20.0, 2.0);
        let mut back = Mesh::cuboid(20.0, 6.0, 2.0);
        back.translate([0.0, 14.0, 2.0]);
        mesh.merge(&back);
        let settings = Settings {
            wall_loops: 3,
            only_one_wall_top: true,
            ..Settings::default()
        };
        let toolpaths = generate(&mesh, &settings).unwrap();
        let plate_top = toolpaths.layers.iter().rposition(|l| l.z < 2.001).unwrap();
        let layer = &toolpaths.layers[plate_top];
        let inner: Vec<&Path> = layer
            .paths
            .iter()
            .filter(|p| p.kind == PathKind::InnerWall)
            .collect();
        assert_eq!(inner.len(), 1, "{inner:?}");
        let line = inner[0];
        assert!(!line.closed);
        // Both of its ends and the turn lie at the front of the wall.
        let (first, last) = (line.points[0], line.points[line.points.len() - 1]);
        // Where the plate's outline is, wherever it was placed on the bed.
        let near = layer
            .paths
            .iter()
            .filter(|p| p.kind == PathKind::OuterWall)
            .flat_map(|p| p.points.iter().map(|q| q[1]))
            .fold(f64::INFINITY, f64::min);
        let front = near - 0.5 * settings.line_width + 14.0;
        for p in [first, last] {
            assert!((p[1] - front).abs() < 1e-6, "{p:?} {front}");
        }
        let turns = line
            .points
            .windows(2)
            .filter(|w| (w[0][1] - front).abs() < 1e-6 && (w[1][1] - front).abs() < 1e-6)
            .map(|w| distance(w[0], w[1]))
            .collect::<Vec<f64>>();
        assert_eq!(turns.len(), 1, "{turns:?}");
        assert!((turns[0] - settings.line_width).abs() < 1e-6, "{turns:?}");
        // Without the top surface the walls are loops as before.
        let below = &toolpaths.layers[plate_top - 1];
        assert!(
            below
                .paths
                .iter()
                .filter(|p| p.kind == PathKind::InnerWall)
                .all(|p| p.closed)
        );
    }

    #[test]
    fn sparse_infill_may_be_combined_over_layers() {
        let mesh = Mesh::cuboid(20.0, 20.0, 6.0);
        let settings = Settings {
            infill_combination: true,
            ..Settings::default()
        };
        let toolpaths = generate(&mesh, &settings).unwrap();
        let plain = generate(&mesh, &Settings::default()).unwrap();
        // Volume of the sparse infill of a layer.
        let volume = |layer: &Layer| -> f64 {
            layer
                .paths
                .iter()
                .filter(|p| p.kind == PathKind::SparseInfill)
                .map(|p| p.length() * p.height.unwrap_or(layer.height))
                .sum()
        };
        let sparse_layers: Vec<usize> = (0..plain.layers.len())
            .filter(|&i| volume(&plain.layers[i]) > 0.0)
            .collect();
        assert!(sparse_layers.len() > 10);
        let (mut printing, mut skipping) = (0usize, 0usize);
        for &i in &sparse_layers {
            let layer = &toolpaths.layers[i];
            let sparse: Vec<&Path> = layer
                .paths
                .iter()
                .filter(|p| p.kind == PathKind::SparseInfill)
                .collect();
            if sparse.is_empty() {
                skipping += 1;
            } else if sparse.iter().all(|p| p.height.is_some()) {
                // Two layers of 0.2 mm combined, as thick as the nozzle;
                // the layer below leaves its sparse infill to this one.
                assert!(sparse.iter().all(|p| p.height == Some(0.4)), "layer {i}");
                assert!(
                    toolpaths.layers[i - 1]
                        .paths
                        .iter()
                        .all(|p| p.kind != PathKind::SparseInfill),
                    "layer {i}"
                );
                printing += 1;
            } else {
                // A layer whose partner is solid prints its own.
                assert!(sparse.iter().all(|p| p.height.is_none()), "layer {i}");
            }
            // The other line types keep every layer.
            let others = |layer: &Layer| {
                layer
                    .paths
                    .iter()
                    .filter(|p| p.kind != PathKind::SparseInfill)
                    .cloned()
                    .collect::<Vec<Path>>()
            };
            assert_eq!(others(layer).len(), others(&plain.layers[i]).len());
        }
        assert!(printing > 4 && skipping.abs_diff(printing) <= 1);
        // About the same material in all.
        let total = |t: &Toolpaths| t.layers.iter().map(volume).sum::<f64>();
        let ratio = total(&toolpaths) / total(&plain);
        assert!((ratio - 1.0).abs() < 0.15, "{ratio}");
    }

    #[test]
    fn xy_compensation_moves_outlines_and_holes() {
        // Width of the outer walls of a middle layer, largest first.
        let widths = |settings: &Settings| -> Vec<f64> {
            let toolpaths = generate(&frame(30.0, 10.0, 4.0), settings).unwrap();
            let mut widths: Vec<f64> = toolpaths.layers[10]
                .paths
                .iter()
                .filter(|p| p.kind == PathKind::OuterWall)
                .map(|p| {
                    let xs = p.points.iter().map(|q| q[0]);
                    xs.clone().fold(f64::MIN, f64::max) - xs.fold(f64::MAX, f64::min)
                })
                .collect();
            widths.sort_by(|a, b| b.total_cmp(a));
            widths
        };
        let plain = widths(&Settings::default());
        let moved = widths(&Settings {
            xy_contour_compensation: -0.1,
            xy_hole_compensation: 0.2,
            ..Settings::default()
        });
        assert_eq!(plain.len(), 2);
        assert_eq!(moved.len(), 2);
        // 0.1 mm smaller on every side outside, 0.2 mm larger in the hole.
        assert!(
            (moved[0] - plain[0] + 0.2).abs() < 0.02,
            "{plain:?} {moved:?}"
        );
        assert!(
            (moved[1] - plain[1] - 0.4).abs() < 0.02,
            "{plain:?} {moved:?}"
        );
        // A hole shrunk by more than half its width closes.
        let closed = widths(&Settings {
            xy_hole_compensation: -5.5,
            ..Settings::default()
        });
        assert_eq!(closed.len(), 1);
    }

    #[test]
    fn holes_get_their_own_walls() {
        let settings = Settings::default();
        let toolpaths = generate(&frame(30.0, 10.0, 4.0), &settings).unwrap();
        assert_eq!(toolpaths.layers.len(), 20);
        let layer = &toolpaths.layers[10];
        let outer: Vec<&Path> = layer
            .paths
            .iter()
            .filter(|p| p.kind == PathKind::OuterWall)
            .collect();
        assert_eq!(outer.len(), 2);
        // Outside: 30 mm square moved in by half a line width. Hole: 10 mm
        // square moved out by half a line width, with rounded corners.
        let w = settings.line_width;
        let expected = 4.0 * (30.0 - w) + 4.0 * 10.0 + std::f64::consts::PI * w;
        let length = extruded_length(layer, PathKind::OuterWall);
        assert!((length - expected).abs() < 0.2, "{length} vs {expected}");
        // No infill line may cross the hole.
        for path in layer
            .paths
            .iter()
            .filter(|p| p.kind == PathKind::SparseInfill)
        {
            for pair in path.points.windows(2) {
                let mid = [
                    (pair[0][0] + pair[1][0]) / 2.0,
                    (pair[0][1] + pair[1][1]) / 2.0,
                ];
                let in_hole = (mid[0] - 110.0).abs() < 5.0 && (mid[1] - 110.0).abs() < 5.0;
                assert!(!in_hole, "infill crosses the hole at {mid:?}");
            }
        }
    }

    /// Where the outer and inner walls of `mesh` start on every layer.
    fn wall_starts(mesh: &Mesh, settings: &Settings) -> Vec<(PathKind, Point)> {
        let toolpaths = generate(mesh, settings).unwrap();
        toolpaths
            .layers
            .iter()
            .flat_map(|layer| &layer.paths)
            .filter(|path| matches!(path.kind, PathKind::OuterWall | PathKind::InnerWall))
            .map(|path| (path.kind, path.points[0]))
            .collect()
    }

    #[test]
    fn painted_seams_go_where_painted() {
        // A cube from 100 to 120 on the bed; triangles 4 and 5 are its front
        // face (Y 100), 8 and 9 its rear face (Y 120).
        let mut settings = Settings::default();
        settings.skirt_loops = 0;
        let plain = Mesh::cuboid(20.0, 20.0, 4.0);
        let rear = wall_starts(&plain, &settings);
        assert!(rear.iter().all(|(_, p)| p[1] > 118.0), "{rear:?}");

        // Painted to take the seam at the front: every wall starts there.
        let mut front = plain.clone();
        front.set_seam(4, SeamPaint::Enforce);
        front.set_seam(5, SeamPaint::Enforce);
        for seam in [
            SeamPosition::Rear,
            SeamPosition::Corner,
            SeamPosition::Nearest,
            SeamPosition::Random,
        ] {
            settings.seam_position = seam;
            let starts = wall_starts(&front, &settings);
            assert_eq!(starts.len(), rear.len());
            assert!(
                starts.iter().all(|(_, p)| p[1] < 102.0),
                "{seam:?}: {starts:?}"
            );
        }

        // Painted to keep it off the rear: the walls start at the front.
        settings.seam_position = SeamPosition::Rear;
        let mut blocked = plain.clone();
        blocked.set_seam(8, SeamPaint::Block);
        blocked.set_seam(9, SeamPaint::Block);
        let starts = wall_starts(&blocked, &settings);
        assert!(starts.iter().all(|(_, p)| p[1] < 102.0), "{starts:?}");
        // Painted to take it on the right side and keep it off the rear:
        // the walls start on the right side, short of the rear corner.
        let mut both = blocked.clone();
        both.set_seam(6, SeamPaint::Enforce);
        both.set_seam(7, SeamPaint::Enforce);
        let starts = wall_starts(&both, &settings);
        assert!(
            starts.iter().all(|(_, p)| p[0] > 118.5 && p[1] < 119.5),
            "{starts:?}"
        );
    }

    #[test]
    fn seam_points_set_the_seam_by_hand() {
        let mut settings = Settings::default();
        settings.skirt_loops = 0;
        let cube = Mesh::cuboid(20.0, 20.0, 4.0);
        let plain = wall_starts(&cube, &settings);
        // The middle of the right side, where the loops have no point.
        settings.seam_points = "121,110; 0,0".into();
        settings.validate().unwrap();
        let starts = wall_starts(&cube, &settings);
        assert_eq!(starts.len(), plain.len());
        for (kind, p) in &starts {
            assert!((p[1] - 110.0).abs() < 1e-6, "{kind:?} {p:?}");
            if *kind == PathKind::OuterWall {
                assert!((p[0] - 119.775).abs() < 0.01, "{p:?}");
            }
        }
        // The point added for the seam is the only new one.
        let toolpaths = generate(&cube, &settings).unwrap();
        let count = |t: &Toolpaths| -> usize {
            t.layers
                .iter()
                .flat_map(|l| &l.paths)
                .filter(|p| p.kind == PathKind::OuterWall)
                .map(|p| p.points.len())
                .sum()
        };
        let before = generate(
            &cube,
            &Settings {
                seam_points: String::new(),
                ..settings.clone()
            },
        )
        .unwrap();
        assert_eq!(count(&toolpaths), count(&before) + plain.len() / 2);
        // Painting to take the seam wins over the points.
        let mut front = cube.clone();
        front.set_seam(4, SeamPaint::Enforce);
        front.set_seam(5, SeamPaint::Enforce);
        assert!(
            wall_starts(&front, &settings)
                .iter()
                .all(|(_, p)| p[1] < 102.0)
        );

        for bad in ["110", "1,2,3", "a,b", "1,2;", "20000,1"] {
            settings.seam_points = bad.into();
            assert!(settings.validate().is_err(), "{bad}");
        }
    }

    #[test]
    fn sloping_walls_can_keep_the_shell_thick() {
        // A cone: every layer is a little smaller than the one below.
        let mesh = slicer_core::primitives::cone(15.0, 20.0, 64);
        let solid = |ensure: bool| -> f64 {
            let settings = Settings {
                ensure_vertical_shell_thickness: ensure,
                ..Settings::default()
            };
            let toolpaths = generate(&mesh, &settings).unwrap();
            extruded_length(&toolpaths.layers[30], PathKind::SolidInfill)
        };
        // A steep slope: the layers above lie within the walls' thickness,
        // but not inside their inner edge.
        let (plain, ensured) = (solid(false), solid(true));
        assert!(ensured > plain + 20.0, "{plain} {ensured}");
    }

    #[test]
    fn every_other_layer_can_have_an_extra_wall() {
        let loops = |extra: bool| -> Vec<usize> {
            let settings = Settings {
                alternate_extra_wall: extra,
                ..Settings::default()
            };
            let toolpaths = generate(&Mesh::cuboid(20.0, 20.0, 5.0), &settings).unwrap();
            (toolpaths.layers[4..8].iter())
                .map(|layer| {
                    (layer.paths.iter())
                        .filter(|p| {
                            p.closed && matches!(p.kind, PathKind::OuterWall | PathKind::InnerWall)
                        })
                        .count()
                })
                .collect()
        };
        let walls = Settings::default().wall_loops as usize;
        assert_eq!(loops(false), [walls; 4]);
        assert_eq!(loops(true), [walls, walls + 1, walls, walls + 1]);
    }

    #[test]
    fn inner_seams_can_be_staggered() {
        let starts = |staggered: bool| -> Vec<Point> {
            let settings = Settings {
                wall_loops: 3,
                staggered_inner_seams: staggered,
                ..Settings::default()
            };
            let toolpaths = generate(&Mesh::cuboid(20.0, 20.0, 3.0), &settings).unwrap();
            (toolpaths.layers[5].paths.iter())
                .filter(|p| p.kind == PathKind::InnerWall && p.closed)
                .map(|p| p.points[0])
                .collect()
        };
        let (plain, staggered) = (starts(false), starts(true));
        assert_eq!(plain.len(), 2);
        let mut moved: Vec<f64> = (plain.iter().zip(&staggered))
            .map(|(&a, &b)| distance(a, b))
            .collect();
        moved.sort_by(f64::total_cmp);
        let width = Settings::default().line_width;
        assert!((moved[0] - width).abs() < 0.05, "{moved:?}");
        assert!((moved[1] - 2.0 * width).abs() < 0.1, "{moved:?}");
        // Back along the loop: the start moves, the loop stays the same.
        let mut square = vec![[0.0, 0.0], [10.0, 0.0], [10.0, 10.0], [0.0, 10.0]];
        start_back(&mut square, 3.0);
        assert_eq!(square[0], [0.0, 3.0]);
        assert_eq!(square.len(), 5);
        assert_eq!(square[1], [0.0, 0.0]);
        start_back(&mut square, 3.0);
        assert_eq!(square[0], [0.0, 6.0]);
    }

    #[test]
    fn seams_keep_off_overhangs() {
        // A block on a narrower one, hanging out 10 mm at the rear.
        let mut mesh = Mesh::cuboid(20.0, 10.0, 10.0);
        let mut top = Mesh::cuboid(20.0, 20.0, 5.0);
        top.translate([0.0, 0.0, 10.0]);
        mesh.merge(&top);
        let settings = Settings::default();
        let toolpaths = generate(&mesh, &settings).unwrap();
        let start = |z: f64| -> (Point, f64) {
            let layer = (toolpaths.layers.iter()).find(|l| l.z > z).unwrap();
            let outer = (layer.paths.iter())
                .find(|p| p.kind == PathKind::OuterWall && p.closed)
                .unwrap();
            let front = outer.points.iter().map(|p| p[1]).fold(f64::MAX, f64::min);
            (outer.points[0], front)
        };
        // Right above the step the rear hangs: the seam goes to the front.
        let (seam, front) = start(10.1);
        assert!(seam[1] < front + 10.0, "{seam:?} {front}");
        // Further up the rear stands on the layer below again.
        let (seam, front) = start(12.0);
        assert!(seam[1] > front + 19.0, "{seam:?} {front}");
    }

    #[test]
    fn seams_line_up_at_the_rear() {
        // A cylinder off the bed centre, so "nearest" would wander.
        let mesh = slicer_core::primitives::cylinder(10.0, 4.0, 64);
        let starts = |seam| {
            let mut settings = Settings::default();
            settings.seam_position = seam;
            let toolpaths = generate(&mesh, &settings).unwrap();
            toolpaths
                .layers
                .iter()
                .flat_map(|layer| &layer.paths)
                .filter(|path| path.kind == PathKind::OuterWall)
                .map(|path| path.points[0])
                .collect::<Vec<Point>>()
        };
        let rear = starts(SeamPosition::Rear);
        assert_eq!(rear.len(), 20);
        // Every outer wall starts at the same point, the rearmost one.
        assert!(
            rear.iter().all(|p| distance(*p, rear[1]) < 0.05),
            "{rear:?}"
        );
        assert!(
            (rear[0][1] - (110.0 + 10.0 - 0.225)).abs() < 0.01,
            "{:?}",
            rear[0]
        );
        let nearest = starts(SeamPosition::Nearest);
        assert!(nearest.iter().any(|p| distance(*p, nearest[0]) > 1.0));

        // On a straight rear edge the seam is at its left end on every layer.
        let mut settings = Settings::default();
        settings.skirt_loops = 0;
        let mut cube = Mesh::cuboid(20.0, 20.0, 4.0);
        cube.rotate_z(0.3);
        cube.rotate_z(-0.3);
        let toolpaths = generate(&cube, &settings).unwrap();
        let starts: Vec<Point> = toolpaths
            .layers
            .iter()
            .flat_map(|layer| &layer.paths)
            .filter(|path| path.kind == PathKind::OuterWall)
            .map(|path| path.points[0])
            .collect();
        assert!(
            starts.iter().all(|p| distance(*p, starts[0]) < 0.01),
            "{starts:?}"
        );
        assert!(
            starts[0][0] < 105.0 && starts[0][1] > 115.0,
            "{:?}",
            starts[0]
        );
    }

    #[test]
    fn infill_follows_the_chosen_angle() {
        let mut settings = Settings::default();
        settings.infill_pattern = InfillPattern::Rectilinear;
        settings.infill_angle = 30.0;
        let toolpaths = generate(&Mesh::cuboid(30.0, 30.0, 6.0), &settings).unwrap();
        // Layer 10 runs at 30 degrees, layer 11 across it.
        for (layer, along) in [(10, [0.75_f64.sqrt(), 0.5]), (11, [-0.5, 0.75_f64.sqrt()])] {
            let mut long = 0;
            for path in &toolpaths.layers[layer].paths {
                if path.kind != PathKind::SparseInfill {
                    continue;
                }
                for pair in path.points.windows(2) {
                    let (dx, dy) = (pair[1][0] - pair[0][0], pair[1][1] - pair[0][1]);
                    // Longer than the connections along the boundary, which
                    // are at most two spacings (6 mm).
                    if distance(pair[0], pair[1]) > 6.5 {
                        long += 1;
                        assert!((dx * along[1] - dy * along[0]).abs() < 1e-6, "{dx} {dy}");
                    }
                }
            }
            assert!(long > 3, "{long}");
        }
    }

    #[test]
    fn rectilinear_lines_are_connected_along_the_boundary() {
        let mut settings = Settings::default();
        settings.infill_pattern = InfillPattern::Rectilinear;
        let toolpaths = generate(&Mesh::cuboid(30.0, 30.0, 6.0), &settings).unwrap();
        // The sparse area is a square around the centre of the bed.
        let walls = f64::from(settings.wall_loops);
        let inset = (walls + 0.5 - settings.infill_overlap / 100.0) * settings.line_width;
        let (centre, half) = (
            [settings.bed_size_x / 2.0, settings.bed_size_y / 2.0],
            15.0 - inset,
        );
        let edge = |p: Point, axis: usize| ((p[axis] - centre[axis]).abs() - half).abs() < 1e-6;
        let (mut paths, mut lines, mut connections) = (0, 0, 0);
        // Between the solid layers at the bottom and the top.
        for layer in &toolpaths.layers[8..20] {
            for path in layer
                .paths
                .iter()
                .filter(|p| p.kind == PathKind::SparseInfill)
            {
                paths += 1;
                for w in path.points.windows(2) {
                    let mid = [(w[0][0] + w[1][0]) / 2.0, (w[0][1] + w[1][1]) / 2.0];
                    for p in [w[0], mid, w[1]] {
                        let off = (p[0] - centre[0]).abs().max((p[1] - centre[1]).abs());
                        assert!(off <= half + 1e-6, "{p:?} is outside the sparse area");
                    }
                    // A line runs from one side to another; a connection
                    // along one side.
                    if (0..2).any(|axis| edge(w[0], axis) && edge(w[1], axis) && edge(mid, axis)) {
                        connections += 1;
                    } else {
                        lines += 1;
                    }
                }
            }
        }
        // Without connections every line is a path of its own, and the
        // nozzle travels to each.
        assert!(lines > 100, "{lines}");
        assert!(paths <= 12 * 2, "{paths} paths for {lines} lines");
        assert!(connections >= lines - paths, "{connections}");

        // Switched off, every line is a path of its own.
        settings.infill_connect = false;
        let toolpaths = generate(&Mesh::cuboid(30.0, 30.0, 6.0), &settings).unwrap();
        let sparse: Vec<_> = toolpaths.layers[8..20]
            .iter()
            .flat_map(|layer| &layer.paths)
            .filter(|p| p.kind == PathKind::SparseInfill)
            .collect();
        assert!(sparse.len() > 100, "{}", sparse.len());
        assert!(sparse.iter().all(|p| p.points.len() == 2));
    }

    const PATTERNS: [InfillPattern; 12] = [
        InfillPattern::Honeycomb3d,
        InfillPattern::HilbertCurve,
        InfillPattern::TriHexagon,
        InfillPattern::Rectilinear,
        InfillPattern::AlignedRectilinear,
        InfillPattern::CrossHatch,
        InfillPattern::Grid,
        InfillPattern::Triangles,
        InfillPattern::Gyroid,
        InfillPattern::Honeycomb,
        InfillPattern::Cubic,
        InfillPattern::Concentric,
    ];

    #[test]
    fn aligned_and_cross_hatched_lines() {
        // The direction of the longest sparse line on every middle layer of
        // a 30 mm cube: along X or along Y.
        let directions = |pattern: InfillPattern| -> Vec<bool> {
            let settings = Settings {
                infill_pattern: pattern,
                infill_density: 20.0,
                infill_angle: 0.0,
                ..Settings::default()
            };
            let toolpaths = generate(&Mesh::cuboid(30.0, 30.0, 30.0), &settings).unwrap();
            (toolpaths.layers[10..140].iter())
                .map(|layer| {
                    let segments = (layer.paths.iter())
                        .filter(|p| p.kind == PathKind::SparseInfill)
                        .flat_map(|p| p.points.windows(2));
                    let longest = segments
                        .max_by(|a, b| distance(a[0], a[1]).total_cmp(&distance(b[0], b[1])))
                        .unwrap();
                    (longest[1][0] - longest[0][0]).abs() > (longest[1][1] - longest[0][1]).abs()
                })
                .collect()
        };
        let aligned = directions(InfillPattern::AlignedRectilinear);
        assert!(aligned.iter().all(|&d| d == aligned[0]));
        // At 20 % lines 2.25 mm apart: blocks of about 11 layers.
        let hatched = directions(InfillPattern::CrossHatch);
        let turns = hatched.windows(2).filter(|w| w[0] != w[1]).count();
        assert!((10..=13).contains(&turns), "{turns}");
        let rectilinear = directions(InfillPattern::Rectilinear);
        assert!(rectilinear.windows(2).all(|w| w[0] != w[1]));
    }

    #[test]
    fn sparse_patterns_use_as_much_material_as_grid() {
        let mesh = Mesh::cuboid(30.0, 30.0, 30.0);
        let lengths: Vec<f64> = PATTERNS
            .iter()
            .map(|&pattern| {
                let mut settings = Settings::default();
                settings.infill_density = 20.0;
                settings.infill_pattern = pattern;
                let toolpaths = generate(&mesh, &settings).unwrap();
                toolpaths
                    .layers
                    .iter()
                    .map(|layer| extruded_length(layer, PathKind::SparseInfill))
                    .sum()
            })
            .collect();
        let grid = lengths[6];
        assert!(grid > 1000.0, "{grid}");
        for (pattern, length) in PATTERNS.iter().zip(&lengths) {
            // Rectilinear lines are as long as the others; the connections
            // along the boundary come on top (about half the boundary of
            // every layer, a sixth more on this cube).
            let ratio = length / grid;
            let connected = [
                InfillPattern::Rectilinear,
                InfillPattern::AlignedRectilinear,
                InfillPattern::CrossHatch,
            ];
            let ratio = if connected.contains(pattern) {
                ratio - 0.15
            } else {
                ratio
            };
            assert!(
                (ratio - 1.0).abs() < 0.15,
                "{pattern:?}: {length} vs {grid}"
            );
        }
    }

    #[test]
    fn sparse_patterns_stay_inside_and_repeat() {
        let mesh = frame(30.0, 10.0, 4.0);
        for pattern in PATTERNS {
            let mut settings = Settings::default();
            settings.infill_pattern = pattern;
            let toolpaths = generate(&mesh, &settings).unwrap();
            assert_eq!(toolpaths, generate(&mesh, &settings).unwrap());
            // The sparse area: the frame (95 to 125 mm, hole 105 to 115 mm)
            // moved inwards by the walls; around the hole the corners are
            // round. Offsets approximate arcs by chords.
            let walls = f64::from(settings.wall_loops);
            let inset = (walls + 0.5 - settings.infill_overlap / 100.0) * settings.line_width;
            let tolerance = 0.005;
            let inside = |p: Point| {
                let outer = (p[0] - 110.0).abs().max((p[1] - 110.0).abs());
                let gap = |v: f64| ((v - 110.0).abs() - 5.0).max(0.0);
                outer <= 15.0 - inset + tolerance
                    && distance([gap(p[0]), gap(p[1])], [0.0, 0.0]) >= inset - tolerance
            };
            let sparse: Vec<&Path> = toolpaths
                .layers
                .iter()
                .flat_map(|layer| &layer.paths)
                .filter(|path| path.kind == PathKind::SparseInfill)
                .collect();
            assert!(sparse.len() > 20, "{pattern:?}");
            for path in sparse {
                for pair in path.points.windows(2) {
                    let mid = [
                        (pair[0][0] + pair[1][0]) / 2.0,
                        (pair[0][1] + pair[1][1]) / 2.0,
                    ];
                    for p in [pair[0], mid, pair[1]] {
                        assert!(inside(p), "{pattern:?} leaves the sparse area at {p:?}");
                    }
                }
            }
        }
    }

    #[test]
    fn triangles_meet_in_points_and_gyroid_turns_with_height() {
        let mut settings = Settings::default();
        settings.skirt_loops = 0;
        settings.infill_pattern = InfillPattern::Triangles;
        let mesh = Mesh::cuboid(30.0, 30.0, 6.0);
        let toolpaths = generate(&mesh, &settings).unwrap();
        let sparse = |layer: &Layer| -> Vec<Vec<Point>> {
            layer
                .paths
                .iter()
                .filter(|p| p.kind == PathKind::SparseInfill)
                .map(|p| p.points.clone())
                .collect()
        };
        // Every layer alike.
        assert_eq!(sparse(&toolpaths.layers[10]), sparse(&toolpaths.layers[11]));
        // Lines of the first and the last direction cross on a line of the
        // middle one: the crossing of two lines through the centre region
        // lies on a third.
        let lines: Vec<[Point; 2]> = sparse(&toolpaths.layers[10])
            .iter()
            .flat_map(|points| points.windows(2).map(|w| [w[0], w[1]]))
            .filter(|s| distance(s[0], s[1]) > 5.0)
            .collect();
        let angle = |s: &[Point; 2]| {
            let deg = (s[1][1] - s[0][1]).atan2(s[1][0] - s[0][0]).to_degrees();
            deg.rem_euclid(180.0)
        };
        let family = |deg: f64| lines.iter().filter(move |s| (angle(s) - deg).abs() < 0.01);
        let crossing = |a: &[Point; 2], b: &[Point; 2]| -> Option<Point> {
            let (d1, d2) = (
                [a[1][0] - a[0][0], a[1][1] - a[0][1]],
                [b[1][0] - b[0][0], b[1][1] - b[0][1]],
            );
            let den = d1[0] * d2[1] - d1[1] * d2[0];
            let t = ((b[0][0] - a[0][0]) * d2[1] - (b[0][1] - a[0][1]) * d2[0]) / den;
            let u = ((b[0][0] - a[0][0]) * d1[1] - (b[0][1] - a[0][1]) * d1[0]) / den;
            ((0.0..=1.0).contains(&t) && (0.0..=1.0).contains(&u))
                .then(|| [a[0][0] + t * d1[0], a[0][1] + t * d1[1]])
        };
        let near_line = |p: Point, s: &[Point; 2]| {
            let d = [s[1][0] - s[0][0], s[1][1] - s[0][1]];
            ((p[0] - s[0][0]) * d[1] - (p[1] - s[0][1]) * d[0]).abs() / distance(s[0], s[1])
        };
        let mut checked = 0;
        for a in family(45.0) {
            for b in family(165.0) {
                if let Some(p) = crossing(a, b) {
                    let off = family(105.0)
                        .map(|m| near_line(p, m))
                        .fold(f64::MAX, f64::min);
                    assert!(off < 1e-6, "{p:?} is {off} mm off the middle lines");
                    checked += 1;
                }
            }
        }
        assert!(checked >= 4, "{checked}");

        // Tri-hexagon: the same directions, but no crossing of the first and
        // the last lies on a middle line.
        settings.infill_pattern = InfillPattern::TriHexagon;
        let toolpaths = generate(&mesh, &settings).unwrap();
        assert_eq!(sparse(&toolpaths.layers[10]), sparse(&toolpaths.layers[11]));
        let lines: Vec<[Point; 2]> = sparse(&toolpaths.layers[10])
            .iter()
            .flat_map(|points| points.windows(2).map(|w| [w[0], w[1]]))
            .filter(|s| distance(s[0], s[1]) > 5.0)
            .collect();
        let family = |deg: f64| lines.iter().filter(move |s| (angle(s) - deg).abs() < 0.01);
        let mut checked = 0;
        for a in family(45.0) {
            for b in family(165.0) {
                if let Some(p) = crossing(a, b) {
                    let off = family(105.0)
                        .map(|m| near_line(p, m))
                        .fold(f64::MAX, f64::min);
                    assert!(off > 0.5, "{p:?} lies on a middle line");
                    checked += 1;
                }
            }
        }
        assert!(checked >= 4, "{checked}");

        settings.infill_pattern = InfillPattern::Gyroid;
        let toolpaths = generate(&mesh, &settings).unwrap();
        assert_ne!(sparse(&toolpaths.layers[10]), sparse(&toolpaths.layers[11]));
    }

    #[test]
    fn sparse_infill_grows_with_the_density() {
        let mesh = Mesh::cuboid(30.0, 30.0, 10.0);
        let length = |pattern, density| -> f64 {
            let mut settings = Settings::default();
            settings.infill_pattern = pattern;
            settings.infill_density = density;
            let toolpaths = generate(&mesh, &settings).unwrap();
            toolpaths
                .layers
                .iter()
                .map(|layer| extruded_length(layer, PathKind::SparseInfill))
                .sum()
        };
        for pattern in PATTERNS {
            let (thin, dense) = (length(pattern, 10.0), length(pattern, 30.0));
            let ratio = dense / thin;
            assert!(
                (ratio - 3.0).abs() < 0.45,
                "{pattern:?}: {thin} and {dense}"
            );
        }
    }

    #[test]
    fn cubic_moves_with_height_and_honeycomb_repeats() {
        let mut settings = Settings::default();
        settings.skirt_loops = 0;
        let mesh = Mesh::cuboid(30.0, 30.0, 6.0);
        let sparse = |toolpaths: &Toolpaths, index: usize| -> Vec<Vec<Point>> {
            toolpaths.layers[index]
                .paths
                .iter()
                .filter(|p| p.kind == PathKind::SparseInfill)
                .map(|p| p.points.clone())
                .collect()
        };
        settings.infill_pattern = InfillPattern::Honeycomb;
        let toolpaths = generate(&mesh, &settings).unwrap();
        assert_eq!(sparse(&toolpaths, 10), sparse(&toolpaths, 11));
        // The edges of the hexagons are one side long, those cut by the
        // boundary shorter.
        let spacing = settings.line_width / (settings.infill_density / 100.0);
        let side = 2.0 * spacing / 3.0_f64.sqrt();
        let edges: Vec<f64> = sparse(&toolpaths, 10)
            .iter()
            .flat_map(|line| line.windows(2).map(|w| distance(w[0], w[1])))
            .collect();
        assert!(edges.iter().all(|&e| e < side + 1e-3), "{edges:?}");
        let whole = edges.iter().filter(|&&e| (e - side).abs() < 1e-3).count();
        assert!(whole > edges.len() / 2, "{whole} of {}", edges.len());

        settings.infill_pattern = InfillPattern::Cubic;
        let toolpaths = generate(&mesh, &settings).unwrap();
        assert_ne!(sparse(&toolpaths, 10), sparse(&toolpaths, 11));
        // Three directions 60 degrees apart on every layer.
        let mut directions: Vec<i64> = sparse(&toolpaths, 10)
            .iter()
            .flat_map(|line| line.windows(2).map(|w| [w[0], w[1]]).collect::<Vec<_>>())
            .filter(|s| distance(s[0], s[1]) > 2.0)
            .map(|s| {
                let deg = (s[1][1] - s[0][1]).atan2(s[1][0] - s[0][0]).to_degrees();
                deg.rem_euclid(180.0).round() as i64 % 180
            })
            .collect();
        directions.sort_unstable();
        directions.dedup();
        assert_eq!(directions, [45, 105, 165]);
    }

    #[test]
    fn lightning_carries_only_the_roof() {
        let mut settings = Settings::default();
        settings.infill_pattern = InfillPattern::Lightning;
        let mesh = Mesh::cuboid(30.0, 30.0, 60.0);
        let toolpaths = generate(&mesh, &settings).unwrap();
        assert_eq!(toolpaths, generate(&mesh, &settings).unwrap());
        let sparse = |layer: &Layer| extruded_length(layer, PathKind::SparseInfill);
        // Right below the roof every point is carried: about as much as one
        // layer of rectilinear lines (the square is 27.8 mm wide inside).
        let roof = toolpaths.layers.len() - 1 - settings.top_layers as usize;
        let spacing = settings.line_width / (settings.infill_density / 100.0);
        let below_roof = sparse(&toolpaths.layers[roof - 1]);
        assert!(below_roof > 0.6 * 27.8 * 27.8 / spacing, "{below_roof}");
        // Further down the branches shrink towards the walls; the lower
        // half has no infill at all.
        assert!(sparse(&toolpaths.layers[roof - 30]) < 0.7 * below_roof);
        for layer in &toolpaths.layers {
            if layer.z < 30.0 {
                assert_eq!(sparse(layer), 0.0, "infill at z {}", layer.z);
            }
        }
        // Far less material than grid at the same density.
        let total = |toolpaths: &Toolpaths| -> f64 { toolpaths.layers.iter().map(sparse).sum() };
        let lightning = total(&toolpaths);
        settings.infill_pattern = InfillPattern::Grid;
        let grid = total(&generate(&mesh, &settings).unwrap());
        assert!(
            lightning > 0.0 && lightning < 0.25 * grid,
            "{lightning} vs {grid}"
        );
        // Every line lies in the fill area of the cube (95 to 125 mm,
        // moved inwards by the walls).
        let walls = f64::from(settings.wall_loops);
        let inset = (walls + 0.5 - settings.infill_overlap / 100.0) * settings.line_width;
        for path in toolpaths.layers.iter().flat_map(|layer| &layer.paths) {
            if path.kind != PathKind::SparseInfill {
                continue;
            }
            for p in &path.points {
                let outer = (p[0] - 110.0).abs().max((p[1] - 110.0).abs());
                assert!(outer <= 15.0 - inset + 1e-3, "{p:?} leaves the fill area");
            }
        }
    }

    /// The solid infill of the top layer of a frame with the given top
    /// surface pattern, the settings, and a test whether a point lies in
    /// the fill area.
    fn top_surface(pattern: SurfacePattern) -> (Vec<Path>, Settings, impl Fn(Point) -> bool) {
        let mut settings = Settings::default();
        settings.top_surface_pattern = pattern;
        let toolpaths = generate(&frame(30.0, 10.0, 4.0), &settings).unwrap();
        let top: Vec<Path> = toolpaths.layers[19]
            .paths
            .iter()
            .filter(|p| p.kind == PathKind::TopSurface)
            .cloned()
            .collect();
        let walls = f64::from(settings.wall_loops);
        let inset = (walls + 0.5 - settings.infill_overlap / 100.0) * settings.line_width;
        let inside = move |p: Point| {
            let outer = (p[0] - 110.0).abs().max((p[1] - 110.0).abs());
            let gap = |v: f64| ((v - 110.0).abs() - 5.0).max(0.0);
            outer <= 15.0 - inset + 0.005
                && distance([gap(p[0]), gap(p[1])], [0.0, 0.0]) >= inset - 0.005
        };
        (top, settings, inside)
    }

    #[test]
    fn monotonic_surfaces_lay_every_line_beside_the_last() {
        let (top, settings, inside) = top_surface(SurfacePattern::Monotonic);
        let width = settings.line_width;
        assert!(top.len() > 30, "{}", top.len());
        // Layer 19 runs across the infill angle, at 135 degrees.
        let (sin, cos) = (0.5_f64.sqrt(), -(0.5_f64.sqrt()));
        let along = |p: Point| p[0] * cos + p[1] * sin;
        let row = |p: Point| ((p[1] * cos - p[0] * sin) / width - 0.5).round() as i64;
        let lines: Vec<(i64, f64, f64)> = top
            .iter()
            .map(|path| {
                assert_eq!(path.points.len(), 2);
                let [a, b] = [path.points[0], path.points[1]];
                assert!(inside(a) && inside(b), "{a:?} {b:?}");
                // All in the same direction.
                assert!(along(b) > along(a), "{a:?} {b:?}");
                assert_eq!(row(a), row(b));
                (row(a), along(a), along(b))
            })
            .collect();
        let beside =
            |a: &(i64, f64, f64), b: &(i64, f64, f64)| b.0 == a.0 + 1 && a.1 < b.2 && b.1 < a.2;
        // No line comes before one beside it in the row before.
        for (i, later) in lines.iter().enumerate() {
            for earlier in &lines[..i] {
                assert!(!beside(later, earlier), "{earlier:?} before {later:?}");
            }
        }
        // Nearly always one row on from the line before; the two sides of
        // the hole are filled one after the other.
        let jumps = lines.windows(2).filter(|w| !beside(&w[0], &w[1])).count();
        assert!(jumps <= 4, "{jumps} jumps among {} lines", lines.len());
        // The same lines as rectilinear, only in another order; there the
        // links between lines (not along them) come on top.
        let (rectilinear, ..) = top_surface(SurfacePattern::Rectilinear);
        let total = |paths: &[Path]| -> f64 {
            paths
                .iter()
                .flat_map(|p| p.points.windows(2))
                .filter(|w| ((w[1][0] - w[0][0]) * sin - (w[1][1] - w[0][1]) * cos).abs() < 1e-6)
                .map(|w| distance(w[0], w[1]))
                .sum()
        };
        let ratio = total(&top) / total(&rectilinear);
        assert!((ratio - 1.0).abs() < 1e-9, "{ratio}");
    }

    #[test]
    fn concentric_surfaces_are_closed_loops_inside() {
        let (top, _, inside) = top_surface(SurfacePattern::Concentric);
        let loops = top.iter().filter(|p| p.closed).count();
        // Around the outside and around the hole, about nine times each.
        assert!(loops >= 14, "{loops}");
        for path in &top {
            for p in &path.points {
                assert!(inside(*p), "{p:?}");
            }
        }
        let (rectilinear, ..) = top_surface(SurfacePattern::Rectilinear);
        let total = |paths: &[Path]| paths.iter().map(Path::length).sum::<f64>();
        let ratio = total(&top) / total(&rectilinear);
        assert!((ratio - 1.0).abs() < 0.1, "{ratio}");
        // A Hilbert curve covers the surface with as much line.
        let (hilbert, ..) = top_surface(SurfacePattern::HilbertCurve);
        assert!(hilbert.iter().all(|p| p.points.iter().all(|&q| inside(q))));
        let ratio = total(&hilbert) / total(&rectilinear);
        assert!((ratio - 1.0).abs() < 0.1, "{ratio}");
    }

    #[test]
    fn surface_patterns_leave_other_solid_infill_alone() {
        // A step: the top of the lower part around the tower gets the
        // pattern; under the tower the lines stay.
        let mut settings = Settings::default();
        settings.skirt_loops = 0;
        let mut mesh = Mesh::cuboid(30.0, 30.0, 4.0);
        let mut tower = Mesh::cuboid(10.0, 10.0, 4.0);
        tower.translate([10.0, 10.0, 4.0]);
        mesh.merge(&tower);
        let plain = generate(&mesh, &settings).unwrap();
        settings.top_surface_pattern = SurfacePattern::Concentric;
        settings.bottom_surface_pattern = SurfacePattern::Monotonic;
        let patterned = generate(&mesh, &settings).unwrap();
        let closed = |toolpaths: &Toolpaths, index: usize| {
            toolpaths.layers[index]
                .paths
                .iter()
                .filter(|p| p.kind == PathKind::TopSurface && p.closed)
                .count()
        };
        // Layer 19 is the top of the step.
        assert!(closed(&patterned, 19) > 5);
        assert_eq!(closed(&plain, 19), 0);
        assert!(closed(&patterned, 39) > 5);
        // Solid infill below the top surfaces stays as it was.
        assert_eq!(plain.layers[17], patterned.layers[17]);
        assert_eq!(plain.layers[30], patterned.layers[30]);
        assert_ne!(plain.layers[0], patterned.layers[0]);
    }

    #[test]
    fn slicing_can_be_cancelled() {
        let mesh = Mesh::cuboid(20.0, 20.0, 20.0);
        let stop = AtomicBool::new(true);
        let result =
            generate_cancellable(&mesh, &Settings::default(), &mut Diagnostics::new(), &stop);
        assert_eq!(result, Err(FdmError::Cancelled));
    }

    #[test]
    fn seams_hide_in_corners() {
        // A house lying on its side: the rearmost point is the blunt ridge,
        // the sharpest corners are the two at the front.
        let house = [
            [0.0, 0.0],
            [20.0, 0.0],
            [20.0, 10.0],
            [10.0, 14.0],
            [0.0, 10.0],
        ];
        let mesh = slicer_core::primitives::extrude(&house, [10.0, 5.0], 4.0, 1, 0.0);
        let starts = |mesh: &Mesh, seam| {
            let mut settings = Settings::default();
            settings.seam_position = seam;
            generate(mesh, &settings)
                .unwrap()
                .layers
                .iter()
                .flat_map(|layer| layer.paths.clone())
                .filter(|path| path.kind == PathKind::OuterWall)
                .map(|path| path.points[0])
                .collect::<Vec<Point>>()
        };
        let rear = starts(&mesh, SeamPosition::Rear);
        let corner = starts(&mesh, SeamPosition::Corner);
        assert_eq!(corner.len(), 20);
        // The model is 20 x 14 mm, centred on the bed at (110, 110).
        assert!(rear.iter().all(|p| distance(*p, [110.0, 117.0]) < 0.5));
        assert!(
            corner.iter().all(|p| distance(*p, [100.0, 103.0]) < 0.5),
            "{corner:?}"
        );
        // Without corners the seam is at the rear.
        let round = slicer_core::primitives::cylinder(10.0, 4.0, 64);
        assert_eq!(
            starts(&round, SeamPosition::Corner),
            starts(&round, SeamPosition::Rear)
        );
    }

    #[test]
    fn seams_prefer_inward_corners() {
        // An L: five outward corners and one inward corner at (8, 8), which
        // the wall offsets round off.
        let l = [
            [0.0, 0.0],
            [20.0, 0.0],
            [20.0, 8.0],
            [8.0, 8.0],
            [8.0, 20.0],
            [0.0, 20.0],
        ];
        let mesh = slicer_core::primitives::extrude(&l, [4.0, 4.0], 4.0, 1, 0.0);
        let mut settings = Settings::default();
        settings.seam_position = SeamPosition::Corner;
        let toolpaths = generate(&mesh, &settings).unwrap();
        let walls = |kind| {
            toolpaths
                .layers
                .iter()
                .flat_map(|layer| &layer.paths)
                .filter(|path| path.kind == kind)
                .map(|path| path.points[0])
                .collect::<Vec<Point>>()
        };
        // The model is 20 x 20 mm, centred on the bed at (110, 110), so the
        // inward corner is at (108, 108).
        let outer = walls(PathKind::OuterWall);
        assert_eq!(outer.len(), 20);
        assert!(
            outer.iter().all(|p| distance(*p, [108.0, 108.0]) < 0.5),
            "{outer:?}"
        );
        assert!(outer.iter().all(|p| distance(*p, outer[0]) < 0.01));
        // The inner wall is rounded more widely there but still found.
        let inner = walls(PathKind::InnerWall);
        assert_eq!(inner.len(), 20);
        assert!(
            inner.iter().all(|p| distance(*p, [108.0, 108.0]) < 1.5),
            "{inner:?}"
        );
    }

    #[test]
    fn travel_inside_the_part_is_marked() {
        let mut settings = Settings::default();
        settings.skirt_loops = 0;
        let toolpaths = generate(&Mesh::cuboid(30.0, 30.0, 6.0), &settings).unwrap();
        // A layer in the middle: sparse infill inside two walls.
        let paths = &toolpaths.layers[15].paths;
        let sparse: Vec<&Path> = paths
            .iter()
            .filter(|p| p.kind == PathKind::SparseInfill)
            .collect();
        assert!(sparse.len() > 10);
        assert!(sparse.iter().all(|p| p.travel_inside));
        // The first path of a layer and every outer wall are reached with a
        // retraction.
        assert!(!paths[0].travel_inside);
        assert!(
            paths
                .iter()
                .filter(|p| p.kind == PathKind::OuterWall)
                .all(|p| !p.travel_inside)
        );

        // Between two separate parts the nozzle leaves the material.
        let mut two = Mesh::cuboid(10.0, 10.0, 2.0);
        let mut other = Mesh::cuboid(10.0, 10.0, 2.0);
        other.translate([30.0, 0.0, 0.0]);
        two.merge(&other);
        let toolpaths = generate(&two, &settings).unwrap();
        let paths = &toolpaths.layers[5].paths;
        let leaving = paths
            .windows(2)
            .filter(|w| distance(w[0].points[0], w[1].points[0]) > 20.0)
            .count();
        assert!(leaving >= 1);
        assert!(
            paths
                .windows(2)
                .filter(|w| distance(w[0].points[0], w[1].points[0]) > 20.0)
                .all(|w| !w[1].travel_inside)
        );
    }

    #[test]
    fn length_over_a_line_is_what_lies_within_its_width() {
        let line = ([0.0, 0.0], [10.0, 0.0], 0.4);
        let over = |a, b| length_over(line, a, b);
        // Across, along, beside, beyond the end, and at 45 degrees.
        assert!((over([5.0, -3.0], [5.0, 3.0]) - 0.4).abs() < 1e-9);
        assert!((over([2.0, 0.1], [12.0, 0.1]) - 8.0).abs() < 1e-9);
        assert!(over([0.0, 0.3], [10.0, 0.3]) < 1e-9);
        assert!(over([11.0, -1.0], [11.0, 1.0]) < 1e-9);
        assert!((over([4.0, -1.0], [6.0, 1.0]) - 0.4 * 2.0_f64.sqrt()).abs() < 1e-9);
        assert!(over([5.0, 0.0], [5.0, 0.0]) < 1e-9);
    }

    #[test]
    fn travel_over_printed_top_surface_retracts() {
        // Length of the way over the top lines `tops`, looked at every
        // 0.02 mm.
        let sampled = |way: &[Point], tops: &[(Point, Point)], width: f64| -> f64 {
            let mut length = 0.0;
            for pair in way.windows(2) {
                let steps = (distance(pair[0], pair[1]) / 0.02).ceil().max(1.0) as usize;
                let on = (0..steps)
                    .filter(|&k| {
                        let f = (k as f64 + 0.5) / steps as f64;
                        let at = |i: usize| pair[0][i] + (pair[1][i] - pair[0][i]) * f;
                        let point = [at(0), at(1)];
                        tops.iter().any(|&(p, q)| {
                            let d = [q[0] - p[0], q[1] - p[1]];
                            let square = d[0] * d[0] + d[1] * d[1];
                            let t = ((point[0] - p[0]) * d[0] + (point[1] - p[1]) * d[1]) / square;
                            (0.0..=1.0).contains(&t)
                                && distance(point, [p[0] + d[0] * t, p[1] + d[1] * t]) < width / 2.0
                        })
                    })
                    .count();
                length += on as f64 / steps as f64 * distance(pair[0], pair[1]);
            }
            length
        };
        for (pattern, avoid) in [
            (SurfacePattern::Rectilinear, false),
            (SurfacePattern::Rectilinear, true),
            (SurfacePattern::Monotonic, false),
        ] {
            let settings = Settings {
                skirt_loops: 0,
                top_surface_pattern: pattern,
                avoid_crossing_walls: avoid,
                ..Settings::default()
            };
            let toolpaths = generate(&Mesh::cuboid(20.0, 20.0, 4.0), &settings).unwrap();
            let paths = &toolpaths.layers.last().unwrap().paths;
            let mut tops: Vec<(Point, Point)> = Vec::new();
            let mut crossings = 0;
            for (index, path) in paths.iter().enumerate() {
                if index > 0 {
                    let mut way = vec![*path_end(&paths[index - 1]).unwrap()];
                    way.extend_from_slice(&path.travel);
                    way.push(path.points[0]);
                    if sampled(&way, &tops, settings.line_width) > settings.line_width + 0.05 {
                        crossings += 1;
                        assert!(!path.travel_inside, "{pattern:?}, {avoid}, path {index}");
                    }
                }
                if path.kind == PathKind::TopSurface {
                    tops.extend(path.points.windows(2).map(|w| (w[0], w[1])));
                }
            }
            assert!(crossings > 0, "{pattern:?}, {avoid}");
        }
    }

    #[test]
    fn layer_changes_go_round_the_hole_with_avoid_crossing_walls() {
        // A 30 mm square tube with a 10 mm hole.
        let mut tube = Mesh::cuboid(30.0, 30.0, 3.0);
        let mut hole = Mesh::cuboid(10.0, 10.0, 3.0);
        hole.translate([10.0, 10.0, 0.0]);
        hole.flip();
        tube.merge(&hole);
        let mut settings = Settings {
            skirt_loops: 0,
            ..Settings::default()
        };
        let plain = generate(&tube, &settings).unwrap();
        settings.avoid_crossing_walls = true;
        let combing = generate(&tube, &settings).unwrap();
        // The middle of the tube, from its outer walls.
        let all: Vec<Point> = combing.layers[1]
            .paths
            .iter()
            .flat_map(|p| p.points.iter().copied())
            .collect();
        let middle = |axis: usize| {
            let low = all.iter().map(|p| p[axis]).fold(f64::INFINITY, f64::min);
            let high = all
                .iter()
                .map(|p| p[axis])
                .fold(f64::NEG_INFINITY, f64::max);
            (low + high) / 2.0
        };
        let centre = [middle(0), middle(1)];
        let over_hole = |a: Point, b: Point| {
            (0..=50).any(|k| {
                let t = f64::from(k) / 50.0;
                let p = [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t];
                (p[0] - centre[0]).abs() < 4.9 && (p[1] - centre[1]).abs() < 4.9
            })
        };
        // The travels from the end of each layer to the start of the next.
        let changes = |toolpaths: &Toolpaths| -> Vec<(Point, Vec<Point>, Point, bool)> {
            toolpaths
                .layers
                .windows(2)
                .map(|w| {
                    let last = w[0].paths.last().unwrap();
                    let first = &w[1].paths[0];
                    let from = *path_end(last).unwrap();
                    (
                        from,
                        first.travel.clone(),
                        first.points[0],
                        first.travel_inside,
                    )
                })
                .collect()
        };
        let crossing = |from: Point, via: &[Point], to: Point| {
            let mut way = vec![from];
            way.extend_from_slice(via);
            way.push(to);
            way.windows(2).any(|w| over_hole(w[0], w[1]))
        };
        let before = changes(&plain)
            .iter()
            .filter(|(from, via, to, _)| crossing(*from, via, *to))
            .count();
        assert!(before > 0, "the test needs layer changes over the hole");
        for (from, via, to, inside) in changes(&combing) {
            assert!(!crossing(from, &via, to), "{from:?} {via:?} {to:?}");
            assert!(inside);
        }
    }

    #[test]
    fn paths_carry_the_extruder_of_the_model() {
        let extruders = |mesh: &Mesh| {
            let mut diagnostics = Diagnostics::new();
            let toolpaths = generate_reporting(mesh, &Settings::default(), &mut diagnostics);
            let mut used: Vec<u32> = toolpaths
                .unwrap()
                .layers
                .iter()
                .flat_map(|layer| layer.paths.iter().map(|p| p.extruder))
                .collect();
            used.dedup();
            (used, diagnostics)
        };
        let cube = Mesh::cuboid(10.0, 10.0, 2.0);
        let (used, diagnostics) = extruders(&cube);
        assert_eq!(used, [0]);
        assert!(diagnostics.is_empty());

        // A model on extruder 3 alone prints with it, without a warning.
        let mut third = cube.clone();
        third.set_extruder(0, 2);
        let (used, diagnostics) = extruders(&third);
        assert_eq!(used, [2]);
        assert!(diagnostics.is_empty());

        // Two objects on extruders 2 and 3: the first one prints both.
        let mut other = cube.clone();
        other.translate([20.0, 0.0, 0.0]);
        other.set_extruder(0, 1);
        third.merge(&other);
        let (used, diagnostics) = extruders(&third);
        assert_eq!(used, [1]);
        assert_eq!(diagnostics.codes(), ["slicing.multiple_extruders"]);
        assert_eq!(diagnostics.as_slice()[0].context["extruders"], "2 3");
        assert_eq!(diagnostics.as_slice()[0].context["extruder"], "2");
    }

    /// Two 10 mm cubes, the second `gap` mm to the right of the first and
    /// on extruder 2.
    fn two_cubes(gap: f64, height: f64) -> Mesh {
        let mut mesh = Mesh::cuboid(10.0, 10.0, height);
        let mut other = Mesh::cuboid(10.0, 10.0, height);
        other.translate([10.0 + gap, 0.0, 0.0]);
        other.set_extruder(0, 1);
        mesh.merge(&other);
        mesh
    }

    #[test]
    fn every_extruder_prints_its_own_objects() {
        let mut settings = Settings::default();
        settings.extruder_count = 2;
        let mut diagnostics = Diagnostics::new();
        let toolpaths = generate_reporting(&two_cubes(10.0, 2.0), &settings, &mut diagnostics);
        let toolpaths = toolpaths.unwrap();
        assert!(diagnostics.is_empty(), "{:?}", diagnostics.codes());
        // The model is centred: the cubes span X 95..105 and 115..125.
        let mut tool = 0;
        for (index, layer) in toolpaths.layers.iter().enumerate() {
            for path in &layer.paths {
                let model = !matches!(path.kind, PathKind::Skirt | PathKind::PrimeTower);
                for p in path.points.iter().filter(|_| model) {
                    let expected = u32::from(p[0] > 110.0);
                    assert_eq!(path.extruder, expected, "layer {index}: {p:?}");
                }
            }
            // The extruder that ended a layer starts the next one, so every
            // layer changes tools once.
            let mut order: Vec<u32> = layer.paths.iter().map(|p| p.extruder).collect();
            order.dedup();
            assert_eq!(order, [tool, 1 - tool], "layer {index}");
            tool = 1 - tool;
            // The extruder changed to primes into the tower first.
            let first_of_new = layer.paths.iter().find(|p| p.extruder == order[1]).unwrap();
            assert_eq!(first_of_new.kind, PathKind::PrimeTower, "layer {index}");
            // The tower stands at its place and fills its square.
            let tower: Vec<&Path> = layer
                .paths
                .iter()
                .filter(|p| p.kind == PathKind::PrimeTower)
                .collect();
            for p in tower.iter().flat_map(|path| &path.points) {
                assert!(
                    (p[0] - 190.0).abs() < 7.5 && (p[1] - 190.0).abs() < 7.5,
                    "{p:?}"
                );
            }
            let length: f64 = tower.iter().map(|path| path.length()).sum();
            let area = length * settings.line_width;
            assert!((area / 225.0 - 1.0).abs() < 0.1, "layer {index}: {area}");
        }

        // Without a tower nothing but the cubes and the skirt is printed.
        settings.prime_tower_width = 0.0;
        let plain = generate(&two_cubes(10.0, 2.0), &settings).unwrap();
        assert!(
            plain
                .layers
                .iter()
                .flat_map(|l| &l.paths)
                .all(|p| p.kind != PathKind::PrimeTower)
        );
        // Over the top of the lower cube nothing changes tools any more,
        // and the tower ends with the last tool change.
        let mut taller = Mesh::cuboid(10.0, 10.0, 4.0);
        let mut lower = Mesh::cuboid(10.0, 10.0, 2.0);
        lower.translate([20.0, 0.0, 0.0]);
        lower.set_extruder(0, 1);
        taller.merge(&lower);
        settings.prime_tower_width = 15.0;
        let toolpaths = generate(&taller, &settings).unwrap();
        let towers: Vec<bool> = (toolpaths.layers.iter())
            .map(|l| l.paths.iter().any(|p| p.kind == PathKind::PrimeTower))
            .collect();
        // Layer 9, the last one of the lower cube, ends with extruder 1, so
        // layer 10 starts without a change.
        assert_eq!(towers.iter().filter(|&&t| t).count(), 10, "{towers:?}");
        assert!(towers[..10].iter().all(|&t| t));
    }

    /// The material of the prime tower on every layer, in mm³ as the
    /// G-code writer extrudes it.
    fn tower_volumes(toolpaths: &Toolpaths, settings: &Settings) -> Vec<f64> {
        (toolpaths.layers.iter())
            .map(|layer| {
                let section = settings.line_width * layer.height * settings.flow_ratio;
                let tower = layer
                    .paths
                    .iter()
                    .filter(|p| p.kind == PathKind::PrimeTower);
                tower.map(Path::length).sum::<f64>() * section
            })
            .collect()
    }

    #[test]
    fn the_prime_tower_has_its_brim_on_the_lowest_layer() {
        let mut settings = Settings::default();
        settings.extruder_count = 2;
        settings.prime_tower_width = 20.0;
        settings.prime_tower_x = 150.0;
        settings.prime_tower_y = 150.0;
        let mesh = two_cubes(10.0, 2.0);
        let plain = tower_volumes(&generate(&mesh, &settings).unwrap(), &settings);
        settings.prime_tower_brim_width = 3.0;
        let toolpaths = generate(&mesh, &settings).unwrap();
        let volumes = tower_volumes(&toolpaths, &settings);
        assert!(volumes[0] > plain[0] * 1.3, "{volumes:?}");
        assert_eq!(volumes[1..], plain[1..]);
        let reach = (toolpaths.layers[0].paths.iter())
            .filter(|p| p.kind == PathKind::PrimeTower)
            .flat_map(|p| &p.points)
            .map(|p| (p[0] - 150.0).abs())
            .fold(0.0, f64::max);
        assert!(reach > 12.0 && reach < 13.0, "{reach}");

        // A tower at the edge of the bed has no room for one.
        settings.prime_tower_x = 10.0;
        let edge =
            |settings: &Settings| tower_volumes(&generate(&mesh, settings).unwrap(), settings)[0];
        let with = edge(&settings);
        settings.prime_tower_brim_width = 0.0;
        assert_eq!(with, edge(&settings));
    }

    #[test]
    fn the_prime_tower_can_have_ribs_a_cone_and_be_turned() {
        let mut settings = Settings::default();
        settings.extruder_count = 2;
        settings.prime_tower_width = 20.0;
        settings.prime_tower_x = 150.0;
        settings.prime_tower_y = 150.0;
        let mesh = two_cubes(10.0, 2.0);
        // How far the tower reaches from its centre on a layer, along X
        // and Y.
        let reach = |settings: &Settings, layer: usize| {
            let toolpaths = generate(&mesh, settings).unwrap();
            (toolpaths.layers[layer].paths.iter())
                .filter(|p| p.kind == PathKind::PrimeTower)
                .flat_map(|p| &p.points)
                .fold([0.0_f64; 2], |most, p| {
                    [0, 1].map(|axis| most[axis].max((p[axis] - 150.0).abs()))
                })
        };
        let square = reach(&settings, 0);
        assert!(square[0] < 10.0 && square[1] < 10.0, "{square:?}");

        settings.prime_tower_wall = TowerWall::Rib;
        let rib = reach(&settings, 0);
        assert!(rib[0] > 11.0 && rib[1] > 11.0, "{rib:?}");

        // Longer ribs are longest at the foot.
        settings.prime_tower_extra_rib_length = 10.0;
        let layers = generate(&mesh, &settings).unwrap().layers.len();
        assert!(reach(&settings, 0)[0] > reach(&settings, layers - 1)[0] + 2.0);

        settings.prime_tower_wall = TowerWall::Cone;
        settings.prime_tower_cone_angle = 90.0;
        let cone = reach(&settings, 0);
        assert!(cone[0] < 10.0, "{cone:?}");

        // The cone bulges past the square on the first layer, and that is
        // filled with lines (open paths), not only outlined.
        let tall = two_cubes(10.0, 12.0);
        let caps = |settings: &Settings| {
            let toolpaths = generate(&tall, settings).unwrap();
            (toolpaths.layers[0].paths.iter())
                .filter(|p| p.kind == PathKind::PrimeTower && !p.closed)
                .flat_map(|p| &p.points)
                .filter(|p| (p[1] - 150.0).abs() > 5.5)
                .count()
        };
        // A narrow tower, so that the cone is wider than it is at its foot.
        settings.prime_tower_width = 10.0;
        assert!(caps(&settings) > 0);
        settings.prime_tower_wall = TowerWall::Rectangle;
        assert_eq!(caps(&settings), 0);
        settings.prime_tower_wall = TowerWall::Cone;
        // Higher up there is no fill past the square.
        let layers = generate(&tall, &settings).unwrap().layers.len();
        let last = generate(&tall, &settings).unwrap().layers[layers - 1]
            .paths
            .iter()
            .filter(|p| p.kind == PathKind::PrimeTower && !p.closed)
            .flat_map(|p| &p.points)
            .filter(|p| (p[1] - 150.0).abs() > 5.5)
            .count();
        assert_eq!(last, 0);
        settings.prime_tower_width = 20.0;

        // Turned by 45 degrees the corners point along the axes.
        settings.prime_tower_wall = TowerWall::Rectangle;
        settings.prime_tower_rotation_angle = 45.0;
        let turned = reach(&settings, 0);
        assert!(turned[0] > 13.0 && turned[1] > 13.0, "{turned:?}");
    }

    #[test]
    fn a_prime_tower_at_the_edge_of_the_bed_keeps_to_it() {
        let mut settings = Settings::default();
        settings.extruder_count = 2;
        settings.prime_tower_width = 20.0;
        settings.prime_tower_x = 10.0;
        settings.prime_tower_y = 150.0;
        settings.prime_tower_wall = TowerWall::Rib;
        let mesh = two_cubes(10.0, 2.0);
        let mut diagnostics = Diagnostics::new();
        let toolpaths = generate_reporting(&mesh, &settings, &mut diagnostics).unwrap();
        assert!(
            (diagnostics.as_slice().iter()).any(|d| d.code == "slicing.prime_tower_off_bed"),
            "{diagnostics:?}"
        );
        for path in toolpaths.layers.iter().flat_map(|layer| &layer.paths) {
            assert!(path.points.iter().all(|p| p[0] >= 0.0));
        }
    }

    #[test]
    fn an_extruder_of_its_own_can_print_the_wall_of_the_prime_tower() {
        let mut settings = Settings::default();
        settings.extruder_count = 3;
        settings.prime_tower_width = 20.0;
        settings.prime_tower_x = 150.0;
        settings.prime_tower_y = 150.0;
        let mesh = two_cubes(10.0, 1.0);
        let plain = generate(&mesh, &settings).unwrap();
        // A number the printer does not have is ignored.
        settings.prime_tower_extruder = 4;
        assert_eq!(generate(&mesh, &settings).unwrap(), plain);
        // The third extruder prints no part of the model, only the wall.
        settings.prime_tower_extruder = 3;
        let toolpaths = generate(&mesh, &settings).unwrap();
        assert_eq!(toolpaths.layers.len(), plain.layers.len());
        for layer in &toolpaths.layers {
            let third: Vec<&Path> = (layer.paths.iter()).filter(|p| p.extruder == 2).collect();
            assert!(!third.is_empty(), "{}", layer.z);
            assert!(third.iter().all(|p| p.kind == PathKind::PrimeTower));
            // The wall itself, once, and by no other extruder.
            assert!(third.iter().any(|p| p.closed));
            assert!(
                !(layer.paths.iter())
                    .any(|p| p.extruder != 2 && p.kind == PathKind::PrimeTower && p.closed)
            );
        }
    }

    #[test]
    fn what_the_infill_takes_need_not_go_into_the_tower() {
        let mut settings = Settings::default();
        settings.extruder_count = 2;
        settings.prime_tower_width = 40.0;
        settings.prime_tower_x = 150.0;
        settings.prime_tower_y = 150.0;
        settings.prime_volume = 5.0;
        settings.flush_volumes = "0,60,60,0".to_owned();
        let mesh = two_cubes(10.0, 4.0);
        let plain = generate(&mesh, &settings).unwrap();
        let of = settings.clone();
        let tower = |toolpaths: &Toolpaths| tower_volumes(toolpaths, &of).iter().sum::<f64>();
        // What the sparse infill of the first extruder prints after a
        // change to the second.
        let moved = |toolpaths: &Toolpaths| {
            (toolpaths.layers.iter().flat_map(|l| &l.paths))
                .filter(|p| p.kind == PathKind::SparseInfill && p.extruder == 1)
                .filter(|p| p.points.iter().all(|q| q[0] < 118.0))
                .count()
        };
        assert_eq!(moved(&plain), 0);

        settings.flush_into_infill = true;
        let flushed = generate(&mesh, &settings).unwrap();
        assert!(moved(&flushed) > 0);
        // The little infill of these cubes takes a few mm³ per change.
        assert!(
            tower(&flushed) < tower(&plain) - 10.0,
            "{} {}",
            tower(&flushed),
            tower(&plain)
        );
        // Every path is still printed once.
        let count = |t: &Toolpaths, kind| {
            (t.layers.iter().flat_map(|l| &l.paths))
                .filter(|p| p.kind == kind)
                .count()
        };
        for kind in [PathKind::SparseInfill, PathKind::OuterWall] {
            assert_eq!(count(&plain, kind), count(&flushed, kind), "{kind:?}");
        }
        // A printer that flushes into its chute only primes on the tower.
        settings.toolchange_gcode = "; {flush_length}".to_owned();
        let chute = generate(&mesh, &settings).unwrap();
        settings.flush_into_infill = false;
        assert_eq!(tower(&chute), tower(&generate(&mesh, &settings).unwrap()));
    }

    #[test]
    fn tool_changes_can_keep_a_cyclic_order() {
        let mut settings = Settings::default();
        settings.extruder_count = 2;
        let mesh = two_cubes(10.0, 1.0);
        // The extruder every layer starts with.
        let starts = |settings: &Settings| -> Vec<u32> {
            let toolpaths = generate(&mesh, settings).unwrap();
            (toolpaths.layers.iter())
                .filter_map(|layer| layer.paths.first().map(|p| p.extruder))
                .collect()
        };
        // By default the extruder in the nozzle starts, so they alternate.
        assert_eq!(starts(&settings)[..4], [0, 1, 0, 1]);
        settings.toolchange_ordering = ToolchangeOrdering::Cyclic;
        assert_eq!(starts(&settings)[1..4], [0, 0, 0]);
        settings.toolchange_cyclic_order = "2,1".to_owned();
        // The first layer keeps the default order unless asked.
        assert_eq!(starts(&settings)[..4], [0, 1, 1, 1]);
        settings.toolchange_cyclic_first_layer = true;
        assert_eq!(starts(&settings)[..4], [1, 1, 1, 1]);
        settings.toolchange_cyclic_first_layer = false;
        settings.first_layer_print_sequence = "2,1".to_owned();
        assert_eq!(starts(&settings)[0], 1);
    }

    #[test]
    fn a_printer_that_flushes_itself_only_primes_into_the_tower() {
        let mut settings = Settings::default();
        settings.extruder_count = 2;
        settings.prime_tower_width = 40.0;
        settings.prime_tower_x = 150.0;
        settings.prime_tower_y = 150.0;
        settings.prime_volume = 45.0;
        settings.toolchange_gcode = "G1 E{flush_length_1}".into();
        settings.set("flush_volumes", "0,900;900,0").unwrap();
        let mesh = two_cubes(10.0, 2.0);
        let mut diagnostics = Diagnostics::new();
        let toolpaths = generate_reporting(&mesh, &settings, &mut diagnostics).unwrap();
        assert!(diagnostics.is_empty(), "{:?}", diagnostics.codes());
        // Far less than the purges: the prime volume, or the least a layer
        // needs for the one above.
        let solid = 39.1 * 39.1 * 0.2;
        for volume in tower_volumes(&toolpaths, &settings) {
            assert!(volume < 0.2 * solid, "{volume}");
        }
    }

    #[test]
    fn tool_changes_purge_their_flush_volumes() {
        let mut settings = Settings::default();
        settings.extruder_count = 2;
        settings.prime_tower_width = 40.0;
        settings.prime_tower_x = 150.0;
        settings.prime_tower_y = 150.0;
        settings.set("flush_volumes", "0,50;200,0").unwrap();
        let mesh = two_cubes(10.0, 2.0);
        let mut diagnostics = Diagnostics::new();
        let toolpaths = generate_reporting(&mesh, &settings, &mut diagnostics).unwrap();
        assert!(diagnostics.is_empty(), "{:?}", diagnostics.codes());
        // Every layer changes tools once, from 0 to 1 on even layers and
        // back on odd ones.
        let volumes = tower_volumes(&toolpaths, &settings);
        assert_eq!(volumes.len(), 10);
        for (index, volume) in volumes.iter().enumerate() {
            let wanted = if index % 2 == 0 { 50.0 } else { 200.0 };
            assert!(
                (volume / wanted - 1.0).abs() < 0.05,
                "layer {index}: {volume}"
            );
            // Only the extruder changed to prints the tower.
            let layer = &toolpaths.layers[index];
            let tower = layer
                .paths
                .iter()
                .filter(|p| p.kind == PathKind::PrimeTower);
            for path in tower {
                assert_eq!(path.extruder, 1 - index as u32 % 2, "layer {index}");
                for p in &path.points {
                    assert!((p[0] - 150.0).abs() < 20.0 && (p[1] - 150.0).abs() < 20.0);
                }
            }
        }

        // The multiplier scales every volume.
        settings.flush_multiplier = 1.2;
        let toolpaths = generate(&mesh, &settings).unwrap();
        let volumes = tower_volumes(&toolpaths, &settings);
        assert!((volumes[0] / 60.0 - 1.0).abs() < 0.05, "{volumes:?}");
        assert!((volumes[1] / 240.0 - 1.0).abs() < 0.05, "{volumes:?}");

        // Tiny purges still fill a tenth of the layer, for the layer above.
        settings.flush_multiplier = 1.0;
        settings.set("flush_volumes", "0,0,1,0").unwrap();
        let toolpaths = generate(&mesh, &settings).unwrap();
        let volumes = tower_volumes(&toolpaths, &settings);
        let solid = 39.1 * 39.1 * 0.2;
        for volume in &volumes {
            assert!(
                *volume > 0.1 * solid && *volume < 0.2 * solid,
                "{volumes:?}"
            );
        }

        // A tower too small for a purge is filled and the rest is reported.
        settings.prime_tower_width = 20.0;
        settings.set("flush_volumes", "0,50;200,0").unwrap();
        let mut diagnostics = Diagnostics::new();
        let toolpaths = generate_reporting(&mesh, &settings, &mut diagnostics).unwrap();
        assert_eq!(diagnostics.codes(), ["slicing.flush_too_large"]);
        let context = &diagnostics.as_slice()[0].context;
        assert_eq!(context["layers"], "5");
        assert_eq!(context["wanted"], "200.0");
        // The 200 mm³ need about 32 mm of fill plus the outline.
        assert_eq!(context["width"], "33");
        let volumes = tower_volumes(&toolpaths, &settings);
        let held: f64 = context["held"].parse().unwrap();
        assert!((volumes[1] / held - 1.0).abs() < 0.02, "{volumes:?} {held}");
        assert!(volumes[1] < 100.0, "{volumes:?}");
        assert!((volumes[0] / 50.0 - 1.0).abs() < 0.05, "{volumes:?}");
    }

    #[test]
    fn the_higher_extruder_takes_where_objects_overlap() {
        // The second cube reaches 4 mm into the first one.
        let mut settings = Settings::default();
        settings.extruder_count = 2;
        settings.prime_tower_width = 0.0;
        let toolpaths = generate(&two_cubes(-4.0, 2.0), &settings).unwrap();
        // The cubes span X 102..112 and 108..118; extruder 2 takes 108..118.
        let w = settings.line_width;
        for path in &toolpaths.layers[5].paths {
            for p in &path.points {
                match path.extruder {
                    0 => assert!(p[0] < 108.0 - 0.5 * w + 1e-6, "{p:?}"),
                    _ => assert!(p[0] > 108.0 + 0.5 * w - 1e-6, "{p:?}"),
                }
            }
        }
        // Both regions together are filled like one solid: as much path as
        // the same block on one extruder, give or take the walls between.
        let length = |toolpaths: &Toolpaths| -> f64 {
            toolpaths.layers[5].paths.iter().map(Path::length).sum()
        };
        let mut one = two_cubes(-4.0, 2.0);
        one.extruders.clear();
        let single = generate(&one, &settings).unwrap();
        let ratio = length(&toolpaths) / length(&single);
        assert!(ratio > 1.0 && ratio < 1.3, "{ratio}");
    }

    #[test]
    fn extruder_changes_at_heights() {
        let cube = Mesh::cuboid(10.0, 10.0, 6.0);
        let mut settings = Settings {
            extruder_count: 2,
            extruder_changes: "2:2,4:1".into(),
            ..Settings::default()
        };
        let mut warnings = Diagnostics::new();
        let toolpaths = generate_reporting(&cube, &settings, &mut warnings).unwrap();
        assert!(warnings.is_empty(), "{:?}", warnings.codes());
        for layer in &toolpaths.layers {
            let wanted = u32::from((2.0..4.0).contains(&(layer.z + 1e-6)));
            for path in &layer.paths {
                if !matches!(
                    path.kind,
                    PathKind::PrimeTower | PathKind::Skirt | PathKind::Brim
                ) {
                    assert_eq!(path.extruder, wanted, "{} {:?}", layer.z, path.kind);
                }
            }
        }
        // A printer with one extruder ignores the changes and says so.
        settings.extruder_count = 1;
        let mut warnings = Diagnostics::new();
        let toolpaths = generate_reporting(&cube, &settings, &mut warnings).unwrap();
        assert_eq!(warnings.codes(), ["slicing.extruder_changes_ignored"]);
        let paths = toolpaths.layers.iter().flat_map(|l| &l.paths);
        assert!(paths.into_iter().all(|p| p.extruder == 0));
    }

    #[test]
    fn stacked_extruders_get_no_shells_where_they_meet() {
        // A cube of extruder 2 on one of extruder 1: one block, closed only
        // at its bottom and top, as with one extruder.
        let mut mesh = Mesh::cuboid(10.0, 10.0, 4.0);
        let mut upper = Mesh::cuboid(10.0, 10.0, 4.0);
        upper.translate([0.0, 0.0, 4.0]);
        upper.set_extruder(0, 1);
        mesh.merge(&upper);
        let mut settings = Settings::default();
        settings.extruder_count = 2;
        settings.prime_tower_width = 0.0;
        let toolpaths = generate(&mesh, &settings).unwrap();
        let solid = |layer: &Layer| {
            (layer.paths.iter()).any(|p| {
                matches!(
                    p.kind,
                    PathKind::SolidInfill | PathKind::TopSurface | PathKind::Bridge
                )
            })
        };
        let middle = toolpaths.layers.len() / 2;
        for layer in &toolpaths.layers[middle - 3..middle + 3] {
            assert!(!solid(layer), "layer at {}", layer.z);
            assert!(layer.paths.iter().any(|p| p.kind == PathKind::SparseInfill));
        }
    }

    #[test]
    fn one_body_with_two_extruders_gets_a_region_for_each() {
        // A single closed cube whose side at the largest X asks for
        // extruder 2. Before, neither extruder's triangles closed on their
        // own and the cube was not printed at all.
        let mut cube = Mesh::cuboid(10.0, 10.0, 4.0);
        cube.extruders = (cube.triangles.iter())
            .map(|t| u32::from(t.iter().all(|&v| cube.vertices[v as usize][0] == 10.0)))
            .collect();
        let mut settings = Settings::default();
        settings.extruder_count = 2;
        settings.prime_tower_width = 0.0;
        let mut diagnostics = Diagnostics::new();
        let toolpaths = generate_reporting(&cube, &settings, &mut diagnostics).unwrap();
        assert!(diagnostics.is_empty(), "{:?}", diagnostics.codes());
        let plain = generate(&Mesh::cuboid(10.0, 10.0, 4.0), &settings).unwrap();
        assert_eq!(toolpaths.layers.len(), plain.layers.len());
        let w = settings.line_width;
        // Extruder 2 takes a band as deep as the walls under its side.
        let depth = f64::from(settings.wall_loops) * w;
        let length = |layer: &Layer| layer.paths.iter().map(Path::length).sum::<f64>();
        for (index, layer) in toolpaths.layers.iter().enumerate() {
            let model = || layer.paths.iter().filter(|p| p.kind != PathKind::Skirt);
            let right = (model().flat_map(|p| &p.points)).fold(f64::MIN, |x, p| x.max(p[0]));
            let border = right + 0.5 * w - depth;
            for path in model() {
                for p in &path.points {
                    match path.extruder {
                        1 => assert!(p[0] > border - 1e-6, "layer {index}: {p:?}"),
                        _ => assert!(p[0] < border + 1e-6, "layer {index}: {p:?}"),
                    }
                }
            }
            // Both print on every layer; the first one its own walls.
            assert!(model().any(|p| p.extruder == 1), "layer {index}");
            assert!(
                model().any(|p| p.extruder == 0 && p.kind == PathKind::OuterWall),
                "layer {index}"
            );
            // About as much path as the cube on one extruder, plus the
            // walls between the two regions.
            let ratio = length(layer) / length(&plain.layers[index]);
            assert!(ratio > 0.95 && ratio < 1.4, "layer {index}: {ratio}");
        }
    }

    #[test]
    fn beam_interlocking_makes_two_extruders_reach_into_each_other() {
        // Two cubes side by side, one for each extruder, touching.
        let mut mesh = Mesh::cuboid(20.0, 20.0, 6.0);
        let mut right = Mesh::cuboid(20.0, 20.0, 6.0);
        right.translate([20.0, 0.0, 0.0]);
        let left_triangles = mesh.triangles.len();
        mesh.merge(&right);
        mesh.extruders = (0..mesh.triangles.len())
            .map(|i| u32::from(i >= left_triangles))
            .collect();
        let mut settings = Settings::default();
        settings.extruder_count = 2;
        settings.prime_tower_width = 0.0;
        settings.skirt_loops = 0;
        let plain = generate(&mesh, &settings).unwrap();
        settings.interlocking_beam = true;
        settings.interlocking_boundary_avoidance = 0;
        let woven = generate(&mesh, &settings).unwrap();
        assert_eq!(plain.layers.len(), woven.layers.len());
        // The boundary lies in the middle of everything printed.
        let (mut low, mut high) = (f64::MAX, f64::MIN);
        for p in plain
            .layers
            .iter()
            .flat_map(|l| &l.paths)
            .flat_map(|p| &p.points)
        {
            low = low.min(p[0]);
            high = high.max(p[0]);
        }
        let middle = 0.5 * (low + high);
        let reach = |toolpaths: &Toolpaths, extruder: u32| {
            (toolpaths.layers.iter())
                .flat_map(|l| &l.paths)
                .filter(|p| p.extruder == extruder && p.kind == PathKind::OuterWall)
                .flat_map(|p| &p.points)
                .fold(f64::MIN, |x, p| x.max(p[0]))
        };
        // Without, the left one stops at the boundary; with, its beams run
        // past it, and the right one's beams run to the left of it.
        assert!(
            reach(&plain, 0) < middle + 0.5,
            "{}",
            reach(&plain, 0) - middle
        );
        assert!(
            reach(&woven, 0) > middle + 0.5,
            "{}",
            reach(&woven, 0) - middle
        );
        // Settings that are off leave everything as it was.
        settings.interlocking_beam = false;
        let off = generate(&mesh, &settings).unwrap();
        assert_eq!(off.layers, plain.layers);
    }

    #[test]
    fn objects_on_missing_extruders_print_with_the_first() {
        let mut settings = Settings::default();
        settings.extruder_count = 2;
        let mut mesh = two_cubes(10.0, 1.0);
        let mut third = Mesh::cuboid(10.0, 10.0, 1.0);
        third.translate([0.0, 20.0, 0.0]);
        third.set_extruder(0, 4);
        mesh.merge(&third);
        let mut diagnostics = Diagnostics::new();
        let toolpaths = generate_reporting(&mesh, &settings, &mut diagnostics).unwrap();
        assert_eq!(diagnostics.codes(), ["slicing.missing_extruder"]);
        assert_eq!(diagnostics.as_slice()[0].context["extruders"], "5");
        let mut used: Vec<u32> = (toolpaths.layers.iter().flat_map(|l| &l.paths))
            .map(|p| p.extruder)
            .collect();
        used.sort_unstable();
        used.dedup();
        assert_eq!(used, [0, 1]);
    }

    #[test]
    fn supports_stand_under_overhangs() {
        // A column with a wide plate on top, like the letter T.
        let mut t = Mesh::cuboid(10.0, 10.0, 10.0);
        t.translate([10.0, 0.0, 0.0]);
        let mut plate = Mesh::cuboid(30.0, 10.0, 2.0);
        plate.translate([0.0, 0.0, 10.0]);
        t.merge(&plate);

        let support_layers = |settings: &Settings| -> (Vec<usize>, Diagnostics, Toolpaths) {
            let mut warnings = Diagnostics::new();
            let toolpaths = generate_reporting(&t, settings, &mut warnings).unwrap();
            let layers = (0..toolpaths.layers.len())
                .filter(|&i| {
                    toolpaths.layers[i]
                        .paths
                        .iter()
                        .any(|p| SUPPORT_KINDS.contains(&p.kind))
                })
                .collect();
            (layers, warnings, toolpaths)
        };
        let mut settings = Settings::default();
        let (none, warnings, _) = support_layers(&settings);
        assert!(none.is_empty());
        assert_eq!(warnings.codes(), ["slicing.unsupported_overhangs"]);

        settings.supports = true;
        let (layers, warnings, toolpaths) = support_layers(&settings);
        assert!(warnings.is_empty(), "{:?}", warnings.codes());
        // The plate starts at 10 mm, layer 50. Supports fill layers 0 to 48
        // and leave layer 49 empty.
        assert_eq!(layers, (0..49).collect::<Vec<usize>>());
        // They stand left and right of the column (which is centred on the
        // bed at x 105 to 115), a line width away from it, under the plate.
        for layer in &toolpaths.layers[..49] {
            for path in layer
                .paths
                .iter()
                .filter(|p| SUPPORT_KINDS.contains(&p.kind))
            {
                for p in &path.points {
                    assert!((94.99..=125.01).contains(&p[0]), "{p:?}");
                    assert!(p[0] <= 105.0 - 0.4 || p[0] >= 115.0 + 0.4, "{p:?}");
                    assert!((104.99..=115.01).contains(&p[1]), "{p:?}");
                }
            }
        }
        let both_sides = |layer: &Layer| {
            let xs: Vec<f64> = layer
                .paths
                .iter()
                .filter(|p| SUPPORT_KINDS.contains(&p.kind))
                .flat_map(|p| p.points.iter().map(|q| q[0]))
                .collect();
            xs.iter().any(|&x| x < 105.0) && xs.iter().any(|&x| x > 115.0)
        };
        assert!(toolpaths.layers[..49].iter().all(both_sides));

        // The two layers right under the plate are filled densely.
        let length = |layer: &Layer| -> f64 {
            layer
                .paths
                .iter()
                .filter(|p| matches!(p.kind, PathKind::Support | PathKind::SupportInterface))
                .flat_map(|p| p.points.windows(2))
                .map(|w| distance(w[0], w[1]))
                .sum()
        };
        let sparse = length(&toolpaths.layers[40]);
        assert!((length(&toolpaths.layers[46]) - sparse).abs() < 1.0);
        assert!(length(&toolpaths.layers[47]) > 2.0 * sparse);
        assert!(length(&toolpaths.layers[48]) > 2.0 * sparse);

        // The skirt goes around the supports, not only around the column.
        let skirt_left = toolpaths.layers[0]
            .paths
            .iter()
            .filter(|p| p.kind == PathKind::Skirt)
            .flat_map(|p| p.points.iter().map(|q| q[0]))
            .fold(f64::MAX, f64::min);
        assert!(skirt_left < 95.0, "{skirt_left}");

        // With a base under the column the supports stand on the model and
        // leave one layer empty above it too: the base ends at 2 mm (layers
        // 0 to 9), the plate starts at 12 mm (layer 60).
        let mut h = Mesh::cuboid(30.0, 10.0, 2.0);
        let mut column = Mesh::cuboid(10.0, 10.0, 10.0);
        column.translate([10.0, 0.0, 2.0]);
        h.merge(&column);
        plate.translate([0.0, 0.0, 2.0]);
        h.merge(&plate);
        let toolpaths = generate(&h, &settings).unwrap();
        let layers: Vec<usize> = (0..toolpaths.layers.len())
            .filter(|&i| {
                toolpaths.layers[i]
                    .paths
                    .iter()
                    .any(|p| SUPPORT_KINDS.contains(&p.kind))
            })
            .collect();
        assert_eq!(layers, (11..59).collect::<Vec<usize>>());
    }

    #[test]
    fn support_threshold_and_build_plate_only() {
        let support_length = |mesh: &Mesh, settings: &Settings| -> f64 {
            let toolpaths = generate(mesh, settings).unwrap();
            (toolpaths.layers.iter())
                .flat_map(|layer| &layer.paths)
                .filter(|p| SUPPORT_KINDS.contains(&p.kind))
                .flat_map(|p| p.points.windows(2))
                .map(|w| distance(w[0], w[1]))
                .sum()
        };
        // A box leaning 30 degrees from the vertical: its underside rises at
        // 30 degrees from the horizontal, one side hangs over at 60.
        let mut leaning = Mesh::cuboid(10.0, 10.0, 20.0);
        leaning.rotate_x(30f64.to_radians());
        let (low, _) = leaning.bounds().unwrap();
        leaning.translate([0.0, 0.0, -low[2]]);
        let mut settings = Settings {
            supports: true,
            ..Settings::default()
        };
        let default = support_length(&leaning, &settings);
        settings.support_threshold_angle = 20.0;
        assert_eq!(support_length(&leaning, &settings), 0.0);
        settings.support_threshold_angle = 70.0;
        let steep = support_length(&leaning, &settings);
        assert!(default > 0.0 && steep > 2.0 * default, "{default} {steep}");

        // The T of `supports_stand_under_overhangs` keeps its supports; on
        // a base they stand on the model and are left out.
        let mut t = Mesh::cuboid(10.0, 10.0, 10.0);
        t.translate([10.0, 0.0, 2.0]);
        let mut plate = Mesh::cuboid(30.0, 10.0, 2.0);
        plate.translate([0.0, 0.0, 12.0]);
        t.merge(&plate);
        let mut on_base = Mesh::cuboid(30.0, 10.0, 2.0);
        on_base.merge(&t);
        t.translate([0.0, 0.0, -2.0]);
        for style in [SupportStyle::Normal, SupportStyle::Tree] {
            settings = Settings {
                supports: true,
                support_style: style,
                ..Settings::default()
            };
            let standing = support_length(&t, &settings);
            assert!(support_length(&on_base, &settings) > 0.0);
            settings.support_on_build_plate_only = true;
            assert!((support_length(&t, &settings) - standing).abs() < 1e-6);
            assert_eq!(support_length(&on_base, &settings), 0.0, "{style:?}");
        }
    }

    #[test]
    fn support_angle_and_expansion() {
        // The T of `supports_stand_under_overhangs`.
        let mut t = Mesh::cuboid(10.0, 10.0, 10.0);
        t.translate([10.0, 0.0, 0.0]);
        let mut plate = Mesh::cuboid(30.0, 10.0, 2.0);
        plate.translate([0.0, 0.0, 10.0]);
        t.merge(&plate);
        let support = |settings: &Settings| -> Vec<Path> {
            let toolpaths = generate(&t, settings).unwrap();
            (toolpaths.layers[20].paths.iter())
                .filter(|p| p.kind == PathKind::Support)
                .cloned()
                .collect()
        };
        let mut settings = Settings {
            supports: true,
            support_angle: 0.0,
            ..Settings::default()
        };
        // Lines along X: every straight piece inside the loop runs along X.
        let along_x = support(&settings)
            .iter()
            .flat_map(|p| p.points.windows(2))
            .any(|w| (w[0][1] - w[1][1]).abs() < 1e-6 && (w[0][0] - w[1][0]).abs() > 3.0);
        assert!(along_x);
        // Expanded, the supports reach beyond the plate they carry (95 to 125
        // on X, 105 to 115 on Y).
        let reach = |settings: &Settings| {
            let points = support(settings).into_iter().flat_map(|p| p.points);
            points.map(|p| p[1]).fold(f64::MIN, f64::max)
        };
        let plain = reach(&settings);
        settings.support_expansion = 2.0;
        let wide = reach(&settings);
        assert!(plain < 115.01 && wide > 116.5, "{plain} {wide}");
    }

    #[test]
    fn small_overhangs_can_go_without_support() {
        // A 20 mm block with a 2 x 2 mm knob sticking out sideways near its
        // top, and a wide ledge.
        let mut model = Mesh::cuboid(20.0, 20.0, 10.0);
        let mut knob = Mesh::cuboid(2.0, 2.0, 1.0);
        knob.translate([20.0, 9.0, 8.0]);
        model.merge(&knob);
        let mut ledge = Mesh::cuboid(20.0, 10.0, 1.0);
        ledge.translate([0.0, 20.0, 8.0]);
        model.merge(&ledge);
        let support = |remove: bool| -> (f64, f64) {
            let settings = Settings {
                supports: true,
                support_remove_small_overhangs: remove,
                ..Settings::default()
            };
            let toolpaths = generate(&model, &settings).unwrap();
            let points = (toolpaths.layers[20].paths.iter())
                .filter(|p| p.kind == PathKind::Support)
                .flat_map(|p| p.points.clone())
                .collect::<Vec<_>>();
            // Centred on the plate the block spans 99 to 119 on X and the
            // ledge 115 to 125 on Y: support right of the block is under the
            // knob, support beyond the block's back under the ledge.
            let knob = points.iter().filter(|p| p[0] > 119.2).count() as f64;
            let ledge = points.iter().filter(|p| p[1] > 120.5).count() as f64;
            (knob, ledge)
        };
        let (knob, ledge) = support(false);
        assert!(knob > 0.0 && ledge > 0.0, "{knob} {ledge}");
        let (knob, ledge) = support(true);
        assert!(knob == 0.0 && ledge > 0.0, "{knob} {ledge}");
    }

    #[test]
    fn support_interfaces_can_be_ironed() {
        // The T of `supports_stand_under_overhangs`: the plate starts at
        // 10 mm, so the top of the interface is a layer or two below.
        let mut t = Mesh::cuboid(10.0, 10.0, 10.0);
        t.translate([10.0, 0.0, 0.0]);
        let mut plate = Mesh::cuboid(30.0, 10.0, 2.0);
        plate.translate([0.0, 0.0, 10.0]);
        t.merge(&plate);
        let ironed = |on: bool| -> Vec<(usize, f64)> {
            let settings = Settings {
                supports: true,
                support_ironing: on,
                ..Settings::default()
            };
            let toolpaths = generate(&t, &settings).unwrap();
            (toolpaths.layers.iter().enumerate())
                .map(|(i, layer)| (i, extruded_length(layer, PathKind::Ironing)))
                .filter(|&(_, length)| length > 0.0)
                .collect()
        };
        assert!(ironed(false).is_empty());
        let layers = ironed(true);
        // One layer, under the plate (at 10 mm, layer 49), on both sides.
        assert_eq!(layers.len(), 1, "{layers:?}");
        let (layer, length) = layers[0];
        assert!((45..49).contains(&layer), "{layer}");
        assert!(length > 2.0 * 2.0 * 10.0 * 4.0, "{length}");
    }

    #[test]
    fn thicker_support_layers() {
        // The T of `supports_stand_under_overhangs`.
        let mut t = Mesh::cuboid(10.0, 10.0, 10.0);
        t.translate([10.0, 0.0, 0.0]);
        let mut plate = Mesh::cuboid(30.0, 10.0, 2.0);
        plate.translate([0.0, 0.0, 10.0]);
        t.merge(&plate);
        let run = |thickness: f64| {
            let settings = Settings {
                supports: true,
                support_layer_height: thickness,
                ..Settings::default()
            };
            generate(&t, &settings).unwrap()
        };
        let support = |toolpaths: &Toolpaths| -> f64 {
            let layers = toolpaths.layers.iter();
            let paths = layers.flat_map(|l| l.paths.iter().map(move |p| (l.height, p)));
            (paths.filter(|(_, p)| p.kind == PathKind::Support))
                .map(|(h, p)| p.length() * p.height.unwrap_or(h))
                .sum()
        };
        let (plain, thick) = (run(0.0), run(0.6));
        // Lines on every third layer, three layers thick: about the same
        // material, but on most layers the lines are gone.
        let tall: Vec<usize> = (thick.layers.iter().enumerate())
            .filter(|(_, l)| l.paths.iter().any(|p| p.height.is_some_and(|h| h > 0.5)))
            .map(|(i, _)| i)
            .collect();
        assert!(tall.len() > 10, "{tall:?}");
        assert!(tall.windows(2).all(|w| w[1] - w[0] == 3), "{tall:?}");
        let ratio = support(&thick) / support(&plain);
        assert!((ratio - 1.0).abs() < 0.1, "{ratio}");
        let count = |toolpaths: &Toolpaths| {
            let paths = toolpaths.layers.iter().flat_map(|l| &l.paths);
            paths.filter(|p| p.kind == PathKind::Support).count()
        };
        assert!(
            count(&thick) < count(&plain),
            "{} {}",
            count(&thick),
            count(&plain)
        );
    }

    #[test]
    fn internal_solid_infill_has_a_pattern_of_its_own() {
        // The layer right below the top surface of a cube: solid infill,
        // but no surface.
        let closed = |pattern: SurfacePattern| -> (usize, f64) {
            let settings = Settings {
                internal_solid_pattern: pattern,
                ..Settings::default()
            };
            let toolpaths = generate(&Mesh::cuboid(20.0, 20.0, 5.0), &settings).unwrap();
            let layer = &toolpaths.layers[toolpaths.layers.len() - 2];
            let solid = layer
                .paths
                .iter()
                .filter(|p| p.kind == PathKind::SolidInfill);
            let loops = solid.filter(|p| p.closed).count();
            (loops, extruded_length(layer, PathKind::SolidInfill))
        };
        let (plain, length) = closed(SurfacePattern::Rectilinear);
        let (loops, concentric) = closed(SurfacePattern::Concentric);
        assert_eq!(plain, 0);
        assert!(loops > 10, "{loops}");
        assert!(
            (concentric / length - 1.0).abs() < 0.1,
            "{concentric} {length}"
        );
    }

    #[test]
    fn support_body_patterns() {
        // The T of `supports_stand_under_overhangs`; support lines on a layer
        // in the middle of the column.
        let mut t = Mesh::cuboid(10.0, 10.0, 10.0);
        t.translate([10.0, 0.0, 0.0]);
        let mut plate = Mesh::cuboid(30.0, 10.0, 2.0);
        plate.translate([0.0, 0.0, 10.0]);
        t.merge(&plate);
        let length = |pattern: SupportPattern| -> f64 {
            let settings = Settings {
                supports: true,
                support_pattern: pattern,
                ..Settings::default()
            };
            let toolpaths = generate(&t, &settings).unwrap();
            extruded_length(&toolpaths.layers[20], PathKind::Support)
        };
        let (lines, grid, hollow) = (
            length(SupportPattern::Lines),
            length(SupportPattern::Grid),
            length(SupportPattern::Hollow),
        );
        // The loops round both columns are the same in all three; lines
        // add their hatch once, grid twice.
        assert!(
            hollow > 0.0 && hollow < lines && lines < grid,
            "{hollow} {lines} {grid}"
        );
        assert!(((grid - lines) - (lines - hollow)).abs() < 0.2 * (lines - hollow));
    }

    #[test]
    fn tree_supports_branch_and_merge() {
        // The T of `supports_stand_under_overhangs`.
        let mut t = Mesh::cuboid(10.0, 10.0, 10.0);
        t.translate([10.0, 0.0, 0.0]);
        let mut plate = Mesh::cuboid(30.0, 10.0, 2.0);
        plate.translate([0.0, 0.0, 10.0]);
        t.merge(&plate);
        fn support(layer: &Layer) -> Vec<&Path> {
            layer
                .paths
                .iter()
                .filter(|p| matches!(p.kind, PathKind::Support | PathKind::SupportInterface))
                .collect()
        }
        let length = |toolpaths: &Toolpaths| -> f64 {
            toolpaths
                .layers
                .iter()
                .flat_map(|layer| support(layer))
                .map(Path::length)
                .sum()
        };
        let mut settings = Settings::default();
        settings.supports = true;
        let normal = length(&generate(&t, &settings).unwrap());
        settings.support_style = SupportStyle::Tree;
        // Tips as close as the lines of the columns (the default before
        // `tree_contact_spacing`), so that there are many of them to merge.
        settings.tree_contact_spacing = 2.5;
        let mut warnings = Diagnostics::new();
        let toolpaths = generate_reporting(&t, &settings, &mut warnings).unwrap();
        assert!(warnings.is_empty(), "{:?}", warnings.codes());
        let tree = length(&toolpaths);
        // Every layer under the plate (layer 50) but the empty one right
        // below it has support, and it stands on the bed.
        let layers: Vec<usize> = (0..toolpaths.layers.len())
            .filter(|&i| !support(&toolpaths.layers[i]).is_empty())
            .collect();
        assert_eq!(layers, (0..49).collect::<Vec<usize>>());
        assert!(
            tree < 0.5 * normal,
            "tree {tree:.0} mm, normal {normal:.0} mm"
        );
        // No line comes closer to the column (x 105 to 115, y 105 to 115)
        // than the gap of one line width, measured from its middle.
        for layer in &toolpaths.layers[..49] {
            for p in support(layer).iter().flat_map(|path| &path.points) {
                let dx = (105.0 - p[0]).max(p[0] - 115.0).max(0.0);
                let dy = (105.0 - p[1]).max(p[1] - 115.0).max(0.0);
                let gap = (dx * dx + dy * dy).sqrt();
                assert!(gap >= 0.45 - 1e-3, "{p:?} is {gap} mm from the column");
            }
        }
        // The two dense layers under the plate; below them the branches
        // start as many thin tips and merge into fewer trunks.
        let loops = |index: usize| {
            support(&toolpaths.layers[index])
                .iter()
                .filter(|p| p.closed)
                .count()
        };
        assert!(loops(46) >= 16, "{}", loops(46));
        assert!(loops(0) <= 4 && loops(0) < loops(46) / 4, "{}", loops(0));

        // With a base under the column the branches stand on it, one empty
        // layer above it (layers 11 to 58 as with straight columns).
        let mut h = Mesh::cuboid(30.0, 10.0, 2.0);
        let mut column = Mesh::cuboid(10.0, 10.0, 10.0);
        column.translate([10.0, 0.0, 2.0]);
        h.merge(&column);
        plate.translate([0.0, 0.0, 2.0]);
        h.merge(&plate);
        let toolpaths = generate(&h, &settings).unwrap();
        let layers: Vec<usize> = (0..toolpaths.layers.len())
            .filter(|&i| !support(&toolpaths.layers[i]).is_empty())
            .collect();
        assert_eq!(layers, (11..59).collect::<Vec<usize>>());
    }

    #[test]
    fn tree_branches_are_printed_one_after_another() {
        let (t, _) = tee_models();
        // Travels to support paths that leave the support, and so retract,
        // on the layers of branches below the interface (layers 0 to 46),
        // and the branches (one loop each) on them.
        let count = |settings: &Settings| {
            let toolpaths = generate(&t, settings).unwrap();
            let (mut retracted, mut branches, mut inside) = (0_usize, 0, 0);
            for layer in &toolpaths.layers[..47] {
                for path in layer.paths.iter().filter(|p| p.kind == PathKind::Support) {
                    if path.travel_inside {
                        inside += 1;
                    } else {
                        retracted += 1;
                    }
                    branches += usize::from(path.closed);
                }
            }
            (retracted, branches, inside)
        };
        let tree = Settings {
            supports: true,
            support_style: SupportStyle::Tree,
            ..Settings::default()
        };
        // Every branch is entered once, its loop first; its lines follow
        // without leaving it, but for a few where two branches that just
        // touch form a waist that the way to the next line crosses. (Some
        // branches beside the column are entered from the other side of it
        // without retraction.)
        let (retracted, branches, inside) = count(&tree);
        assert!(
            inside > 10 * retracted.saturating_sub(branches),
            "{inside} {retracted} {branches}"
        );
        assert!(
            retracted <= branches + branches / 20,
            "{retracted} {branches}"
        );
        // Tips farther apart: fewer branches, fewer travels.
        let close = Settings {
            tree_contact_spacing: 2.5,
            ..tree.clone()
        };
        let (more, ..) = count(&close);
        assert!(retracted < more, "{retracted} {more}");
        // Columns of grid supports are printed the same way: each entered
        // once, its loop first, its lines without leaving it.
        let normal = Settings {
            support_style: SupportStyle::Normal,
            ..tree
        };
        let (retracted, columns, inside) = count(&normal);
        assert!(inside > retracted, "{inside} {retracted}");
        assert!(retracted <= columns + columns / 20, "{retracted} {columns}");
    }

    #[test]
    fn support_travels_over_the_model_do_not_retract() {
        // Below the T's plate the supports stand on both sides of the
        // column. A travel from a support on one side to one on
        // the other crosses the column, which is printed on the same layer,
        // and needs no retraction; one through the air between two branches
        // on the same side still retracts.
        let (t, _) = tee_models();
        let travels = |settings: &Settings| {
            let toolpaths = generate(&t, settings).unwrap();
            let (mut across, mut across_inside, mut beside) = (0, 0, 0);
            for layer in &toolpaths.layers[..47] {
                for pair in layer.paths.windows(2) {
                    let (previous, path) = (&pair[0], &pair[1]);
                    if previous.kind != PathKind::Support || path.kind != PathKind::Support {
                        continue;
                    }
                    let from = if previous.closed {
                        previous.points[0]
                    } else {
                        previous.points[previous.points.len() - 1]
                    };
                    let to = path.points[0];
                    // The T stands in the middle of the bed, its column
                    // from x 105 to 115.
                    if (from[0] < 110.0) != (to[0] < 110.0) {
                        across += 1;
                        across_inside += usize::from(path.travel_inside);
                    } else if path.closed && !path.travel_inside {
                        beside += 1;
                    }
                }
            }
            (across, across_inside, beside)
        };
        let tree = Settings {
            supports: true,
            support_style: SupportStyle::Tree,
            ..Settings::default()
        };
        // Grid supports are one piece on each side, close to the column:
        // every travel across it stays over material.
        let grid = Settings {
            support_style: SupportStyle::Normal,
            ..tree.clone()
        };
        let (across, inside, _) = travels(&grid);
        assert!(across >= 40, "{across}");
        assert_eq!(inside, across);
        // Tree branches cross over where they stand right beside the
        // column; separate branches on one side are still reached with a
        // retraction.
        let (across, inside, beside) = travels(&tree);
        assert!(across > 0 && inside > 0, "{across} {inside}");
        assert!(beside > 0, "{beside}");
    }

    #[test]
    fn support_travels_go_round_over_the_model_without_avoid_crossing_walls() {
        // Without `avoid_crossing_walls` a travel from one branch to
        // another whose straight line leaves the supports and the model
        // still goes round over them instead of retracting, if that takes
        // no longer than the retraction; travels of the model stay
        // straight.
        let (t, _) = tee_models();
        let settings = Settings {
            supports: true,
            support_style: SupportStyle::Tree,
            ..Settings::default()
        };
        assert!(!settings.avoid_crossing_walls);
        let toolpaths = generate(&t, &settings).unwrap();
        let mut routed = 0;
        for layer in &toolpaths.layers {
            for pair in layer.paths.windows(2) {
                let (previous, path) = (&pair[0], &pair[1]);
                if path.travel.is_empty() {
                    continue;
                }
                assert!(previous.kind == PathKind::Support && path.kind == PathKind::Support);
                assert!(path.travel_inside);
                let from = if previous.closed {
                    previous.points[0]
                } else {
                    previous.points[previous.points.len() - 1]
                };
                let mut way = vec![from];
                way.extend_from_slice(&path.travel);
                way.push(path.points[0]);
                let length: f64 = way.windows(2).map(|w| distance(w[0], w[1])).sum();
                let straight = distance(from, path.points[0]);
                assert!(length <= straight + retraction_travel(&settings) + 1e-9);
                routed += 1;
            }
        }
        assert!(routed > 0);
        // 150 mm/s travel, 0.8 mm retraction at 35 mm/s both ways.
        assert!((retraction_travel(&settings) - 150.0 * 1.6 / 35.0).abs() < 1e-9);
    }

    #[test]
    fn support_islands_of_one_group_follow_one_another() {
        // Three branches in a row, 4 mm apart; the first and the last are
        // joined over the model (group 0), the middle one stands alone in
        // the air. A retraction takes as long as 7 mm of travel, so the
        // last one comes before the middle one; without retraction the
        // nearest comes next.
        let ring = |x: f64| vec![[x, 0.0], [x + 1.0, 0.0], [x + 1.0, 1.0], [x, 1.0]];
        let order = |retraction: f64| {
            let islands = vec![
                (Some(0), vec![ring(0.0)], Vec::new()),
                (None, vec![ring(4.0)], Vec::new()),
                (Some(0), vec![ring(8.0)], Vec::new()),
            ];
            let mut paths = Vec::new();
            let mut position = [0.0, 0.0];
            let work = Work::Islands(islands, PathKind::Support, 0.1, retraction);
            push_work(work, &mut position, &mut paths, &NO_MARKS);
            paths
                .iter()
                .map(|path| path.points[0][0].floor() as i32 / 4)
                .collect::<Vec<_>>()
        };
        assert_eq!(order(7.0), [0, 2, 1]);
        assert_eq!(order(0.0), [0, 1, 2]);
    }

    /// The T of `supports_stand_under_overhangs`, and the same with a base
    /// under the column that the supports stand on (layers 11 to 58).
    fn tee_models() -> (Mesh, Mesh) {
        let mut t = Mesh::cuboid(10.0, 10.0, 10.0);
        t.translate([10.0, 0.0, 0.0]);
        let mut plate = Mesh::cuboid(30.0, 10.0, 2.0);
        plate.translate([0.0, 0.0, 10.0]);
        t.merge(&plate);
        let mut h = Mesh::cuboid(30.0, 10.0, 2.0);
        let mut column = Mesh::cuboid(10.0, 10.0, 10.0);
        column.translate([10.0, 0.0, 2.0]);
        h.merge(&column);
        plate.translate([0.0, 0.0, 2.0]);
        h.merge(&plate);
        (t, h)
    }

    /// The layers that have paths of `kind`.
    fn layers_with(toolpaths: &Toolpaths, kind: PathKind) -> Vec<usize> {
        (0..toolpaths.layers.len())
            .filter(|&i| toolpaths.layers[i].paths.iter().any(|p| p.kind == kind))
            .collect()
    }

    #[test]
    fn supports_may_have_a_width_of_their_own() {
        let (t, _) = tee_models();
        let settings = Settings {
            supports: true,
            ..Settings::default()
        };
        let plain = generate(&t, &settings).unwrap();
        let wide = generate(
            &t,
            &Settings {
                support_line_width: 0.6,
                ..settings.clone()
            },
        )
        .unwrap();
        let widths = |toolpaths: &Toolpaths, kind: PathKind| {
            let mut found: Vec<Option<f64>> = toolpaths
                .layers
                .iter()
                .flat_map(|l| &l.paths)
                .filter(|p| p.kind == kind)
                .map(|p| p.width)
                .collect();
            found.sort_by(|a, b| a.partial_cmp(b).unwrap());
            found.dedup();
            found
        };
        for kind in [PathKind::Support, PathKind::SupportInterface] {
            assert_eq!(widths(&plain, kind), [None]);
            assert_eq!(widths(&wide, kind), [Some(0.6)]);
        }
        assert_eq!(widths(&wide, PathKind::OuterWall), [None]);
        // The interface lines lie further apart for the wider line.
        let length = |toolpaths: &Toolpaths| -> f64 {
            toolpaths.layers[48]
                .paths
                .iter()
                .filter(|p| p.kind == PathKind::SupportInterface)
                .map(Path::length)
                .sum()
        };
        let ratio = length(&wide) / length(&plain);
        assert!((ratio - 0.45 / 0.6).abs() < 0.08, "{ratio}");
    }

    #[test]
    fn support_interfaces_are_a_line_type_of_their_own() {
        let (t, h) = tee_models();
        for style in [SupportStyle::Normal, SupportStyle::Tree] {
            let settings = Settings {
                supports: true,
                support_style: style,
                ..Settings::default()
            };
            // The two layers right under the empty layer below the plate
            // (layer 50) are the interface; everything below is support.
            let toolpaths = generate(&t, &settings).unwrap();
            let interface = layers_with(&toolpaths, PathKind::SupportInterface);
            assert_eq!(interface, [47, 48], "{style:?}");
            // The loops around the supports there are interface too, so
            // only interface touches the plate.
            assert_eq!(
                layers_with(&toolpaths, PathKind::Support),
                (0..47).collect::<Vec<usize>>(),
                "{style:?}"
            );
            // Its lines run across the whole overhang, left and right of
            // the column (x 105 to 115), and nowhere else.
            for &index in &interface {
                let points: Vec<Point> = toolpaths.layers[index]
                    .paths
                    .iter()
                    .filter(|p| p.kind == PathKind::SupportInterface)
                    .flat_map(|p| p.points.iter().copied())
                    .collect();
                for p in &points {
                    assert!((94.99..=125.01).contains(&p[0]), "{p:?}");
                    assert!(p[0] <= 105.0 - 0.4 || p[0] >= 115.0 + 0.4, "{p:?}");
                    assert!((104.99..=115.01).contains(&p[1]), "{p:?}");
                }
                assert!(points.iter().any(|p| p[0] < 100.0));
                assert!(points.iter().any(|p| p[0] > 120.0));
            }

            // The default spacing is two line widths; the lines and all
            // other paths stay where they were.
            let spaced = Settings {
                support_interface_spacing: 2.0 * settings.line_width,
                ..settings.clone()
            };
            assert_eq!(generate(&t, &spaced).unwrap(), toolpaths);
            // Without interface layers there are no interface lines.
            let none = Settings {
                support_interface_layers: 0,
                ..settings.clone()
            };
            let toolpaths = generate(&t, &none).unwrap();
            assert!(layers_with(&toolpaths, PathKind::SupportInterface).is_empty());

            // Bottom interfaces where the supports stand on the base: the
            // first two support layers above it, one empty layer up.
            let toolpaths = generate(&h, &settings).unwrap();
            assert_eq!(
                layers_with(&toolpaths, PathKind::SupportInterface),
                [57, 58],
                "{style:?}"
            );
            let bottom = Settings {
                support_bottom_interface_layers: 2,
                ..settings.clone()
            };
            let toolpaths = generate(&h, &bottom).unwrap();
            assert_eq!(
                layers_with(&toolpaths, PathKind::SupportInterface),
                [11, 12, 57, 58],
                "{style:?}"
            );
            assert_eq!(
                layers_with(&toolpaths, PathKind::Support),
                (13..57).collect::<Vec<usize>>(),
                "{style:?}"
            );
        }
    }

    #[test]
    fn support_interface_patterns() {
        let (t, _) = tee_models();
        let length = |settings: &Settings| -> f64 {
            generate(&t, settings).unwrap().layers[48]
                .paths
                .iter()
                .filter(|p| p.kind == PathKind::SupportInterface && !p.closed)
                .map(Path::length)
                .sum()
        };
        let lines = Settings {
            supports: true,
            ..Settings::default()
        };
        // A grid crosses lines in both directions: twice the line.
        let grid = Settings {
            support_interface_pattern: SupportInterfacePattern::Grid,
            ..lines.clone()
        };
        let ratio = length(&grid) / length(&lines);
        assert!((1.8..2.2).contains(&ratio), "{ratio}");
        // Twice the spacing, half the line.
        let sparse = Settings {
            support_interface_spacing: 4.0 * lines.line_width,
            ..lines.clone()
        };
        let ratio = length(&sparse) / length(&lines);
        assert!((0.4..0.6).contains(&ratio), "{ratio}");

        // Concentric loops are closed and lie inside the overhang, left and
        // right of the column, inside the loop around the support.
        let concentric = Settings {
            support_interface_pattern: SupportInterfacePattern::Concentric,
            ..lines.clone()
        };
        let toolpaths = generate(&t, &concentric).unwrap();
        assert_eq!(
            layers_with(&toolpaths, PathKind::SupportInterface),
            [47, 48]
        );
        let loops: Vec<&Path> = toolpaths.layers[48]
            .paths
            .iter()
            .filter(|p| p.kind == PathKind::SupportInterface)
            .collect();
        assert!(loops.len() >= 6, "{}", loops.len());
        // The support (a width away from the column) has its own loop half
        // a width inside its outline, interface too since it lies under
        // the plate; the first interface loop of the pattern lies half a
        // spacing (one width) further in.
        let gap = 0.45;
        let within = |path: &Path, inset: f64| {
            path.points.iter().all(|p| {
                let left = (95.0 + inset..=105.0 - gap - inset).contains(&p[0]);
                let right = (115.0 + gap + inset..=125.0 - inset).contains(&p[0]);
                (left || right) && (105.0 + inset..=115.0 - inset).contains(&p[1])
            })
        };
        let deep: Vec<&&Path> = loops
            .iter()
            .filter(|path| within(path, 0.5 * 0.45 + 0.45 - 0.06))
            .collect();
        for path in &loops {
            assert!(path.closed);
            assert!(within(path, 0.5 * 0.45 - 0.06));
        }
        assert_eq!(loops.len() - deep.len(), 2);
        assert!(deep.iter().any(|p| p.points[0][0] < 105.0));
        assert!(deep.iter().any(|p| p.points[0][0] > 115.0));
    }

    /// The points of the paths of `kinds` on `layer`.
    fn points_of(layer: &Layer, kinds: &[PathKind]) -> Vec<Point> {
        layer
            .paths
            .iter()
            .filter(|p| kinds.contains(&p.kind))
            .flat_map(|p| p.points.iter().copied())
            .collect()
    }

    /// Supports and their interfaces.
    const SUPPORT_KINDS: [PathKind; 2] = [PathKind::Support, PathKind::SupportInterface];

    /// The layers with support or interface paths.
    fn support_layers(toolpaths: &Toolpaths) -> Vec<usize> {
        (0..toolpaths.layers.len())
            .filter(|&i| !points_of(&toolpaths.layers[i], &SUPPORT_KINDS).is_empty())
            .collect()
    }

    #[test]
    fn support_gaps_can_be_chosen() {
        let (t, h) = tee_models();
        for style in [SupportStyle::Normal, SupportStyle::Tree] {
            let settings = Settings {
                supports: true,
                support_style: style,
                ..Settings::default()
            };
            // The defaults are one layer and one line width; asking for
            // them gives the same paths.
            let same = Settings {
                support_top_z_distance: settings.layer_height,
                support_bottom_z_distance: settings.layer_height,
                support_xy_distance: settings.line_width,
                ..settings.clone()
            };
            for model in [&t, &h] {
                assert_eq!(
                    generate(model, &same).unwrap(),
                    generate(model, &settings).unwrap(),
                    "{style:?}"
                );
            }

            // Two layers under the plate (layer 50) stay empty with a gap
            // of 0.4 mm, three with 0.5 mm (rounded), one with 0.1 mm (at
            // least one); the interface moves down with the supports.
            for (gap, last) in [(0.4, 47), (0.5, 46), (0.1, 48)] {
                let gapped = Settings {
                    support_top_z_distance: gap,
                    ..settings.clone()
                };
                let toolpaths = generate(&t, &gapped).unwrap();
                assert_eq!(
                    support_layers(&toolpaths),
                    (0..=last).collect::<Vec<usize>>(),
                    "{style:?} {gap}"
                );
                assert_eq!(
                    layers_with(&toolpaths, PathKind::SupportInterface),
                    [last - 1, last],
                    "{style:?} {gap}"
                );
            }

            // Standing on the base (layers 0 to 9) with a gap of 0.6 mm:
            // three empty layers above it instead of one.
            let raised = Settings {
                support_bottom_z_distance: 0.6,
                support_bottom_interface_layers: 2,
                ..settings.clone()
            };
            let toolpaths = generate(&h, &raised).unwrap();
            assert_eq!(
                support_layers(&toolpaths),
                (13..59).collect::<Vec<usize>>(),
                "{style:?}"
            );
            assert_eq!(
                layers_with(&toolpaths, PathKind::SupportInterface),
                [13, 14, 57, 58],
                "{style:?}"
            );

            // A wider gap to the sides: the supports keep 1 mm from the
            // column (x 105 to 115), measured to the middle of their
            // outermost lines half a line width further.
            let wide = Settings {
                support_xy_distance: 1.0,
                ..settings.clone()
            };
            let nearest = |settings: &Settings| -> f64 {
                let toolpaths = generate(&t, settings).unwrap();
                toolpaths.layers[..49]
                    .iter()
                    .flat_map(|layer| points_of(layer, &SUPPORT_KINDS))
                    .map(|p| (105.0 - p[0]).max(p[0] - 115.0))
                    .fold(f64::MAX, f64::min)
            };
            let (narrow, wide) = (nearest(&settings), nearest(&wide));
            let half = 0.5 * settings.line_width;
            assert!(narrow >= settings.line_width + half - 0.01, "{narrow}");
            assert!(wide >= 1.0 + half - 0.01, "{style:?} {wide}");
            if style == SupportStyle::Normal {
                // Straight columns shrink by exactly the difference.
                let shrunk = wide - narrow;
                assert!(
                    (shrunk - (1.0 - settings.line_width)).abs() < 0.02,
                    "{shrunk}"
                );
            }
        }
    }

    #[test]
    fn extruders_follow_one_another_by_the_least_purge() {
        let flush = vec![
            vec![0.0, 300.0, 50.0, 200.0],
            vec![300.0, 0.0, 300.0, 40.0],
            vec![50.0, 300.0, 0.0, 100.0],
            vec![200.0, 30.0, 100.0, 0.0],
        ];
        // From 0: 2 is cheapest, then 3 (100), then 1 (30).
        assert_eq!(printing_order(vec![0, 1, 2, 3], 0, &flush), [0, 2, 3, 1]);
        // The extruder in use goes first even when it is not the lowest.
        assert_eq!(printing_order(vec![0, 1, 2, 3], 3, &flush), [3, 1, 0, 2]);
        // Without purge volumes: the one in use, then ascending, as before.
        assert_eq!(printing_order(vec![0, 1, 2, 3], 2, &[]), [2, 0, 1, 3]);
        assert_eq!(printing_order(vec![1, 3], 0, &[]), [1, 3]);
    }

    #[test]
    fn interface_on_the_model_crosses_the_support_lines_above_it() {
        // A slab on a column over a base slab: the supports under the ends
        // of the top slab stand on the base.
        let mut mesh = Mesh::cuboid(40.0, 10.0, 2.0);
        let mut column = Mesh::cuboid(10.0, 10.0, 8.0);
        column.translate([15.0, 0.0, 2.0]);
        let mut top = Mesh::cuboid(40.0, 10.0, 2.0);
        top.translate([0.0, 0.0, 10.0]);
        mesh.merge(&column);
        mesh.merge(&top);
        for bottom in 1..=4 {
            let settings = Settings {
                supports: true,
                support_bottom_interface_layers: bottom,
                ..Settings::default()
            };
            let toolpaths = generate(&mesh, &settings).unwrap();
            // Whether the long segments of the lines of `kind` rise to the
            // right.
            let rising = |index: usize, kind: PathKind| -> Vec<bool> {
                toolpaths.layers[index]
                    .paths
                    .iter()
                    .filter(|p| p.kind == kind && !p.closed)
                    .flat_map(|p| p.points.windows(2))
                    .filter(|w| distance(w[0], w[1]) > 1.0)
                    .map(|w| (w[1][0] - w[0][0]) * (w[1][1] - w[0][1]) > 0.0)
                    .collect()
            };
            // The highest interface layer standing on the base.
            let highest = (0..toolpaths.layers.len())
                .filter(|&i| toolpaths.layers[i].z < 6.0)
                .filter(|&i| !rising(i, PathKind::SupportInterface).is_empty())
                .max()
                .unwrap();
            let support = rising(highest + 1, PathKind::Support);
            let interface = rising(highest, PathKind::SupportInterface);
            assert!(!support.is_empty(), "{bottom}");
            assert!(
                interface.iter().all(|&up| support.iter().all(|&s| s != up)),
                "{bottom}: {interface:?} {support:?}"
            );
        }
    }

    #[test]
    fn interface_lines_cross_from_layer_to_layer() {
        let (t, _) = tee_models();
        for layers in 2..=4 {
            let settings = Settings {
                supports: true,
                support_interface_layers: layers,
                ..Settings::default()
            };
            let toolpaths = generate(&t, &settings).unwrap();
            // Whether the long segments of the lines of `kind` rise to the
            // right.
            let rising = |index: usize, kind: PathKind| -> Vec<bool> {
                toolpaths.layers[index]
                    .paths
                    .iter()
                    .filter(|p| p.kind == kind && !p.closed)
                    .flat_map(|p| p.points.windows(2))
                    .filter(|w| distance(w[0], w[1]) > 1.0)
                    .map(|w| (w[1][0] - w[0][0]) * (w[1][1] - w[0][1]) > 0.0)
                    .collect()
            };
            // The support lines rise at 45 degrees.
            let lowest = 49 - layers as usize;
            let support = rising(lowest - 1, PathKind::Support);
            assert!(!support.is_empty() && support.iter().all(|&up| up));
            // The lowest interface layer crosses them at 135 degrees, and
            // every layer above it crosses the one below.
            for (depth, index) in (lowest..49).enumerate() {
                let lines = rising(index, PathKind::SupportInterface);
                assert!(!lines.is_empty(), "{layers} {index}");
                let up = depth % 2 == 1;
                assert!(lines.iter().all(|&u| u == up), "{layers} {index}");
            }
        }
    }

    /// The T of `supports_stand_under_overhangs` with `volumes` (in the
    /// coordinates of the model), centred on the bed.
    fn tee_with(volumes: Vec<SupportVolume>, settings: &Settings) -> (Toolpaths, Diagnostics) {
        let (t, _) = tee_models();
        let mut warnings = Diagnostics::new();
        let volumes = [volumes];
        let own = OwnSettings {
            support_volumes: &volumes,
            ..OwnSettings::default()
        };
        let toolpaths = generate_plate_with_own_settings(
            &[t],
            own,
            Placement::Centre,
            settings,
            &mut warnings,
            &AtomicBool::new(false),
            &Progress::new(),
        )
        .unwrap();
        (toolpaths, warnings)
    }

    /// A box from `lo` to `hi`.
    fn block(lo: [f64; 3], hi: [f64; 3]) -> Mesh {
        let mut mesh = Mesh::cuboid(hi[0] - lo[0], hi[1] - lo[1], hi[2] - lo[2]);
        mesh.translate(lo);
        mesh
    }

    #[test]
    fn top_surfaces_are_a_line_type_of_their_own() {
        // A plate 2 mm thick with a column on it, up to 6 mm.
        let mut mesh = block([0.0, 0.0, 0.0], [20.0, 20.0, 2.0]);
        mesh.merge(&block([5.0, 5.0, 2.0], [15.0, 15.0, 6.0]));
        let toolpaths = generate(&mesh, &Settings::default()).unwrap();
        let layers = &toolpaths.layers;
        let top = |index: usize| extruded_length(&layers[index], PathKind::TopSurface);
        let solid = |index: usize| extruded_length(&layers[index], PathKind::SolidInfill);
        // The plate's last layer: its top beside the column is surface,
        // the layer below it solid infill.
        let plate = layers.iter().rposition(|l| l.z < 2.0 + 1e-6).unwrap();
        assert!(top(plate) > 0.0 && solid(plate) == 0.0);
        assert!(top(plate - 1) == 0.0 && solid(plate - 1) > 0.0);
        // The column's last layer is all surface, the layers below it and
        // the plate's first layer have none.
        let last = layers.len() - 1;
        assert!(top(last) > 0.0 && solid(last) == 0.0);
        assert!(top(last - 1) == 0.0 && solid(last - 1) > 0.0);
        assert!(top(0) == 0.0 && extruded_length(&layers[0], PathKind::BottomSurface) > 0.0);
        // As much material as before: the surface only changes the type.
        let all = |index: usize| top(index) + solid(index);
        let column = 10.0 * 10.0 - 4.0 * 10.0;
        assert!(all(last) > 0.5 * column / 0.4, "{}", all(last));
    }

    #[test]
    fn checking_a_plate_reports_what_slicing_does() {
        let slice = |objects: &[Mesh], settings: &Settings| {
            let mut warnings = Diagnostics::new();
            let result = generate_plate_with_own_settings(
                objects,
                OwnSettings::default(),
                Placement::Centre,
                settings,
                &mut warnings,
                &AtomicBool::new(false),
                &Progress::new(),
            );
            (result.err().map(|e| e.to_string()), warnings)
        };
        let check = |objects: &[Mesh], settings: &Settings| {
            let mut warnings = Diagnostics::new();
            let result = check_plate(
                objects,
                OwnSettings::default(),
                Placement::Centre,
                settings,
                &mut warnings,
            );
            (result.err().map(|e| e.to_string()), warnings)
        };
        // A cube with a hole, one too large and an empty model.
        let mut holed = Mesh::cuboid(10.0, 10.0, 10.0);
        holed.triangles.remove(0);
        let small = Settings {
            bed_size_x: 5.0,
            ..Settings::default()
        };
        let cases = [
            (vec![holed], Settings::default()),
            (vec![Mesh::cuboid(10.0, 10.0, 10.0)], small),
            (vec![Mesh::default()], Settings::default()),
            (vec![Mesh::cuboid(10.0, 10.0, 0.1)], Settings::default()),
        ];
        for (number, (objects, settings)) in cases.iter().enumerate() {
            let (checked, early) = check(objects, settings);
            let (sliced, late) = slice(objects, settings);
            assert_eq!(checked, sliced, "case {number}");
            assert_eq!(early, late, "case {number}");
        }
        assert!(!check(&cases[0].0, &cases[0].1).1.is_empty());
        assert!(check(&cases[1].0, &cases[1].1).0.is_some());
        assert!(check(&cases[2].0, &cases[2].1).0.is_some());
        assert!(check(&cases[3].0, &cases[3].1).0.is_some());
    }

    #[test]
    fn layer_plan_leaves_the_raft_out_where_slicing_does() {
        let cube = Mesh::cuboid(20.0, 20.0, 10.0);
        let mut far = cube.clone();
        far.translate([60.0, 0.0, 0.0]);
        // Cuts the lowest millimetre of the first cube away.
        let mut below = Mesh::cuboid(30.0, 30.0, 6.0);
        below.translate([-5.0, -5.0, -5.0]);
        let negatives = [vec![below], Vec::new()];
        let rafted = Settings {
            raft_layers: 3,
            ..Settings::default()
        };
        let supported = Settings {
            supports: true,
            ..rafted.clone()
        };
        // The second cube with layers of its own makes a stack of its own.
        let fine = Settings {
            layer_height: 0.1,
            ..rafted.clone()
        };
        let layered = [None, Some(fine)];
        let one = std::slice::from_ref(&cube);
        let two = [cube.clone(), far];
        // Objects, the settings of their own and those of the plate.
        type Case<'a> = (&'a [Mesh], &'a [Option<Settings>], &'a Settings);
        let cases: [Case; 4] = [
            (one, &[], &rafted),
            (one, &[], &supported),
            (&two, &[], &rafted),
            (&two, &layered, &rafted),
        ];
        let mut bottoms = Vec::new();
        for (number, (objects, own, settings)) in cases.iter().enumerate() {
            let own = OwnSettings {
                objects: own,
                negatives: &negatives,
                ..OwnSettings::default()
            };
            let planned = plan_layers(
                objects,
                own,
                Placement::AsGiven,
                settings,
                &mut Diagnostics::new(),
            )
            .unwrap();
            let sliced = generate_plate_with_own_settings(
                objects,
                own,
                Placement::AsGiven,
                settings,
                &mut Diagnostics::new(),
                &AtomicBool::new(false),
                &Progress::new(),
            )
            .unwrap();
            let sliced: Vec<(f64, f64)> = sliced.layers.iter().map(|l| (l.z, l.height)).collect();
            let planned: Vec<(f64, f64)> = planned.iter().map(|l| (l.z, l.height)).collect();
            assert_eq!(planned, sliced, "case {number}");
            bottoms.push(planned.len());
        }
        // Alone and cut off the bed the cube gets no raft; supports down to
        // the bed, or a second cube standing there, bring it back.
        assert_eq!(bottoms[1], bottoms[0] + 3, "{bottoms:?}");
        assert_eq!(bottoms[2], bottoms[1], "{bottoms:?}");

        // Two stacks, both cut off the bed: no raft under either.
        let mut under = Mesh::cuboid(30.0, 30.0, 6.0);
        under.translate([55.0, -5.0, -5.0]);
        let negatives = [negatives[0].clone(), vec![under]];
        let own = OwnSettings {
            objects: &layered,
            negatives: &negatives,
            ..OwnSettings::default()
        };
        let planned = plan_layers(
            &two,
            own,
            Placement::AsGiven,
            &rafted,
            &mut Diagnostics::new(),
        )
        .unwrap();
        let sliced = generate_plate_with_own_settings(
            &two,
            own,
            Placement::AsGiven,
            &rafted,
            &mut Diagnostics::new(),
            &AtomicBool::new(false),
            &Progress::new(),
        )
        .unwrap();
        assert!((sliced.layers[0].height - rafted.first_layer_height).abs() < 1e-9);
        assert!((sliced.layers[0].z - rafted.first_layer_height).abs() < 1e-9);
        let sliced: Vec<(f64, f64)> = sliced.layers.iter().map(|l| (l.z, l.height)).collect();
        let planned: Vec<(f64, f64)> = planned.iter().map(|l| (l.z, l.height)).collect();
        assert_eq!(planned, sliced);
        assert!(!sliced.iter().any(|&(z, _)| z > 10.0 + 1e-9), "{sliced:?}");
    }

    #[test]
    fn layer_plan_equals_sliced_layers() {
        let (t, _) = tee_models();
        let mut far = Mesh::cuboid(10.0, 10.0, 6.0);
        far.translate([80.0, 0.0, 0.0]);
        let fine = Settings {
            layer_height: 0.1,
            ..Settings::default()
        };
        let own = [Some(fine), None];
        let ranges = [
            vec![HeightRange {
                from: 4.0,
                to: 6.0,
                values: vec![("layer_height".into(), "0.3".into())],
            }],
            Vec::new(),
        ];
        let cases: Vec<(Settings, bool, bool)> = vec![
            (Settings::default(), false, false),
            (
                Settings {
                    adaptive_layers: true,
                    ..Settings::default()
                },
                false,
                false,
            ),
            (Settings::default(), false, true),
            (Settings::default(), true, false),
            (
                Settings {
                    raft_layers: 3,
                    ..Settings::default()
                },
                true,
                false,
            ),
            (
                Settings {
                    sequential_print: true,
                    ..Settings::default()
                },
                true,
                false,
            ),
            (
                Settings {
                    spiral_vase: true,
                    ..Settings::default()
                },
                false,
                false,
            ),
        ];
        for (number, (settings, own_layers, ranged)) in cases.into_iter().enumerate() {
            let own = OwnSettings {
                objects: if own_layers { &own } else { &[] },
                ranges: if ranged { &ranges } else { &[] },
                ..OwnSettings::default()
            };
            let objects = [t.clone(), far.clone()];
            let mut sliced_warnings = Diagnostics::new();
            let sliced = generate_plate_with_own_settings(
                &objects,
                own,
                Placement::Centre,
                &settings,
                &mut sliced_warnings,
                &AtomicBool::new(false),
                &Progress::new(),
            )
            .unwrap();
            let mut warnings = Diagnostics::new();
            let plan = plan_layers(&objects, own, Placement::Centre, &settings, &mut warnings);
            let layers: Vec<PlannedLayer> = (sliced.layers.iter())
                .map(|l| PlannedLayer {
                    z: l.z,
                    height: l.height,
                })
                .collect();
            assert_eq!(plan.unwrap(), layers, "case {number}");
            // The warnings of planning are among those of slicing.
            for code in warnings.codes() {
                assert!(
                    sliced_warnings.codes().contains(&code),
                    "case {number}: {code}"
                );
            }
        }
    }

    #[test]
    fn painted_triangles_say_where_supports_go() {
        // The T with the underside of its plate (both overhangs) painted.
        let tee = |paint: SupportPaint, settings: &Settings| {
            let (mut t, _) = tee_models();
            for index in 0..t.triangles.len() {
                let corners = t.triangles[index].map(|v| t.vertices[v as usize]);
                let normal_down = {
                    let [a, b, c] = corners;
                    (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0]) < 0.0
                };
                if normal_down && corners.iter().all(|c| (c[2] - 10.0).abs() < 1e-9) {
                    t.set_support(index, paint);
                }
            }
            let mut warnings = Diagnostics::new();
            let toolpaths = generate_plate_with_own_settings(
                &[t],
                OwnSettings::default(),
                Placement::Centre,
                settings,
                &mut warnings,
                &AtomicBool::new(false),
                &Progress::new(),
            )
            .unwrap();
            (toolpaths, warnings)
        };
        let on = Settings {
            supports: true,
            ..Settings::default()
        };
        let (plain, _) = tee(SupportPaint::None, &on);
        assert!(!support_layers(&plain).is_empty());
        // Painted to block, the overhangs get none.
        let (blocked, _) = tee(SupportPaint::Block, &on);
        assert!(support_layers(&blocked).is_empty());
        // Painted to enforce, they get support without `supports` and
        // without a warning, as with the setting.
        let (enforced, warnings) = tee(SupportPaint::Enforce, &Settings::default());
        assert!(warnings.is_empty(), "{:?}", warnings.codes());
        assert_eq!(support_layers(&enforced), support_layers(&plain));
    }

    #[test]
    fn blockers_and_enforcers_say_where_supports_go() {
        // The plate of the T spans x 0 to 30 in the model (95 to 125 on
        // the bed), its column 10 to 20; the overhangs left and right of
        // it.
        let on = Settings {
            supports: true,
            ..Settings::default()
        };
        let sides = |toolpaths: &Toolpaths| -> (bool, bool) {
            let xs: Vec<f64> = toolpaths
                .layers
                .iter()
                .flat_map(|layer| points_of(layer, &SUPPORT_KINDS))
                .map(|p| p[0])
                .collect();
            (xs.iter().any(|&x| x < 105.0), xs.iter().any(|&x| x > 115.0))
        };
        let (plain, _) = tee_with(Vec::new(), &on);
        assert_eq!(plain, generate(&tee_models().0, &on).unwrap());
        assert_eq!(sides(&plain), (true, true));

        // A blocker around the left overhang takes its support away.
        let left = block([-1.0, -1.0, 9.0], [10.0, 11.0, 13.0]);
        let (blocked, warnings) = tee_with(vec![SupportVolume::blocker(left.clone())], &on);
        assert!(warnings.is_empty(), "{:?}", warnings.codes());
        assert_eq!(sides(&blocked), (false, true));
        assert_eq!(support_layers(&blocked), (0..49).collect::<Vec<usize>>());
        // So does one on the bed below it: no support passes through it.
        let low = block([2.0, 2.0, 0.0], [6.0, 8.0, 3.0]);
        let (below, _) = tee_with(vec![SupportVolume::blocker(low)], &on);
        // Whether a support line passes over it (x 97 to 101, y 107 to
        // 113 on the bed), a line width inside.
        let over_low = |toolpaths: &Toolpaths| {
            toolpaths.layers.iter().any(|layer| {
                layer
                    .paths
                    .iter()
                    .filter(|p| SUPPORT_KINDS.contains(&p.kind))
                    .flat_map(|p| p.points.windows(2))
                    .any(|w| {
                        (0..=20).any(|k| {
                            let t = f64::from(k) / 20.0;
                            let x = w[0][0] + t * (w[1][0] - w[0][0]);
                            let y = w[0][1] + t * (w[1][1] - w[0][1]);
                            (97.5..100.5).contains(&x) && (107.5..112.5).contains(&y)
                        })
                    })
            })
        };
        assert!(over_low(&plain));
        assert!(!over_low(&below));
        assert_eq!(sides(&below), (true, true));

        // Without supports an enforcer around the right overhang makes
        // supports there; the left one is still warned about.
        let off = Settings::default();
        let right = block([20.0, -1.0, 9.0], [31.0, 11.0, 13.0]);
        let (enforced, warnings) = tee_with(vec![SupportVolume::enforcer(right.clone())], &off);
        assert_eq!(sides(&enforced), (false, true));
        assert_eq!(support_layers(&enforced), (0..49).collect::<Vec<usize>>());
        assert_eq!(warnings.codes(), ["slicing.unsupported_overhangs"]);
        // Around both overhangs it supports what supports would, without
        // a warning.
        let both = block([-1.0, -1.0, 9.0], [31.0, 11.0, 13.0]);
        let (everywhere, warnings) = tee_with(vec![SupportVolume::enforcer(both.clone())], &off);
        assert!(warnings.is_empty(), "{:?}", warnings.codes());
        assert_eq!(support_layers(&everywhere), support_layers(&plain));
        assert_eq!(sides(&everywhere), (true, true));
        // Where a blocker overlaps an enforcer, the blocker counts.
        let (mixed, _) = tee_with(
            vec![SupportVolume::enforcer(both), SupportVolume::blocker(left)],
            &off,
        );
        assert_eq!(sides(&mixed), (false, true));
        // Vase mode leaves them out.
        let vase = Settings {
            spiral_vase: true,
            ..off.clone()
        };
        let (spiral, _) = tee_with(vec![SupportVolume::enforcer(right)], &vase);
        assert!(support_layers(&spiral).is_empty());
    }

    #[test]
    fn soluble_supports_touch_the_model() {
        let (t, h) = tee_models();
        for style in [SupportStyle::Normal, SupportStyle::Tree] {
            let settings = Settings {
                supports: true,
                support_style: style,
                support_soluble: true,
                ..Settings::default()
            };
            // No empty layer under the plate (layer 50): the interface is
            // right below it.
            let toolpaths = generate(&t, &settings).unwrap();
            assert_eq!(
                support_layers(&toolpaths),
                (0..50).collect::<Vec<usize>>(),
                "{style:?}"
            );
            assert_eq!(
                layers_with(&toolpaths, PathKind::SupportInterface),
                [48, 49],
                "{style:?}"
            );
            // The top layer is interface only, its loops included.
            assert!(
                toolpaths.layers[49]
                    .paths
                    .iter()
                    .all(|p| p.kind != PathKind::Support),
                "{style:?}"
            );
            // Nor any gap to the sides, not even the half line width that
            // the column carries of the plate itself: the outermost lines
            // and loops run half a line width from the column (x and y 105
            // to 115), on every layer up to the one right under the
            // plate. Branches may lean out of the plate's footprint, so
            // the distance is measured to the column all round.
            let nearest_on = |layers: &[Layer]| {
                layers
                    .iter()
                    .flat_map(|layer| points_of(layer, &SUPPORT_KINDS))
                    .map(|p| {
                        let dx = (105.0 - p[0]).max(p[0] - 115.0);
                        let dy = (105.0 - p[1]).max(p[1] - 115.0);
                        if dx > 0.0 && dy > 0.0 {
                            (dx * dx + dy * dy).sqrt()
                        } else {
                            dx.max(dy)
                        }
                    })
                    .fold(f64::MAX, f64::min)
            };
            let half = 0.5 * settings.line_width;
            for nearest in [
                nearest_on(&toolpaths.layers[..50]),
                nearest_on(&toolpaths.layers[49..50]),
            ] {
                assert!(
                    nearest > half - 0.02 && nearest < half + 0.02,
                    "{style:?} {nearest}"
                );
            }
            // Standing on the base (layers 0 to 9) right on top of it.
            let toolpaths = generate(&h, &settings).unwrap();
            assert_eq!(
                support_layers(&toolpaths),
                (10..60).collect::<Vec<usize>>(),
                "{style:?}"
            );
            // A gap asked for is still kept, rounded down to none where
            // it is less than half a layer.
            let gapped = Settings {
                support_top_z_distance: 0.4,
                support_bottom_z_distance: 0.05,
                ..settings.clone()
            };
            let toolpaths = generate(&h, &gapped).unwrap();
            assert_eq!(
                support_layers(&toolpaths),
                (10..58).collect::<Vec<usize>>(),
                "{style:?}"
            );
        }
    }

    #[test]
    fn supports_print_with_their_own_extruders() {
        let (t, _) = tee_models();
        let two = Settings {
            supports: true,
            support_soluble: true,
            extruder_count: 2,
            ..Settings::default()
        };
        // The extruders of every kind of path.
        let tools = |toolpaths: &Toolpaths, kinds: &[PathKind]| -> Vec<u32> {
            let mut tools: Vec<u32> = toolpaths
                .layers
                .iter()
                .flat_map(|layer| &layer.paths)
                .filter(|p| kinds.contains(&p.kind))
                .map(|p| p.extruder)
                .collect();
            tools.sort_unstable();
            tools.dedup();
            tools
        };
        let walls = [PathKind::OuterWall, PathKind::InnerWall];
        // By default everything prints with the first extruder and nothing
        // primes.
        let plain = generate(&t, &two).unwrap();
        assert_eq!(tools(&plain, &SUPPORT_KINDS), [0]);
        assert!(tools(&plain, &[PathKind::PrimeTower]).is_empty());

        // Supports with the second: the layers with supports change tools
        // and prime into the tower, up to the last one with supports.
        let second = Settings {
            support_extruder: 2,
            ..two.clone()
        };
        let toolpaths = generate(&t, &second).unwrap();
        assert_eq!(tools(&toolpaths, &SUPPORT_KINDS), [1]);
        assert_eq!(tools(&toolpaths, &walls), [0]);
        assert_eq!(support_layers(&toolpaths), support_layers(&plain));
        let towers = layers_with(&toolpaths, PathKind::PrimeTower);
        assert_eq!(towers, (0..50).collect::<Vec<usize>>());
        // Only the interface with the second: the supports below it and
        // the loops around them keep the first, the top layer has no
        // support lines of the first extruder touching the plate.
        let interface = Settings {
            support_soluble: false,
            support_interface_extruder: 2,
            ..two.clone()
        };
        let toolpaths = generate(&t, &interface).unwrap();
        assert_eq!(tools(&toolpaths, &[PathKind::Support]), [0]);
        assert_eq!(tools(&toolpaths, &[PathKind::SupportInterface]), [1]);
        let top = layers_with(&toolpaths, PathKind::SupportInterface);
        assert_eq!(top, [47, 48]);
        assert!(
            toolpaths.layers[48]
                .paths
                .iter()
                .all(|p| p.kind != PathKind::Support)
        );
        assert_eq!(
            layers_with(&toolpaths, PathKind::PrimeTower),
            (0..49).collect::<Vec<usize>>()
        );

        // An extruder the printer does not have is reported.
        let missing = Settings {
            support_extruder: 3,
            ..two.clone()
        };
        let mut warnings = Diagnostics::new();
        let toolpaths = generate_reporting(&t, &missing, &mut warnings).unwrap();
        assert_eq!(warnings.codes(), ["slicing.missing_support_extruder"]);
        assert_eq!(toolpaths, plain);
        // With one extruder the setting changes nothing.
        let one = Settings {
            extruder_count: 1,
            ..second
        };
        assert_eq!(
            generate(&t, &one).unwrap(),
            generate(
                &t,
                &Settings {
                    extruder_count: 1,
                    ..two
                }
            )
            .unwrap()
        );
    }

    #[test]
    fn support_gaps_follow_varying_layer_heights() {
        let (t, h) = tee_models();
        // The empty space between the top of the supports and the bottom
        // of the plate (at 10 mm), and between the base (2 mm) and the
        // bottom of the supports, by the tops of the layers.
        let gaps = |toolpaths: &Toolpaths, base: Option<f64>| -> (f64, f64) {
            let layers = &toolpaths.layers;
            let with = support_layers(toolpaths);
            let (first, last) = (with[0], with[with.len() - 1]);
            let plate = layers
                .iter()
                .position(|layer| layer.z - 0.5 * layer.height > 10.0 + base.unwrap_or(0.0))
                .unwrap();
            let top = layers[plate - 1].z - layers[last].z;
            let bottom = match base {
                Some(base) => layers[first].z - layers[first].height - base,
                None => 0.0,
            };
            (top, bottom)
        };
        for style in [SupportStyle::Normal, SupportStyle::Tree] {
            let settings = Settings {
                supports: true,
                support_style: style,
                adaptive_layers: true,
                min_layer_height: 0.07,
                max_layer_height: 0.3,
                support_top_z_distance: 0.6,
                support_bottom_z_distance: 0.6,
                ..Settings::default()
            };
            let toolpaths = generate(&t, &settings).unwrap();
            // The layers vary in height.
            let heights: Vec<f64> = toolpaths.layers.iter().map(|l| l.height).collect();
            assert!(heights[1..].iter().any(|&x| x != settings.layer_height));
            // As close as half the thickest layer allows.
            let (top, _) = gaps(&toolpaths, None);
            assert!((top - 0.6).abs() <= 0.151, "{style:?} top {top}");
            let toolpaths = generate(&h, &settings).unwrap();
            let (top, bottom) = gaps(&toolpaths, Some(2.0));
            assert!((top - 0.6).abs() <= 0.151, "{style:?} top {top}");
            // Branches may get past the base to the bed; columns stand on it.
            if style == SupportStyle::Normal {
                assert!((bottom - 0.6).abs() <= 0.151, "bottom {bottom}");
            }
        }
    }

    /// The T of `supports_stand_under_overhangs` twice, the second 40 mm
    /// further back, with `volumes` of the first, centred on the bed: the
    /// first at y 85 to 95, the second at y 125 to 135.
    fn two_tees_with(volumes: Vec<SupportVolume>, settings: &Settings) -> Toolpaths {
        let (t, _) = tee_models();
        let mut back = t.clone();
        back.translate([0.0, 40.0, 0.0]);
        let volumes = [volumes, Vec::new()];
        let own = OwnSettings {
            support_volumes: &volumes,
            ..OwnSettings::default()
        };
        generate_plate_with_own_settings(
            &[t, back],
            own,
            Placement::Centre,
            settings,
            &mut Diagnostics::new(),
            &AtomicBool::new(false),
            &Progress::new(),
        )
        .unwrap()
    }

    #[test]
    fn support_volumes_reach_only_their_own_object() {
        // Which of the four overhangs (left and right of both Ts) have
        // supports: front left, front right, back left, back right.
        let sides = |toolpaths: &Toolpaths| -> [bool; 4] {
            let points: Vec<Point> = toolpaths
                .layers
                .iter()
                .flat_map(|layer| points_of(layer, &SUPPORT_KINDS))
                .collect();
            let any = |left: bool, front: bool| {
                points.iter().any(|p| {
                    let side = if left { p[0] < 105.0 } else { p[0] > 115.0 };
                    side && (p[1] < 110.0) == front
                })
            };
            [
                any(true, true),
                any(false, true),
                any(true, false),
                any(false, false),
            ]
        };
        let on = Settings {
            supports: true,
            ..Settings::default()
        };
        assert_eq!(sides(&two_tees_with(Vec::new(), &on)), [true; 4]);
        // A blocker of the front T around the left overhangs of both, from
        // their bottom (10 mm) up, only takes away its own.
        let left = block([-1.0, -1.0, 10.0], [10.0, 51.0, 13.0]);
        let blocked = two_tees_with(vec![SupportVolume::blocker(left)], &on);
        assert_eq!(sides(&blocked), [false, true, true, true]);
        // Reaching 1 mm further down, into the space of the supports, it
        // takes the other one's away too: no support passes through it.
        for style in [SupportStyle::Normal, SupportStyle::Tree] {
            let settings = Settings {
                support_style: style,
                ..on.clone()
            };
            let lower = block([-1.0, -1.0, 9.0], [10.0, 51.0, 13.0]);
            let blocked = two_tees_with(vec![SupportVolume::blocker(lower)], &settings);
            assert_eq!(sides(&blocked), [false, true, false, true], "{style:?}");
        }
        // An enforcer of the front T over the right overhangs of both,
        // without supports, only supports its own.
        let right = block([20.0, -1.0, 9.0], [31.0, 51.0, 13.0]);
        let enforced = two_tees_with(vec![SupportVolume::enforcer(right)], &Settings::default());
        assert_eq!(sides(&enforced), [false, true, false, false]);
    }

    #[test]
    fn no_column_passes_through_a_blocker_of_another_object() {
        // A blocker of the front T on the bed under the outer half of the
        // back T's left overhang (x 94 to 100, y 124 to 136 on the bed),
        // up to 4 mm (layer 19): the outer half gets no column through it,
        // the inner half still has its columns.
        let on = Settings {
            supports: true,
            ..Settings::default()
        };
        let low = block([-1.0, 39.0, 0.0], [5.0, 51.0, 4.0]);
        let toolpaths = two_tees_with(vec![SupportVolume::blocker(low)], &on);
        let inside = |p: &Point| p[0] < 99.8 && (124.2..135.8).contains(&p[1]);
        for (index, layer) in toolpaths.layers.iter().enumerate() {
            let points = points_of(layer, &SUPPORT_KINDS);
            assert!(!points.iter().any(inside), "layer {index}");
        }
        let back_left = |index: usize| {
            points_of(&toolpaths.layers[index], &SUPPORT_KINDS)
                .iter()
                .any(|p| p[0] < 105.0 && p[1] > 120.0)
        };
        assert!(back_left(0) && back_left(30) && back_left(48));
    }

    #[test]
    fn tree_branches_keep_out_of_blockers() {
        // A blocker on the bed under the outer half of the left overhang
        // (x 95 to 100 on the bed), up to 4 mm (layer 19): the overhang
        // above it gets no support, the inner half does, and its branches
        // get down to the bed around the blocker, not through it.
        let tree = Settings {
            supports: true,
            support_style: SupportStyle::Tree,
            ..Settings::default()
        };
        let low = block([-1.0, -1.0, 0.0], [5.0, 11.0, 4.0]);
        let (toolpaths, _) = tee_with(vec![SupportVolume::blocker(low)], &tree);
        let inside = |p: &Point| p[0] < 100.0 && (104.0..116.0).contains(&p[1]);
        for (index, layer) in toolpaths.layers[..20].iter().enumerate() {
            let points = points_of(layer, &SUPPORT_KINDS);
            assert!(!points.iter().any(inside), "layer {index}");
        }
        let left = |index: usize| {
            points_of(&toolpaths.layers[index], &SUPPORT_KINDS)
                .iter()
                .any(|p| p[0] < 105.0)
        };
        assert!(left(0) && left(30) && left(48));
    }

    #[test]
    fn wall_order_can_be_chosen() {
        let first_wall = |order| {
            let mut settings = Settings::default();
            settings.wall_order = order;
            settings.skirt_loops = 0;
            let toolpaths = generate(&Mesh::cuboid(20.0, 20.0, 1.0), &settings).unwrap();
            let kinds: Vec<PathKind> = toolpaths.layers[0].paths.iter().map(|p| p.kind).collect();
            assert!(kinds.contains(&PathKind::OuterWall) && kinds.contains(&PathKind::InnerWall));
            kinds[0]
        };
        assert_eq!(first_wall(WallOrder::InnerOuter), PathKind::InnerWall);
        assert_eq!(first_wall(WallOrder::OuterInner), PathKind::OuterWall);
    }

    #[test]
    fn brims_go_outside_inside_holes_or_at_corners() {
        // A 20 mm square frame round a 10 mm square hole.
        let mut mesh = Mesh::cuboid(20.0, 5.0, 1.0);
        for (x, y, at) in [
            (20.0, 5.0, [0.0, 15.0]),
            (5.0, 10.0, [0.0, 5.0]),
            (5.0, 10.0, [15.0, 5.0]),
        ] {
            let mut bar = Mesh::cuboid(x, y, 1.0);
            bar.translate([at[0], at[1], 0.0]);
            mesh.merge(&bar);
        }
        let gapped = |brim_type: BrimType, brim_object_gap: f64| -> Vec<Path> {
            let settings = Settings {
                brim_width: 3.0,
                brim_type,
                brim_object_gap,
                ..Settings::default()
            };
            let toolpaths = generate(&mesh, &settings).unwrap();
            let first = &toolpaths.layers[0];
            // Where the model's corner lies on the bed.
            let walls = first.paths.iter().filter(|p| p.kind == PathKind::OuterWall);
            let points: Vec<Point> = walls.flat_map(|p| p.points.clone()).collect();
            let low = |axis: usize| points.iter().map(|p| p[axis]).fold(f64::INFINITY, f64::min);
            let origin = [low(0) - 0.225, low(1) - 0.225];
            first
                .paths
                .iter()
                .filter(|p| p.kind == PathKind::Brim)
                .map(|p| Path {
                    points: p
                        .points
                        .iter()
                        .map(|q| [q[0] - origin[0], q[1] - origin[1]])
                        .collect(),
                    ..p.clone()
                })
                .collect()
        };
        let brim = |brim_type: BrimType| gapped(brim_type, 0.0);
        let in_hole = |p: &Point| (5.0..15.0).contains(&p[0]) && (5.0..15.0).contains(&p[1]);
        let outside = |p: &Point| !(0.0..=20.0).contains(&p[0]) || !(0.0..=20.0).contains(&p[1]);
        let loops = 7; // 3 mm of 0.45 mm lines
        let outer = brim(BrimType::Outer);
        assert_eq!(outer.len(), loops);
        assert!(outer.iter().flat_map(|p| &p.points).all(outside));
        let inner = brim(BrimType::Inner);
        assert_eq!(inner.len(), loops);
        assert!(inner.iter().flat_map(|p| &p.points).all(in_hole));
        assert_eq!(brim(BrimType::OuterAndInner).len(), 2 * loops);
        // A gap keeps the brim off the model, outside and in the holes.
        let away = |p: &Point, gap: f64| {
            let (x, y) = (p[0], p[1]);
            let (dx, dy) = ((-x).max(x - 20.0).max(0.0), (-y).max(y - 20.0).max(0.0));
            let off_outside = (dx * dx + dy * dy).sqrt();
            let off_hole = (x - 5.0).min(15.0 - x).min(y - 5.0).min(15.0 - y);
            off_outside.max(off_hole) >= gap + 0.225 - 0.01
        };
        let both = gapped(BrimType::OuterAndInner, 1.0);
        assert_eq!(both.len(), 2 * loops);
        assert!(both.iter().flat_map(|p| &p.points).all(|p| away(p, 1.0)));
        // Ears only round the four corners of the outside.
        let ears = brim(BrimType::Ears);
        let corners = [[0.0, 0.0], [20.0, 0.0], [20.0, 20.0], [0.0, 20.0]];
        let near = |p: &Point, c: &Point| distance(*p, *c) <= 3.0 + 0.45 + 0.01;
        assert!(
            ears.iter()
                .flat_map(|p| &p.points)
                .all(|p| outside(p) && corners.iter().any(|c| near(p, c)))
        );
        for c in &corners {
            assert!(ears.iter().any(|p| p.points.iter().any(|q| near(q, c))));
        }
        let length = |paths: &[Path]| paths.iter().map(Path::length).sum::<f64>();
        assert!(length(&ears) < 0.5 * length(&outer));
    }

    #[test]
    fn brim_and_skirt() {
        let mut settings = Settings::default();
        settings.brim_width = 2.25;
        settings.skirt_loops = 1;
        let toolpaths = generate(&Mesh::cuboid(10.0, 10.0, 1.0), &settings).unwrap();
        let first = &toolpaths.layers[0];
        assert_eq!(
            first
                .paths
                .iter()
                .filter(|p| p.kind == PathKind::Brim)
                .count(),
            5
        );
        assert_eq!(
            first
                .paths
                .iter()
                .filter(|p| p.kind == PathKind::Skirt)
                .count(),
            1
        );
        assert!(
            toolpaths.layers[1]
                .paths
                .iter()
                .all(|p| p.kind != PathKind::Brim)
        );
    }

    /// The extent of every skirt line on the first layer.
    fn skirt_extent(toolpaths: &Toolpaths) -> Option<([f64; 2], [f64; 2])> {
        let points = toolpaths.layers[0]
            .paths
            .iter()
            .filter(|path| path.kind == PathKind::Skirt)
            .flat_map(|path| path.points.iter().copied())
            .collect::<Vec<_>>();
        points.iter().fold(None, |extent, p| {
            let (min, max) = extent.unwrap_or((*p, *p));
            Some((
                [min[0].min(p[0]), min[1].min(p[1])],
                [max[0].max(p[0]), max[1].max(p[1])],
            ))
        })
    }

    #[test]
    fn skirt_loops_that_leave_the_bed_are_not_printed() {
        let mut settings = Settings::default();
        settings.skirt_loops = 2;
        settings.skirt_distance = 3.0;
        let bed = settings.bed_size_x;

        // A cube 1.5 mm from every edge: neither loop fits beside it.
        let mut diagnostics = Diagnostics::new();
        let mesh = Mesh::cuboid(bed - 3.0, bed - 3.0, 1.0);
        let toolpaths = generate_reporting(&mesh, &settings, &mut diagnostics).unwrap();
        assert_eq!(skirt_extent(&toolpaths), None);
        assert_eq!(diagnostics.codes(), ["slicing.skirt_off_bed"]);

        // 3.4 mm from every edge: the inner loop (3.2 mm from the cube)
        // fits, the outer one (3.6 mm) does not.
        let mut diagnostics = Diagnostics::new();
        let mesh = Mesh::cuboid(bed - 6.8, bed - 6.8, 1.0);
        let toolpaths = generate_reporting(&mesh, &settings, &mut diagnostics).unwrap();
        let (min, max) = skirt_extent(&toolpaths).unwrap();
        assert!(min[0] >= 0.0 && min[1] >= 0.0 && max[0] <= bed && max[1] <= settings.bed_size_y);
        assert_eq!(
            toolpaths.layers[0]
                .paths
                .iter()
                .filter(|p| p.kind == PathKind::Skirt)
                .count(),
            1
        );
        assert_eq!(diagnostics.codes(), ["slicing.skirt_off_bed"]);

        // Plenty of room: both loops, no warning.
        let mut diagnostics = Diagnostics::new();
        let toolpaths =
            generate_reporting(&Mesh::cuboid(20.0, 20.0, 1.0), &settings, &mut diagnostics)
                .unwrap();
        assert!(skirt_extent(&toolpaths).is_some());
        assert!(diagnostics.codes().is_empty());
    }

    #[test]
    fn errors() {
        let settings = Settings::default();
        assert_eq!(
            generate(&Mesh::default(), &settings),
            Err(FdmError::EmptyModel)
        );
        assert!(matches!(
            generate(&Mesh::cuboid(300.0, 10.0, 10.0), &settings),
            Err(FdmError::TooLarge { .. })
        ));
        assert_eq!(
            generate(&Mesh::cuboid(10.0, 10.0, 0.1), &settings),
            Err(FdmError::NothingToPrint)
        );
    }

    /// Material a layer deposits per millimetre of height, in mm².
    fn deposited_area(layer: &Layer, settings: &Settings) -> f64 {
        layer
            .paths
            .iter()
            .map(|p| p.length() * p.width.unwrap_or(settings.line_width))
            .sum()
    }

    #[test]
    fn thin_fin_gets_a_line_on_every_layer() {
        // A fin 0.3 mm thick on a plate 1 mm thick.
        let mut mesh = Mesh::cuboid(20.0, 20.0, 1.0);
        let mut fin = Mesh::cuboid(20.0, 0.3, 5.0);
        fin.translate([0.0, 10.0, 1.0]);
        mesh.merge(&fin);
        let settings = Settings::default();
        let mut diagnostics = Diagnostics::new();
        let toolpaths = generate_reporting(&mesh, &settings, &mut diagnostics).unwrap();
        assert!(diagnostics.is_empty(), "{:?}", diagnostics.codes());
        let fin_layers: Vec<&Layer> = toolpaths.layers.iter().filter(|l| l.z > 1.01).collect();
        assert_eq!(fin_layers.len(), 25);
        for layer in fin_layers {
            let [line] = layer.paths.as_slice() else {
                panic!("z {}: {} paths", layer.z, layer.paths.len());
            };
            assert_eq!(line.kind, PathKind::OuterWall);
            assert!(!line.closed);
            assert!(line.length() > 19.0, "{}", line.length());
            // Along the middle of the fin, which spans Y 110 to 110.3 on
            // the bed. The ends may bend off by a few hundredths.
            let mid = line.points[line.points.len() / 2][1];
            assert!((mid - 110.15).abs() < 0.01, "{mid}");
            assert!(line.points.iter().all(|p| (p[1] - 110.15).abs() < 0.05));
            let width = line.width.unwrap();
            assert!((0.25..0.35).contains(&width), "{width}");
            let ratio = deposited_area(layer, &settings) / (20.0 * 0.3);
            assert!((ratio - 1.0).abs() < 0.25, "z {}: {ratio}", layer.z);
        }
    }

    #[test]
    fn arachne_spreads_thin_walls_over_its_lines() {
        // Walls 0.8, 1.0 and 1.3 mm thick, with lines of 0.45 mm: classic
        // walls leave a narrow line along the middle or none fits at all;
        // Arachne makes two or three lines as wide as the thickness needs.
        let wall_paths = |thickness: f64, generator: WallGenerator| -> Vec<Path> {
            let wall = Mesh::cuboid(20.0, thickness, 2.0);
            let settings = Settings {
                wall_generator: generator,
                ..Settings::default()
            };
            let toolpaths = generate(&wall, &settings).unwrap();
            (toolpaths.layers[5].paths.iter())
                .filter(|p| {
                    matches!(
                        p.kind,
                        PathKind::OuterWall | PathKind::InnerWall | PathKind::GapFill
                    )
                })
                .cloned()
                .collect()
        };
        let width = Settings::default().line_width;
        let area = |paths: &[Path]| -> f64 {
            (paths.iter())
                .map(|p| p.length() * p.width.unwrap_or(width))
                .sum()
        };
        for (thickness, lines) in [(0.8, 2), (1.0, 2), (1.3, 3)] {
            let arachne = wall_paths(thickness, WallGenerator::Arachne);
            let bead = thickness / lines as f64;
            for path in &arachne {
                let w = path.width.unwrap_or(width);
                assert!((w - bead).abs() < 0.02, "{thickness}: {w} {arachne:?}");
            }
            // One loop around the strip, with a line along the middle for
            // an odd number.
            assert_eq!(arachne.iter().filter(|p| p.closed).count(), 1);
            assert_eq!(arachne.len(), 1 + lines % 2, "{thickness}: {arachne:?}");
            // As much material as the strip holds.
            let full = 20.0 * thickness;
            let ratio = area(&arachne) / full;
            assert!((ratio - 1.0).abs() < 0.08, "{thickness}: {ratio}");
            let classic = wall_paths(thickness, WallGenerator::Classic);
            assert!(
                classic
                    .iter()
                    .all(|p| p.width.is_none_or(|w| (w - bead).abs() > 0.02))
            );
        }
    }

    #[test]
    fn thin_ring_gets_a_closed_line() {
        let ring = slicer_core::primitives::tube(10.0, 9.7, 2.0, 96);
        let settings = Settings::default();
        let toolpaths = generate(&ring, &settings).unwrap();
        let expected = std::f64::consts::PI * (10.0 * 10.0 - 9.7 * 9.7);
        for layer in &toolpaths.layers[1..] {
            let lines: Vec<&Path> = layer
                .paths
                .iter()
                .filter(|p| p.kind == PathKind::OuterWall)
                .collect();
            let [line] = lines.as_slice() else {
                panic!("z {}: {} walls", layer.z, lines.len());
            };
            assert!(line.closed && line.width.is_some());
            let ratio = deposited_area(layer, &settings) / expected;
            assert!((ratio - 1.0).abs() < 0.1, "z {}: {ratio}", layer.z);
        }
    }

    /// A rectangle `width` wide round the segment from `a` to `b`.
    fn strip(a: Point, b: Point, width: f64) -> Contour {
        let d = distance(a, b);
        let (nx, ny) = (
            -(b[1] - a[1]) / d * width / 2.0,
            (b[0] - a[0]) / d * width / 2.0,
        );
        vec![
            [a[0] - nx, a[1] - ny],
            [b[0] - nx, b[1] - ny],
            [b[0] + nx, b[1] + ny],
            [a[0] + nx, a[1] + ny],
        ]
    }

    /// Y, T and X of strips `width` wide and 8 mm long, meeting at the
    /// origin, with the number of their arms.
    fn branching_shapes(width: f64) -> Vec<(Shapes, usize)> {
        let s = std::f64::consts::FRAC_1_SQRT_2 * 8.0;
        let join = |strips: &[Contour]| {
            strips.iter().fold(Vec::new(), |shapes, strip| {
                polygon::union(&shapes, &polygon::from_loops(std::slice::from_ref(strip)))
            })
        };
        vec![
            (
                join(&[
                    strip([0.0, 0.0], [0.0, -8.0], width),
                    strip([0.0, 0.0], [s, s], width),
                    strip([0.0, 0.0], [-s, s], width),
                ]),
                3,
            ),
            (
                join(&[
                    strip([-8.0, 0.0], [8.0, 0.0], width),
                    strip([0.0, 0.0], [0.0, -8.0], width),
                ]),
                3,
            ),
            (
                join(&[
                    strip([-8.0, 0.0], [8.0, 0.0], width),
                    strip([0.0, -8.0], [0.0, 8.0], width),
                ]),
                4,
            ),
        ]
    }

    /// The points where three or more of `lines` end.
    fn forks(lines: &[(Vec<Point>, bool)]) -> Vec<Point> {
        let ends: Vec<Point> = lines
            .iter()
            .filter(|(_, closed)| !closed)
            .flat_map(|(p, _)| [p[0], p[p.len() - 1]])
            .collect();
        let mut forks: Vec<Point> = ends
            .iter()
            .filter(|p| ends.iter().filter(|q| q == p).count() >= 3)
            .copied()
            .collect();
        forks.sort_by(|a, b| a[0].total_cmp(&b[0]).then(a[1].total_cmp(&b[1])));
        forks.dedup();
        forks
    }

    #[test]
    fn branching_regions_get_branched_lines() {
        let width = 0.45;
        for thickness in [0.4, 0.6, 0.8] {
            for (shape, arms) in branching_shapes(thickness) {
                let (lines, regions) = centre_lines(shape.clone(), width);
                assert_eq!(regions.len(), 1);
                // Every arm has its line, which may change width on the way;
                // all of them meet in one point.
                let ends: Vec<(Vec<Point>, bool)> =
                    lines.iter().map(|(p, c, _)| (p.clone(), *c)).collect();
                let forks = forks(&ends);
                let [fork] = forks.as_slice() else {
                    panic!("{thickness}: forks {forks:?}");
                };
                let at_fork = lines
                    .iter()
                    .filter(|(p, _, _)| p[0] == *fork || p[p.len() - 1] == *fork)
                    .count();
                assert_eq!(at_fork, arms, "{thickness}");
                assert!(distance(*fork, [0.0, 0.0]) < 0.2 * thickness, "{fork:?}");
                let total: f64 = lines.iter().map(|(p, c, _)| line_length(p, *c)).sum();
                assert!(total > arms as f64 * 7.5, "{thickness}: {total}");
                // Along the arms, as wide as the region.
                for (points, _, w) in &lines {
                    if line_length(points, false) > 4.0 {
                        assert!((w - thickness).abs() < 0.03, "{thickness}: {w}");
                    }
                }
                let deposit: f64 = lines.iter().map(|(p, c, w)| line_length(p, *c) * w).sum();
                let ratio = deposit / polygon::area(&shape);
                assert!((ratio - 1.0).abs() < 0.01, "{thickness}: {ratio}");
            }
        }
    }

    #[test]
    fn branching_thin_wall_prints_branched() {
        // A Y of 0.6 mm walls, 2 mm high.
        let (shapes, _) = branching_shapes(0.6).remove(0);
        let contour = shapes[0][0].clone();
        let area = polygon::area(&shapes);
        let mesh = slicer_core::primitives::extrude(&contour, [0.0, 0.0], 2.0, 1, 0.0);
        let settings = Settings::default();
        let toolpaths = generate(&mesh, &settings).unwrap();
        for layer in &toolpaths.layers[1..] {
            let lines: Vec<(Vec<Point>, bool)> = layer
                .paths
                .iter()
                .filter(|p| p.kind == PathKind::OuterWall)
                .map(|p| (p.points.clone(), p.closed))
                .collect();
            assert!(lines.len() >= 3 && lines.iter().all(|(_, closed)| !closed));
            assert_eq!(forks(&lines).len(), 1, "z {}", layer.z);
            let ratio = deposited_area(layer, &settings) / area;
            assert!((ratio - 1.0).abs() < 0.02, "z {}: {ratio}", layer.z);
        }
    }

    #[test]
    fn fuzzy_skin_roughens_the_outer_wall_only() {
        let mesh = Mesh::cuboid(20.0, 20.0, 1.0);
        let plain = Settings {
            skirt_loops: 0,
            ..Settings::default()
        };
        let fuzzy = Settings {
            fuzzy_skin: true,
            ..plain.clone()
        };
        let (a, b) = (
            generate(&mesh, &plain).unwrap(),
            generate(&mesh, &fuzzy).unwrap(),
        );
        assert_eq!(a.layers[0], b.layers[0], "the first layer stays smooth");
        let outer = |t: &Toolpaths, layer: usize| -> Vec<Point> {
            t.layers[layer]
                .paths
                .iter()
                .filter(|p| p.kind == PathKind::OuterWall)
                .flat_map(|p| p.points.clone())
                .collect()
        };
        let (smooth, rough) = (outer(&a, 2), outer(&b, 2));
        // A point about every 0.8 mm round the 19.55 mm square.
        assert!(rough.len() > 90 && smooth.len() < 10, "{}", rough.len());
        // Within 0.15 mm of the smooth square, both ways.
        let (lo, hi) = (110.0 - 10.0 + 0.225, 110.0 + 10.0 - 0.225);
        let edge = |p: &Point| {
            [p[0] - lo, hi - p[0], p[1] - lo, hi - p[1]]
                .into_iter()
                .map(f64::abs)
                .fold(f64::INFINITY, f64::min)
        };
        assert!(rough.iter().all(|p| edge(p) <= 0.15 + 1e-9));
        assert!(rough.iter().any(|p| edge(p) > 0.05));
        // The same every time, and inner walls untouched.
        assert_eq!(generate(&mesh, &fuzzy).unwrap(), b);
        let inner = |t: &Toolpaths| {
            t.layers[2]
                .paths
                .iter()
                .filter(|p| p.kind == PathKind::InnerWall)
                .map(|p| p.points.clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(inner(&a), inner(&b));
    }

    #[test]
    fn elephant_foot_compensation_shrinks_the_first_layer() {
        let mesh = Mesh::cuboid(20.0, 20.0, 1.0);
        let outer_min_x = |toolpaths: &Toolpaths, layer: usize| {
            toolpaths.layers[layer]
                .paths
                .iter()
                .filter(|p| p.kind == PathKind::OuterWall)
                .flat_map(|p| p.points.iter().map(|q| q[0]))
                .fold(f64::INFINITY, f64::min)
        };
        let plain = Settings {
            skirt_loops: 0,
            ..Settings::default()
        };
        let shrunk = Settings {
            elephant_foot_compensation: 0.3,
            ..plain.clone()
        };
        let (a, b) = (
            generate(&mesh, &plain).unwrap(),
            generate(&mesh, &shrunk).unwrap(),
        );
        assert!((outer_min_x(&b, 0) - outer_min_x(&a, 0) - 0.3).abs() < 1e-6);
        assert_eq!(outer_min_x(&b, 1), outer_min_x(&a, 1));
        assert_eq!(a.layers[1..], b.layers[1..]);
    }

    #[test]
    fn walls_do_not_fold_back_onto_themselves() {
        let settings = Settings::default();
        // 0.65 mm, about 1.4 line widths: one line of that width, not a wall
        // loop whose sides overlap; 1.6 mm: two walls would leave 0.25 mm
        // for the second one, which becomes a line of 0.7 mm instead.
        for (thickness, kind) in [(0.65, PathKind::OuterWall), (1.6, PathKind::GapFill)] {
            let toolpaths = generate(&Mesh::cuboid(20.0, thickness, 2.0), &settings).unwrap();
            for layer in &toolpaths.layers[1..] {
                let lines: Vec<&Path> = layer.paths.iter().filter(|p| p.kind == kind).collect();
                let [line] = lines.as_slice() else {
                    panic!("{thickness} z {}: {} lines", layer.z, lines.len());
                };
                // It ends where the region gets narrower than half a line
                // width, a quarter width before the end of the region.
                let length = 20.0 - if kind == PathKind::GapFill { 0.9 } else { 0.0 };
                let short = length - line.length();
                assert!(!line.closed && (0.2..0.25).contains(&short), "{short}");
                let width = line.width.unwrap();
                assert!(width > settings.line_width, "{thickness}: {width}");
                let ratio = deposited_area(layer, &settings) / (20.0 * thickness);
                assert!(
                    (ratio - 1.0).abs() < 0.1,
                    "{thickness} z {}: {ratio}",
                    layer.z
                );
            }
        }
        // Exactly two widths: the sides of the loop just touch.
        let toolpaths = generate(&Mesh::cuboid(20.0, 0.9, 2.0), &settings).unwrap();
        assert!(
            toolpaths
                .layers
                .iter()
                .flat_map(|l| &l.paths)
                .all(|p| p.closed && p.width.is_none())
        );
        // A square with a tab of 0.65 mm in the same layers: the square keeps
        // its wall loops, the tab gets a line of its own.
        let outline = [
            [0.0, 0.0],
            [10.0, 0.0],
            [10.0, 5.0],
            [20.0, 5.0],
            [20.0, 5.65],
            [10.0, 5.65],
            [10.0, 10.0],
            [0.0, 10.0],
        ];
        let mesh = slicer_core::primitives::extrude(&outline, [0.0, 0.0], 2.0, 1, 0.0);
        let toolpaths = generate(&mesh, &settings).unwrap();
        let alone = generate(&Mesh::cuboid(10.0, 10.0, 2.0), &settings).unwrap();
        for (layer, alone) in toolpaths.layers.iter().zip(&alone.layers).skip(1) {
            let tab: Vec<&Path> = layer
                .paths
                .iter()
                .filter(|p| p.kind == PathKind::OuterWall && p.width.is_some())
                .collect();
            let [tab] = tab.as_slice() else {
                panic!(
                    "z {}: {} tab lines {:?}",
                    layer.z,
                    tab.len(),
                    tab.iter()
                        .map(|p| (p.points.clone(), p.width))
                        .collect::<Vec<_>>()
                );
            };
            // The tab spans Y 110 to 110.65 on the bed.
            assert!(tab.points.iter().all(|p| p[1] > 109.9 && p[1] < 110.75));
            assert!(tab.length() > 9.0, "{}", tab.length());
            // Without the tab's line, the square gets as much as before.
            let square = deposited_area(layer, &settings) - tab.length() * tab.width.unwrap();
            let ratio = square / deposited_area(alone, &settings);
            assert!((ratio - 1.0).abs() < 0.05, "z {}: {ratio}", layer.z);
        }
    }

    #[test]
    fn gaps_between_walls_are_filled() {
        // 1.2 mm leaves a strip of 0.3 mm between the two sides of the
        // outer wall, too narrow for the second wall.
        let settings = Settings::default();
        let toolpaths = generate(&Mesh::cuboid(20.0, 1.2, 2.0), &settings).unwrap();
        for layer in &toolpaths.layers[1..] {
            let gaps: Vec<&Path> = layer
                .paths
                .iter()
                .filter(|p| p.kind == PathKind::GapFill)
                .collect();
            let [gap] = gaps.as_slice() else {
                panic!("z {}: {} gap lines", layer.z, gaps.len());
            };
            assert!(gap.length() > 18.0, "{}", gap.length());
            let width = gap.width.unwrap();
            assert!((0.25..0.35).contains(&width), "{width}");
            let ratio = deposited_area(layer, &settings) / (20.0 * 1.2);
            assert!((ratio - 1.0).abs() < 0.05, "z {}: {ratio}", layer.z);
        }
        // Walls that fit exactly leave no gap.
        let toolpaths = generate(&Mesh::cuboid(20.0, 20.0, 2.0), &settings).unwrap();
        assert!(
            toolpaths
                .layers
                .iter()
                .flat_map(|l| &l.paths)
                .all(|p| p.kind != PathKind::GapFill && p.width.is_none())
        );
    }

    #[test]
    fn output_is_deterministic() {
        let settings = Settings::default();
        let mesh = Mesh::cuboid(15.0, 25.0, 3.0);
        assert_eq!(
            generate(&mesh, &settings).unwrap(),
            generate(&mesh, &settings).unwrap()
        );
    }

    fn adaptive() -> Settings {
        let mut settings = Settings::default();
        settings.adaptive_layers = true;
        settings
    }

    #[test]
    fn adaptive_layers_follow_the_slope() {
        let mut settings = adaptive();
        settings.infill_density = 100.0;
        settings.infill_overlap = 0.0;
        settings.skirt_loops = 0;
        let mesh = slicer_core::primitives::sphere(15.0, 96);
        let layers = generate(&mesh, &settings).unwrap().layers;
        let (min, max) = (settings.min_layer_height, settings.max_layer_height);
        assert!((layers[0].height - settings.first_layer_height).abs() < 1e-9);
        for pair in layers.windows(2) {
            let h = pair[1].height;
            assert!(h > min - 1e-6 && h < max + 1e-6, "{h}");
            assert!((pair[1].z - pair[0].z - h).abs() < 1e-9);
        }
        // Thin at the top, thick at the equator.
        let at = |z: f64| {
            layers
                .iter()
                .find(|layer| layer.z >= z)
                .map(|layer| layer.height)
                .unwrap()
        };
        assert!((at(15.0) - max).abs() < 1e-6, "{}", at(15.0));
        assert!((at(29.8) - min).abs() < 0.005, "{}", at(29.8));
        assert!((at(0.6) - min).abs() < 0.03, "{}", at(0.6));
        // Far fewer layers than with the thinnest one throughout.
        assert!(layers.len() < 210, "{}", layers.len());
        // The model is no more than the thinnest layer taller than the print.
        let top = layers.last().unwrap().z;
        assert!(top <= 30.0 + 1e-6 && top > 30.0 - min, "{top}");
        // Extrusion follows the thickness of every layer.
        let volume: f64 = layers
            .iter()
            .map(|l| l.paths.iter().map(Path::length).sum::<f64>() * settings.line_width * l.height)
            .sum();
        let ratio = volume / mesh.volume();
        assert!((ratio - 1.0).abs() < 0.05, "ratio {ratio}");
    }

    #[test]
    fn adaptive_layers_end_on_flat_surfaces_and_keep_shell_thickness() {
        let mut base = Mesh::cuboid(30.0, 30.0, 5.0);
        let mut tower = Mesh::cuboid(10.0, 10.0, 10.0);
        tower.translate([10.0, 10.0, 5.0]);
        base.merge(&tower);
        let settings = adaptive();
        let layers = generate(&base, &settings).unwrap().layers;
        // Walls are vertical: thick layers, ending on the step and the top.
        assert!(layers[1..].iter().all(|l| l.height > 0.15), "{layers:?}");
        assert!(layers.iter().any(|l| (l.z - 5.0).abs() < 1e-9));
        assert!((layers.last().unwrap().z - 15.0).abs() < 1e-9);
        // The top shell is as thick as five layers of 0.2 mm, not five layers.
        let solid_on_top: f64 = layers
            .iter()
            .filter(|l| l.z > 10.0 && extruded_length(l, PathKind::SparseInfill) == 0.0)
            .map(|l| l.height)
            .sum();
        let wanted = f64::from(settings.top_layers) * settings.layer_height;
        assert!(
            solid_on_top > wanted - 1e-6 && solid_on_top < wanted + settings.max_layer_height,
            "{solid_on_top}"
        );
    }

    #[test]
    fn shells_are_at_least_as_thick_as_asked() {
        let cube = Mesh::cuboid(20.0, 20.0, 10.0);
        let solid_layers = |settings: &Settings| -> (usize, usize) {
            let layers = generate(&cube, settings).unwrap().layers;
            let solid: Vec<bool> = (layers.iter())
                .map(|l| extruded_length(l, PathKind::SparseInfill) == 0.0)
                .collect();
            let bottom = solid.iter().take_while(|&&s| s).count();
            let top = solid.iter().rev().take_while(|&&s| s).count();
            (bottom, top)
        };
        let mut settings = Settings {
            layer_height: 0.1,
            first_layer_height: 0.1,
            top_layers: 3,
            bottom_layers: 2,
            ..Settings::default()
        };
        assert_eq!(solid_layers(&settings), (2, 3));
        settings.top_shell_thickness = 0.8;
        settings.bottom_shell_thickness = 0.5;
        assert_eq!(solid_layers(&settings), (5, 8));
        // Thinner than the layers ask for changes nothing; no top layers
        // stay none.
        settings.top_shell_thickness = 0.2;
        settings.bottom_layers = 0;
        assert_eq!(solid_layers(&settings), (0, 3));
    }

    #[test]
    fn layer_height_change_limit_spreads_changes_over_layers() {
        let mesh = slicer_core::primitives::sphere(15.0, 96);
        let mut settings = adaptive();
        settings.layer_height_max_change = 15.0;
        let layers = generate(&mesh, &settings).unwrap().layers;
        let (min, max) = (settings.min_layer_height, settings.max_layer_height);
        for pair in layers[1..].windows(2) {
            let (a, b) = (pair[0].height, pair[1].height);
            assert!((a / b).max(b / a) < 1.15 + 1e-9, "{a} {b}");
            assert!(b > min - 1e-9 && b < max + 1e-9, "{b}");
        }
        let height = mesh.bounds().unwrap().1[2] - mesh.bounds().unwrap().0[2];
        let total: f64 = layers.iter().map(|l| l.height).sum();
        assert!((total - height).abs() < 1e-9, "{total} {height}");
        // Without adaptive layers or ranges the limit changes nothing.
        let plain = Settings::default();
        let limited = Settings {
            layer_height_max_change: 15.0,
            ..plain.clone()
        };
        let cube = Mesh::cuboid(10.0, 10.0, 5.0);
        assert_eq!(
            generate(&cube, &plain).unwrap(),
            generate(&cube, &limited).unwrap()
        );
    }

    /// A 10 mm column 4 mm high carrying a slab 20 mm wide, 5 mm sticking
    /// out on both sides.
    fn mushroom() -> Mesh {
        let mut mesh = Mesh::cuboid(10.0, 10.0, 4.0);
        let mut slab = Mesh::cuboid(20.0, 10.0, 2.0);
        slab.translate([-5.0, 0.0, 4.0]);
        mesh.merge(&slab);
        mesh
    }

    #[test]
    fn aligned_seams_follow_the_layer_below() {
        // A square column twisted by a little on every layer: its corners
        // move round, and the sharpest one at the back jumps from one corner
        // to the next, while aligned seams keep following one corner.
        let mut mesh = Mesh::cuboid(0.0, 0.0, 0.0);
        let layers = 50;
        for i in 0..layers {
            let mut slab = Mesh::cuboid(10.0, 10.0, 0.2);
            slab.translate([-5.0, -5.0, 0.2 * i as f64]);
            slab.rotate_z((i as f64 * 2.5).to_radians());
            mesh.merge(&slab);
        }
        let starts = |seam: SeamPosition| -> Vec<Point> {
            let settings = Settings {
                seam_position: seam,
                ..Settings::default()
            };
            let toolpaths = generate(&mesh, &settings).unwrap();
            (toolpaths.layers.iter())
                .filter_map(|layer| layer.paths.iter().find(|p| p.kind == PathKind::OuterWall))
                .map(|p| p.points[0])
                .collect()
        };
        let longest_jump = |points: &[Point]| {
            (points.windows(2))
                .map(|w| distance(w[0], w[1]))
                .fold(0.0, f64::max)
        };
        let corner = starts(SeamPosition::Corner);
        let aligned = starts(SeamPosition::Aligned);
        assert_eq!(aligned.len(), layers);
        // A corner moves by 2.5 degrees on a radius of 7 mm, 0.3 mm.
        assert!(longest_jump(&aligned) < 0.5, "{}", longest_jump(&aligned));
        assert!(longest_jump(&corner) > 5.0, "{}", longest_jump(&corner));
    }

    #[test]
    fn the_first_layer_is_bottom_surface() {
        let toolpaths = generate(&mushroom(), &Settings::default()).unwrap();
        let layers = &toolpaths.layers;
        let bottom = |index: usize| extruded_length(&layers[index], PathKind::BottomSurface);
        let solid = |index: usize| extruded_length(&layers[index], PathKind::SolidInfill);
        // The first layer is bottom surface whole, the next ones are solid
        // infill.
        assert!(bottom(0) > 50.0 && solid(0) == 0.0);
        assert!(bottom(1) == 0.0 && solid(1) > 0.0);
        // What hangs free higher up is a bridge.
        let slab = layers.iter().position(|l| l.z > 4.0 + 1e-6).unwrap();
        assert_eq!(bottom(slab), 0.0);
        assert!(extruded_length(&layers[slab], PathKind::Bridge) > 50.0);
    }

    #[test]
    fn sparse_infill_keeps_from_the_walls_by_its_own_width() {
        // How far the sparse infill of a middle layer of a 20 mm cube stays
        // inside its outer wall.
        let gap = |sparse_width: f64| -> f64 {
            let settings = Settings {
                sparse_infill_line_width: sparse_width,
                ..Settings::default()
            };
            let toolpaths = generate(&Mesh::cuboid(20.0, 20.0, 10.0), &settings).unwrap();
            let layer = toolpaths.layers.iter().find(|l| l.z > 5.0).unwrap();
            let least = |kind: PathKind| -> f64 {
                let points = layer.paths.iter().filter(|p| p.kind == kind);
                points
                    .flat_map(|p| &p.points)
                    .map(|p| p[0])
                    .fold(f64::MAX, f64::min)
            };
            least(PathKind::SparseInfill) - least(PathKind::OuterWall)
        };
        // 15 % overlap: the edge moves by 0.35 of the difference in width.
        let plain = gap(0.0);
        assert!(
            (gap(0.8) - plain - 0.35 * 0.35).abs() < 0.01,
            "{} {plain}",
            gap(0.8)
        );
        assert!(
            (plain - gap(0.3) - 0.35 * 0.15).abs() < 0.01,
            "{} {plain}",
            gap(0.3)
        );
    }

    #[test]
    fn thick_bridges_are_round_strands_as_wide_as_the_nozzle() {
        let bridges = |thick: bool| -> Vec<Path> {
            let settings = Settings {
                nozzle_diameter: 0.6,
                thick_bridges: thick,
                ..Settings::default()
            };
            let toolpaths = generate(&mushroom(), &settings).unwrap();
            let slab = toolpaths.layers.iter().position(|l| l.z > 4.0 + 1e-6);
            toolpaths.layers[slab.unwrap()]
                .paths
                .iter()
                .filter(|p| p.kind == PathKind::Bridge)
                .cloned()
                .collect()
        };
        let (flat, thick) = (bridges(false), bridges(true));
        assert!(flat.iter().all(|p| p.width.is_none() && p.height.is_none()));
        let round = std::f64::consts::FRAC_PI_4 * 0.6;
        assert!(!thick.is_empty());
        assert!(
            thick
                .iter()
                .all(|p| p.width == Some(0.6) && p.height == Some(round))
        );
        // Lines 0.6 instead of 0.45 mm apart cover about the same area; the
        // ends of the few lines over the gap keep it from 0.75 exactly.
        let length = |paths: &[Path]| paths.iter().map(Path::length).sum::<f64>();
        let ratio = length(&thick) / length(&flat);
        assert!(ratio > 0.7 && ratio < 0.9, "{ratio}");
    }

    #[test]
    fn random_seams_spread_over_the_surface() {
        // Where the outer wall of a 20 mm square starts, layer by layer.
        let starts = |seam: SeamPosition| -> Vec<Point> {
            let settings = Settings {
                seam_position: seam,
                ..Settings::default()
            };
            let toolpaths = generate(&Mesh::cuboid(20.0, 20.0, 4.0), &settings).unwrap();
            toolpaths
                .layers
                .iter()
                .filter_map(|l| l.paths.iter().find(|p| p.kind == PathKind::OuterWall))
                .map(|p| p.points[0])
                .collect()
        };
        let random = starts(SeamPosition::Random);
        assert_eq!(random, starts(SeamPosition::Random));
        let rear = starts(SeamPosition::Rear);
        assert!(rear.windows(2).all(|w| distance(w[0], w[1]) < 1e-9));
        // Spread over all four sides, rarely twice in the same place.
        let sides: std::collections::BTreeSet<(i64, i64)> = random
            .iter()
            .map(|p| {
                (
                    (p[0] - 110.0).signum() as i64,
                    (p[1] - 110.0).signum() as i64,
                )
            })
            .collect();
        assert!(sides.len() >= 3, "{sides:?}");
        let repeated = random
            .windows(2)
            .filter(|w| distance(w[0], w[1]) < 1e-9)
            .count();
        assert!(
            repeated <= random.len() / 4,
            "{repeated} of {}",
            random.len()
        );
    }

    #[test]
    fn small_pieces_of_sparse_infill_are_filled_solid() {
        let mesh = Mesh::cuboid(10.0, 10.0, 4.0);
        let middle = |settings: &Settings| {
            let toolpaths = generate(&mesh, settings).unwrap();
            let layer = &toolpaths.layers[10];
            (
                extruded_length(layer, PathKind::SparseInfill),
                extruded_length(layer, PathKind::SolidInfill),
            )
        };
        let (sparse, solid) = middle(&Settings::default());
        assert!(sparse > 0.0 && solid == 0.0);
        // The inside of a 10 mm square is about 72 mm²: larger than 50,
        // smaller than 100.
        let limit = |area: f64| Settings {
            min_sparse_infill_area: area,
            ..Settings::default()
        };
        assert_eq!(middle(&limit(50.0)), (sparse, solid));
        let (sparse, solid) = middle(&limit(100.0));
        assert!(sparse == 0.0 && solid > 0.0);
    }

    #[test]
    fn the_skirt_may_go_up_or_shield_the_whole_print() {
        let skirts = |settings: &Settings| -> Vec<Vec<Path>> {
            let toolpaths = generate(&mushroom(), settings).unwrap();
            toolpaths
                .layers
                .iter()
                .map(|l| {
                    l.paths
                        .iter()
                        .filter(|p| p.kind == PathKind::Skirt)
                        .cloned()
                        .collect()
                })
                .collect()
        };
        let three = Settings {
            skirt_height: 3,
            brim_width: 2.0,
            ..Settings::default()
        };
        let layers = skirts(&three);
        assert!(layers[..3].iter().all(|s| !s.is_empty()));
        assert!(layers[3..].iter().all(Vec::is_empty));
        // The same loops on every layer (each starting where the nozzle
        // is), the brim on the first only.
        let reach = |paths: &[Path]| -> [i64; 4] {
            let points = || paths.iter().flat_map(|p| p.points.iter());
            let round = |v: f64| (v * 1000.0).round() as i64;
            [
                round(points().map(|p| p[0]).fold(f64::MAX, f64::min)),
                round(points().map(|p| p[0]).fold(f64::MIN, f64::max)),
                round(points().map(|p| p[1]).fold(f64::MAX, f64::min)),
                round(points().map(|p| p[1]).fold(f64::MIN, f64::max)),
            ]
        };
        assert_eq!(reach(&layers[0]), reach(&layers[2]));
        let toolpaths = generate(&mushroom(), &three).unwrap();
        let brims = |index: usize| {
            toolpaths.layers[index]
                .paths
                .iter()
                .filter(|p| p.kind == PathKind::Brim)
                .count()
        };
        assert!(brims(0) > 0 && brims(1) == 0);
        // A draft shield goes all the way up, outside the slab that sticks
        // out 5 mm beyond the column on both sides.
        let shield = skirts(&Settings {
            draft_shield: true,
            ..Settings::default()
        });
        assert!(shield.iter().all(|s| !s.is_empty()));
        let span = |paths: &[Path]| {
            let [low, high, ..] = reach(paths);
            (high - low) as f64 / 1000.0
        };
        let plain = skirts(&Settings::default());
        assert!(span(&shield[0]) > span(&plain[0]) + 9.0);
        assert_eq!(reach(&shield[0]), reach(&shield[shield.len() - 1]));
    }

    /// The largest X and Y the skirt reaches on every layer, `None` without.
    fn skirt_reach(toolpaths: &Toolpaths) -> Vec<Option<(f64, f64)>> {
        toolpaths
            .layers
            .iter()
            .map(|l| {
                let points = l.paths.iter().filter(|p| p.kind == PathKind::Skirt);
                points.flat_map(|p| p.points.iter()).fold(None, |reach, p| {
                    let (x, y) = reach.unwrap_or((f64::MIN, f64::MIN));
                    Some((x.max(p[0]), y.max(p[1])))
                })
            })
            .collect()
    }

    #[test]
    fn the_skirt_keeps_to_the_objects_and_the_draft_shield_goes_around_the_tower() {
        // Cubes at X 95..125, the tower 15 mm wide at X and Y 190.
        let mut settings = Settings {
            extruder_count: 2,
            skirt_height: 2,
            ..Settings::default()
        };
        let outside = 197.5 + settings.skirt_distance;
        let reach_of =
            |settings: &Settings| skirt_reach(&generate(&two_cubes(10.0, 2.0), settings).unwrap());
        let reach = reach_of(&settings);
        let (x, y) = reach[0].unwrap();
        assert!(x < 135.0 && y < 125.0, "{x} {y}");
        assert_eq!(reach[0], reach[1]);
        assert!(reach[2..].iter().all(Option::is_none));
        // A tool change changes nothing about the skirt.
        let cube = Mesh::cuboid(10.0, 10.0, 2.0);
        let single = skirt_reach(&generate(&cube, &settings).unwrap());
        let one = Settings {
            extruder_count: 1,
            ..settings.clone()
        };
        assert_eq!(single, skirt_reach(&generate(&cube, &one).unwrap()));
        // Where it would run over the tower, it goes around it.
        let close = reach_of(&Settings {
            prime_tower_x: 134.0,
            prime_tower_y: 110.0,
            ..settings.clone()
        });
        let (x, _) = close[0].unwrap();
        assert!(x > 141.5 + settings.skirt_distance, "{x}");
        // A draft shield goes around the tower up to the top.
        settings.draft_shield = true;
        let shield = reach_of(&settings);
        let (x, y) = shield[0].unwrap();
        assert!(x > outside && y > outside, "{x} {y}");
        assert!(shield.iter().all(|r| *r == shield[0]), "{shield:?}");
        // On a raft, which lies under the tower too, around the raft.
        settings.raft_layers = 2;
        let rafted = reach_of(&settings);
        let (x, _) = rafted[0].unwrap();
        assert!(x > outside + settings.raft_expansion, "{x}");
        assert!(rafted.iter().all(|r| *r == rafted[0]), "{rafted:?}");
    }

    #[test]
    fn a_draft_shield_goes_up_from_the_raft() {
        let rafted = Settings {
            raft_layers: 3,
            ..Settings::default()
        };
        // Only the raft's lowest layer has the skirt.
        let plain = skirt_reach(&generate(&mushroom(), &rafted).unwrap());
        assert!(plain[0].is_some() && plain[1..].iter().all(Option::is_none));
        // A shield goes up from it through raft and model, the same loops on
        // every layer, around the slab higher up that sticks out 5 mm beyond
        // the column and 3.5 mm beyond the raft.
        let shield = skirt_reach(
            &generate(
                &mushroom(),
                &Settings {
                    draft_shield: true,
                    ..rafted
                },
            )
            .unwrap(),
        );
        assert!(shield.iter().all(|r| *r == shield[0]), "{shield:?}");
        let (wide, _) = shield[0].unwrap();
        assert!((wide - plain[0].unwrap().0 - 3.5).abs() < 0.1, "{shield:?}");
    }

    #[test]
    fn walls_over_the_edge_become_overhang_walls() {
        let mut settings = Settings::default();
        let plain = generate(&mushroom(), &settings).unwrap();
        settings.overhang_speed = 15.0;
        let split = generate(&mushroom(), &settings).unwrap();
        let has = |layer: &Layer| layer.paths.iter().any(|p| p.kind == PathKind::OverhangWall);
        let first = split
            .layers
            .iter()
            .position(|l| (l.z - 4.2).abs() < 1e-6)
            .unwrap();
        // Only the first layer of the slab hangs.
        for (index, layer) in split.layers.iter().enumerate() {
            assert_eq!(has(layer), index == first, "layer {index}");
        }
        assert!(!plain.layers.iter().any(has));
        // The walls keep their length and stay connected.
        let walls = |layer: &Layer| -> f64 {
            [
                PathKind::OuterWall,
                PathKind::InnerWall,
                PathKind::OverhangWall,
            ]
            .into_iter()
            .map(|kind| extruded_length(layer, kind))
            .sum()
        };
        let (before, after) = (&plain.layers[first], &split.layers[first]);
        assert!((walls(before) - walls(after)).abs() < 1e-6);
        // Pieces of a cut wall follow on one another and close the loop.
        let mut chain: Option<(Point, Point)> = None;
        let wall = |kind| {
            matches!(
                kind,
                PathKind::OuterWall | PathKind::InnerWall | PathKind::OverhangWall
            )
        };
        for path in after.paths.iter().filter(|p| !p.closed && wall(p.kind)) {
            let (start, end) = (path.points[0], *path.points.last().unwrap());
            chain = match chain {
                Some((begin, last)) if last == start => Some((begin, end)),
                Some((begin, last)) => {
                    assert_eq!(begin, last, "an open wall");
                    Some((start, end))
                }
                None => Some((start, end)),
            };
        }
        let (begin, last) = chain.unwrap();
        assert_eq!(begin, last);
        // Every piece knows how long the loop it was cut from is, so that
        // a small loop stays small (`small_perimeter_speed`).
        let mut begin = None;
        let (mut sum, mut known) = (0.0, Vec::new());
        for path in after.paths.iter().filter(|p| wall(p.kind)) {
            if path.closed {
                assert_eq!(path.loop_length, None);
                continue;
            }
            let from = *begin.get_or_insert(path.points[0]);
            sum += path.length();
            known.push(path.loop_length.unwrap());
            if *path.points.last().unwrap() == from {
                assert!(
                    known.iter().all(|l| (l - sum).abs() < 1e-9),
                    "{known:?} {sum}"
                );
                (begin, sum) = (None, 0.0);
                known.clear();
            }
        }
        assert_eq!(begin, None);
        assert!(before.paths.iter().all(|p| p.loop_length.is_none()));
        // What hangs lies beside the column.
        let column: Vec<f64> = split.layers[first - 1]
            .paths
            .iter()
            .filter(|p| p.kind == PathKind::OuterWall)
            .flat_map(|p| p.points.iter().map(|q| q[0]))
            .collect();
        let left = column.iter().copied().fold(f64::INFINITY, f64::min);
        let right = column.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        let mut hanging = 0.0;
        for path in after
            .paths
            .iter()
            .filter(|p| p.kind == PathKind::OverhangWall)
        {
            for pair in path.points.windows(2) {
                let x = (pair[0][0] + pair[1][0]) / 2.0;
                assert!(x < left + 0.5 || x > right - 0.5, "{x} in {left}..{right}");
                hanging += distance(pair[0], pair[1]);
            }
        }
        assert!(hanging > 20.0, "{hanging}");
    }

    #[test]
    fn walls_hanging_free_entirely_get_their_own_kind() {
        let length = |toolpaths: &Toolpaths, kind: PathKind| -> f64 {
            toolpaths
                .layers
                .iter()
                .map(|layer| extruded_length(layer, kind))
                .sum()
        };
        let mut settings = Settings::default();
        settings.overhang_speed = 15.0;
        let partly = generate(&mushroom(), &settings).unwrap();
        settings.overhang_speed_full = 5.0;
        let split = generate(&mushroom(), &settings).unwrap();
        // The slab sticks out 5 mm: what hangs there hangs free entirely,
        // including the bit where the line only starts to hang (evened
        // out), and the same walls hang as before.
        let before = length(&partly, PathKind::OverhangWall);
        let full = length(&split, PathKind::OverhangWallFull);
        assert!(full > 20.0, "{full}");
        assert_eq!(length(&split, PathKind::OverhangWall), 0.0);
        assert!((full - before).abs() < 1e-6, "{full} {before}");

        // A slab only 0.4 mm wider on one side: the outer wall hangs by
        // less than half a line width more than half its width, so partly.
        let mut lip = Mesh::cuboid(10.0, 10.0, 4.0);
        let mut slab = Mesh::cuboid(10.4, 10.0, 2.0);
        slab.translate([-0.4, 0.0, 4.0]);
        lip.merge(&slab);
        let split = generate(&lip, &settings).unwrap();
        assert!(length(&split, PathKind::OverhangWall) > 5.0);
        assert_eq!(length(&split, PathKind::OverhangWallFull), 0.0);
    }

    #[test]
    fn ironing_can_be_limited_to_the_topmost_surface() {
        // Steps: a block 5 mm high beside one 10 mm high.
        let mut steps = Mesh::cuboid(10.0, 10.0, 5.0);
        let mut tower = Mesh::cuboid(10.0, 10.0, 10.0);
        tower.translate([10.0, 0.0, 0.0]);
        steps.merge(&tower);
        let ironed = |toolpaths: &Toolpaths| -> Vec<f64> {
            toolpaths
                .layers
                .iter()
                .filter(|layer| extruded_length(layer, PathKind::Ironing) > 0.0)
                .map(|layer| layer.z)
                .collect()
        };
        let mut settings = Settings::default();
        settings.ironing = true;
        let all = ironed(&generate(&steps, &settings).unwrap());
        assert_eq!(all.len(), 2, "{all:?}");
        assert!((all[0] - 5.0).abs() < 1e-6 && (all[1] - 10.0).abs() < 1e-6);
        settings.ironing_type = slicer_profiles::IroningType::Top;
        let top = ironed(&generate(&steps, &settings).unwrap());
        assert_eq!(top, [all[1]]);
        // Two separate parts each have their topmost surface.
        let mut apart = Mesh::cuboid(10.0, 10.0, 5.0);
        let mut tower = Mesh::cuboid(10.0, 10.0, 10.0);
        tower.translate([15.0, 0.0, 0.0]);
        apart.merge(&tower);
        assert_eq!(ironed(&generate(&apart, &settings).unwrap()), all);
    }

    #[test]
    fn conditional_scarf_joints_skip_walls_that_hang_too_far() {
        let settings = Settings {
            seam_slope_type: slicer_profiles::SeamSlopeType::External,
            seam_slope_conditional: true,
            ..Settings::default()
        };
        // A round part 4 mm high whose side leans out by `degrees` from
        // the vertical.
        let flared = |degrees: f64| {
            let top = 5.0 + 4.0 * degrees.to_radians().tan();
            slicer_core::primitives::revolve(
                &[[0.0, 0.0], [5.0, 0.0], [top, 4.0], [0.0, 4.0]],
                false,
                64,
            )
        };
        let hanging = |mesh: &Mesh, settings: &Settings| {
            let toolpaths = generate(mesh, settings).unwrap();
            let walls: Vec<bool> = toolpaths.layers[1..]
                .iter()
                .flat_map(|l| &l.paths)
                .filter(|p| p.kind == PathKind::OuterWall && p.closed)
                .map(|p| p.hanging)
                .collect();
            assert!(!walls.is_empty());
            walls
        };
        // Leaning out 60° every layer hangs by more than 40% of the line
        // width, leaning out 15° or standing straight never.
        assert!(hanging(&flared(60.0), &settings).iter().all(|&h| h));
        assert!(!hanging(&flared(15.0), &settings).iter().any(|&h| h));
        assert!(!hanging(&flared(0.0), &settings).iter().any(|&h| h));
        // With a threshold of 100% the line may hang half its width out.
        let lenient = Settings {
            scarf_overhang_threshold: 100.0,
            ..settings.clone()
        };
        assert!(!hanging(&flared(45.0), &lenient).iter().any(|&h| h));
        // Without conditional scarf joints nothing is worked out.
        let plain = Settings {
            seam_slope_conditional: false,
            ..settings
        };
        assert!(!hanging(&flared(60.0), &plain).iter().any(|&h| h));
    }

    #[test]
    fn short_overhangs_and_gaps_are_evened_out() {
        let lengths = [0.5; 12];
        // A gap of one piece between overhangs is filled ...
        let mut flags = [
            false, true, true, false, true, true, false, false, false, true, false, false,
        ];
        even_out(&mut flags, &lengths, false);
        assert_eq!(
            flags,
            [
                false, true, true, true, true, true, false, false, false, true, false, false
            ]
        );
        // ... and an overhang of one piece dropped.
        even_out(&mut flags, &lengths, true);
        assert_eq!(
            flags,
            [
                false, true, true, true, true, true, false, false, false, false, false, false
            ]
        );
    }

    #[test]
    fn vase_mode_leaves_out_the_walls_of_holes() {
        let tube = slicer_core::primitives::tube(12.0, 9.0, 5.0, 64);
        let settings = Settings {
            spiral_vase: true,
            ..Settings::default()
        };
        let mut warnings = Diagnostics::new();
        let toolpaths = generate_reporting(&tube, &settings, &mut warnings).unwrap();
        let bottom = settings.bottom_layers as usize;
        let walls = |layer: &Layer| {
            (layer.paths.iter())
                .filter(|p| p.kind == PathKind::OuterWall)
                .count()
        };
        assert_eq!(
            walls(&toolpaths.layers[bottom - 1]),
            2,
            "the bottom keeps them"
        );
        for layer in &toolpaths.layers[bottom..] {
            assert!(layer.rises());
            assert_eq!(layer.paths.len(), 1);
            assert!(polygon::signed_area(&layer.paths[0].points) > 0.0);
        }
        assert_eq!(warnings.codes(), ["slicing.vase_holes"]);
    }

    #[test]
    fn vase_mode_prints_layers_with_narrow_parts_flat() {
        // A block and, apart from it, a fin too narrow for a wall loop.
        let mut mesh = Mesh::cuboid(10.0, 10.0, 3.0);
        let mut fin = Mesh::cuboid(0.35, 10.0, 3.0);
        fin.translate([15.0, 0.0, 0.0]);
        mesh.merge(&fin);
        let settings = Settings {
            spiral_vase: true,
            ..Settings::default()
        };
        let mut warnings = Diagnostics::new();
        let toolpaths = generate_reporting(&mesh, &settings, &mut warnings).unwrap();
        let bottom = settings.bottom_layers as usize;
        for layer in &toolpaths.layers[bottom..] {
            assert!(!layer.spiral && !layer.rises());
            assert!(layer.paths.iter().any(|p| !p.closed));
        }
        assert!(
            warnings.has("slicing.vase_islands"),
            "{:?}",
            warnings.codes()
        );
        // The plain block rises.
        let block = generate(&Mesh::cuboid(10.0, 10.0, 3.0), &settings).unwrap();
        assert!(block.layers[bottom..].iter().all(Layer::rises));
    }
}
