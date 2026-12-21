//! Printer, material and process profiles with inheritance and validation.
//!
//! Settings are one flat [`Settings`] struct. Profiles are TOML files that
//! each set some of the keys and are applied one after the other, for
//! example a printer, a material and a process file; a later file overrides
//! an earlier one. The files themselves are not tied to one of these roles.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::fmt;

use serde::{Deserialize, Serialize};

pub mod catalog;
pub mod info;
pub mod orca;
pub use info::{SETTINGS_INFO, SettingInfo, UNITS, ValueKind, setting_info};
pub use orca::{
    OrcaImport, import_orca, import_orca_values, orca_filament_values, orca_plate_values,
    orca_printer_name, orca_sequence_values,
};

/// G-code dialect.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Flavor {
    /// Marlin firmware.
    Marlin,
    /// Klipper firmware.
    Klipper,
}

/// Firmware that understands Marlin's commands only in part.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Dialect {
    /// The commands of `flavor`.
    Standard,
    /// Marlin 2, which sets print and travel acceleration with `M204 P`
    /// and `T`.
    Marlin2,
    /// RepRapFirmware, as on Duet boards.
    RepRapFirmware,
    /// Repetier firmware.
    Repetier,
}

/// Pattern of sparse infill.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum InfillPattern {
    /// Parallel lines, direction alternating by 90° every layer.
    Rectilinear,
    /// Lines in both directions on every layer.
    Grid,
    /// Lines in three directions 60° apart on every layer, forming
    /// triangles.
    Triangles,
    /// Wavy lines from the cross-section of a gyroid surface; the waves turn
    /// with the height.
    Gyroid,
    /// Hexagons, the same on every layer, so they stack into hexagonal
    /// prisms: zig-zag lines across the area and short lines joining them.
    Honeycomb,
    /// Lines in three directions 60° apart that move sideways with the
    /// height, so they form cubes standing on a corner; strong in every
    /// direction.
    Cubic,
    /// Loops following the outline of the area, one inside the other.
    Concentric,
    /// Only what carries the top surfaces: trees of straight lines below
    /// them that branch out towards the walls and get shorter further
    /// down, like lightning. Areas with nothing above get no infill. Saves
    /// much material and time, but makes the part hardly stronger.
    Lightning,
    /// Parallel lines in the same direction on every layer, so that they
    /// stack into walls.
    AlignedRectilinear,
    /// Parallel lines whose direction turns by 90° every time the print
    /// has risen by the distance between them, so that they form a
    /// three-dimensional lattice of crossed layers.
    CrossHatch,
    /// Lines in three directions 60° apart, the same on every layer, that
    /// do not all meet in one point: they form hexagons with a triangle at
    /// every corner (a trihexagonal tiling).
    TriHexagon,
    /// One line winding through the area in a Hilbert curve, a fractal
    /// that visits every square of a grid without crossing itself; the
    /// same on every layer.
    HilbertCurve,
    /// Zig-zag lines whose bends grow and shrink with the height, so that
    /// they build closed cells in three dimensions, like a honeycomb that
    /// is also stacked upwards; the direction turns by 90° from one row of
    /// cells to the next.
    #[serde(rename = "3dhoneycomb")]
    Honeycomb3d,
}

/// Pattern of the solid infill of a top or bottom surface.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SurfacePattern {
    /// Parallel lines, printed back and forth in the order that keeps
    /// travel short.
    Rectilinear,
    /// Parallel lines all printed in the same direction, each one next to
    /// the one before, for an even sheen without criss-cross marks.
    Monotonic,
    /// Loops following the outline of the surface, one inside the other.
    Concentric,
    /// One line winding through the surface in a Hilbert curve, for a
    /// pattern that catches the light.
    HilbertCurve,
}

/// Order in which the walls of a layer are printed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WallOrder {
    /// From the innermost wall outward; the outer wall leans on the others.
    InnerOuter,
    /// The outer wall first, for the most accurate outside dimensions.
    OuterInner,
}

/// Where the brim goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BrimType {
    /// Around the outside of the parts.
    Outer,
    /// Inside the holes of the parts only.
    Inner,
    /// Around the outside and inside the holes.
    OuterAndInner,
    /// Round ears at the sharp outward corners of the outside only (see
    /// `brim_ears_max_angle`), where a print lifts first; quicker to
    /// remove than a whole brim.
    Ears,
}

/// Where the walls of a layer start and end. The seam is visible on the
/// print as a small mark.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SeamPosition {
    /// At the rearmost point of every loop, so the seams of all layers line
    /// up at the back of the model.
    Rear,
    /// At the sharpest corner of every loop, where the mark shows least;
    /// among equally sharp corners and on loops without corners at the
    /// rearmost point.
    Corner,
    /// Wherever the nozzle happens to be closest; shortest travel, but the
    /// seams are scattered.
    Nearest,
    /// At a different place along every loop on every layer, chosen at
    /// random but the same on every run, so that the marks spread over the
    /// whole surface instead of forming a line.
    Random,
    /// Where the seam of the layer below is, so that the seams form one
    /// line that follows the model: at the corner `corner` chooses when
    /// that lies close to it, otherwise at the point nearest to it. A loop
    /// with no seam close below it starts as with `corner`.
    Aligned,
}

/// Which closed wall loops start and end in a scarf joint (see
/// `seam_slope_min_length`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SeamSlopeType {
    /// None: every loop starts and ends at one point at the height of its
    /// layer.
    None,
    /// The outer walls around the outside of the parts, not those of the
    /// holes.
    External,
    /// The outer walls around the outside and in the holes.
    All,
}

/// Shape of the supports.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SupportStyle {
    /// Straight columns under everything that hangs free.
    Normal,
    /// Branches that grow down from points under the overhangs, lean
    /// towards each other and merge into trunks.
    Tree,
    /// Tree supports whose branches bend smoothly instead of in steps from
    /// layer to layer: easier to remove, and they print more cleanly.
    Organic,
}

/// How the walls deal with parts of a layer too narrow for them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WallGenerator {
    /// Wall loops of fixed width; what they leave gets one line along its
    /// middle, as wide as the place, up to twice a line width.
    Classic,
    /// As classic, but a place wider than one and a half line widths gets
    /// two lines side by side, each half as wide, the way Arachne adapts
    /// the number of lines to the thickness; strips and rings of even
    /// thickness that the walls fill get as many walls as fit, all as wide
    /// as the thickness needs.
    Arachne,
}

/// How the nozzle lifts for `z_hop`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ZHopType {
    /// Straight up, then over.
    Normal,
    /// Up on the way of the travel, at `travel_slope`.
    Slope,
    /// Up on a small circle (`G2` with Z) at `travel_slope`, then over.
    Spiral,
}

/// Pattern of the body of a support, below its dense interface.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SupportPattern {
    /// Parallel lines `support_spacing` apart, the same on every layer, so
    /// that they stack up to thin walls.
    Lines,
    /// Lines in both directions, each `support_spacing` apart: stiffer, at
    /// twice the material.
    Grid,
    /// Only the loop around every support, no lines inside: least material,
    /// easiest to remove.
    Hollow,
}

/// Pattern of the dense support interface.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SupportInterfacePattern {
    /// Parallel lines, turned by 90 degrees from one layer to the next, so
    /// that every interface layer crosses the one below it.
    Lines,
    /// Loops following the outline of the interface, one inside the other.
    Concentric,
    /// Lines in both diagonal directions, each `support_interface_spacing`
    /// apart, so twice the material of `lines`.
    Grid,
}

/// In which order the extruders of a layer print.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ToolchangeOrdering {
    /// The one in the nozzle first, then by the least purge.
    Default,
    /// The same sequence on every layer.
    Cyclic,
}

/// The wall around the prime tower.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TowerWall {
    /// Along the sides of the square.
    Rectangle,
    /// With ribs along both diagonals, which hold a tall tower down.
    Rib,
    /// With a round bulge on two sides that narrows upwards.
    Cone,
}

/// Which top surfaces are ironed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum IroningType {
    /// Only the topmost surface of every part: the top of its last layer,
    /// with nothing of that part above it.
    Top,
    /// Every top surface.
    All,
}

/// The kind of printer settings are meant for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Technology {
    /// Printers that melt filament and lay it down in lines.
    Fdm,
}

/// How the amount of filament is written to the G-code.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ExtrusionMode {
    /// Every move states how much filament it adds (`M83`).
    Relative,
    /// Every move states the total since the start of the layer (`M82`).
    Absolute,
}

/// Material of the nozzle, as a sliced project file for Bambu Lab printers
/// names it; the printer compares it with the nozzle it has.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NozzleType {
    /// Not stated.
    None,
    /// Stainless steel.
    StainlessSteel,
    /// Hardened steel.
    HardenedSteel,
}

/// Build plate of a Bambu Lab printer, as a sliced project file for these
/// printers names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BedType {
    /// Not stated.
    None,
    /// Cool Plate.
    CoolPlate,
    /// Engineering Plate.
    EngPlate,
    /// High Temp Plate.
    HotPlate,
    /// Textured PEI Plate.
    TexturedPlate,
}

/// All settings that influence slicing. Lengths in mm, speeds in mm/s,
/// temperatures in °C.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Settings {
    // Printer
    /// The kind of printer these settings are for. Only filament printers
    /// exist so far; settings for anything else are rejected.
    pub technology: Technology,
    /// Printable bed width (X).
    pub bed_size_x: f64,
    /// Printable bed depth (Y).
    pub bed_size_y: f64,
    /// Maximum print height (Z).
    pub max_print_height: f64,
    /// G-code X coordinate of the front left corner of the bed: 0 for
    /// printers that count from that corner, negative for those that count
    /// from further in, such as delta printers from the middle.
    pub bed_origin_x: f64,
    /// G-code Y coordinate of the front left corner of the bed, see
    /// `bed_origin_x`.
    pub bed_origin_y: f64,
    /// The bed is a circle of the diameter `bed_size_x`, as on delta
    /// printers; a print that leaves it is refused.
    pub bed_round: bool,
    /// Area of the bed nothing may be put into, such as the corner of the
    /// filament cutter of the Bambu Lab X1 and P1: the corners of its outline
    /// as `XxY` in mm, in G-code coordinates like `bed_origin_x`, and joined
    /// by commas, such as `0x0,18x0,18x28,0x28`. Arranging keeps objects out
    /// of it and slicing warns about one that reaches in. Empty, or an
    /// outline without area, for none.
    pub bed_exclude_area: String,
    /// Nozzle diameter.
    pub nozzle_diameter: f64,
    /// Maker and model of the printer, such as `Bambu Lab X1 Carbon`;
    /// empty for none. Only written to the `.gcode.3mf` container, where a
    /// Bambu Lab printer checks it.
    pub printer_model: String,
    /// Name of a printer preset of Bambu Studio or Orca Slicer, such as
    /// `Voron 2.4 250 0.4 nozzle`; empty for none. The custom G-code is then
    /// read in the template language of those programs, with every setting
    /// of the preset besides our own.
    pub printer_preset: String,
    /// Material of the nozzle. Only written to the `.gcode.3mf` container,
    /// where a Bambu Lab printer compares it with its own nozzle.
    pub nozzle_type: NozzleType,
    /// Build plate the print is sliced for. Only written to the
    /// `.gcode.3mf` container, where a Bambu Lab printer shows it.
    pub bed_type: BedType,
    /// G-code dialect.
    pub flavor: Flavor,
    /// Firmware whose commands differ from those of `flavor = marlin`.
    pub dialect: Dialect,
    /// Whether extrusion amounts in the G-code are relative or absolute.
    pub extrusion_mode: ExtrusionMode,
    /// Whether runs of short extrusion moves that lie on a circle are
    /// written as one arc (`G2` clockwise, `G3` counter-clockwise) instead
    /// of many straight `G1` lines: smaller files and smoother curves.
    /// Klipper needs `[gcode_arcs]` in `printer.cfg` for it.
    pub arc_fitting: bool,
    /// With `arc_fitting`: how far any point of the original lines (and
    /// the middle of every line) may lie from the arc that replaces them.
    pub arc_tolerance: f64,
    /// Whether the G-code names the objects on the plate, so that the
    /// printer can leave one out while printing (Klipper's
    /// `EXCLUDE_OBJECT_DEFINE`/`_START`/`_END`, Marlin's `M486`). The
    /// objects are called `object_1`, `object_2` and so on, in the order
    /// they were given.
    pub label_objects: bool,
    /// Pictures of the plate to put into the G-code header, as sizes in
    /// pixels separated by commas, such as `48x48,300x300`; empty for none.
    /// They are PNG images in the comment blocks (`; thumbnail begin`)
    /// that Klipper front-ends (Mainsail, Fluidd), OctoPrint plugins and
    /// many printer screens show.
    pub thumbnails: String,
    /// Number of extruders (tools or filament slots) of the printer. With
    /// more than one, every object prints with the extruder it names (Bambu
    /// Studio projects) and the G-code changes tools with `T<n>`; with one,
    /// everything prints with the lowest extruder the objects name.
    pub extruder_count: u32,
    /// Where the nozzle of each extruder sits, as `XxY` in mm and joined by
    /// commas, such as `0x0,0x25`; it is taken from the coordinates of the
    /// moves with that extruder. Empty for none.
    pub extruder_offsets: String,

    // Material
    /// Filament diameter.
    pub filament_diameter: f64,
    /// Filament density in g/cm³, used for the weight estimate.
    pub filament_density: f64,
    /// Filament density in g/cm³ per extruder, separated by commas, in
    /// place of `filament_density`; empty prints all with that one.
    pub filament_densities: String,
    /// Multiplier on the extruded amount.
    pub flow_ratio: f64,
    /// Nozzle temperature after the first layer.
    pub nozzle_temp: f64,
    /// Nozzle temperature on the first layer.
    pub nozzle_temp_first_layer: f64,
    /// Bed temperature after the first layer.
    pub bed_temp: f64,
    /// Bed temperature on the first layer.
    pub bed_temp_first_layer: f64,
    /// `nozzle_temp` of every extruder, separated by commas in the order of
    /// the extruders. Extruders without an entry keep `nozzle_temp`.
    pub filament_nozzle_temp: String,
    /// `nozzle_temp_first_layer` of every extruder, like
    /// `filament_nozzle_temp`.
    pub filament_nozzle_temp_first_layer: String,
    /// `bed_temp` of every extruder's filament, like `filament_nozzle_temp`.
    /// The bed takes the highest of the filaments that print.
    pub filament_bed_temp: String,
    /// `bed_temp_first_layer` of every extruder's filament, like
    /// `filament_bed_temp`.
    pub filament_bed_temp_first_layer: String,
    /// `flow_ratio` of every extruder's filament, like
    /// `filament_nozzle_temp`; it takes the place of the flow ratio of
    /// objects and height ranges too.
    pub filament_flow_ratio: String,
    /// `fan_speed` of every extruder, like `filament_nozzle_temp`; it takes
    /// the place of the fan speed of objects and height ranges too.
    pub filament_fan_speed: String,
    /// `fan_off_layers` of every extruder, in whole layers, likewise.
    pub filament_fan_off_layers: String,
    /// `overhang_fan_speed` of every extruder, likewise.
    pub filament_overhang_fan_speed: String,
    /// `min_layer_time` of every extruder, likewise. A layer printed with
    /// several filaments takes the longest of their times.
    pub filament_min_layer_time: String,
    /// `pressure_advance` of every extruder, likewise; written again after
    /// every tool change to a filament with a value above 0.
    pub filament_pressure_advance: String,
    /// `retraction_length` of every extruder, likewise.
    pub filament_retraction_length: String,
    /// Part cooling fan speed in percent.
    pub fan_speed: f64,
    /// Number of initial layers printed with the fan off.
    pub fan_off_layers: u32,
    /// Layer, counted from 1, from which the fan runs at full speed: on the
    /// layers between `fan_off_layers` and this one it rises evenly, so
    /// that the first layers cool gently. 0 turns the fan full on right
    /// after `fan_off_layers`.
    pub full_fan_speed_layer: u32,
    /// Part cooling fan speed in percent while printing bridges.
    pub bridge_fan_speed: f64,
    /// Layers that take less than this many seconds get more fan than
    /// `fan_speed`, the more the shorter they are, up to `fan_max_speed`
    /// at `min_layer_time` (or at no time at all without it). 0 turns it
    /// off.
    pub fan_layer_time: f64,
    /// Fan speed in percent for the shortest layers, see `fan_layer_time`.
    pub fan_max_speed: f64,
    /// Fan speed in percent while printing overhanging walls, see
    /// `overhang_speed`.
    pub overhang_fan_speed: f64,
    /// Fan speed in percent while printing the dense support interface,
    /// for example 100 so that it bonds less to the model and comes off
    /// more easily; -1 keeps the fan of the layer.
    pub support_interface_fan_speed: f64,
    /// Shortest time in seconds a layer may take, so that it can cool
    /// before the next one goes on top; smaller layers are printed slower.
    /// 0 turns it off.
    pub min_layer_time: f64,
    /// Slowest speed in mm/s that `min_layer_time` slows extrusion down to.
    pub min_print_speed: f64,
    /// Most filament in mm³/s the hot end can melt: every extruding move is
    /// slowed down so that its line (width times height, with the flow of
    /// bridges, ironing and `flow_ratio`) takes no more volume per second.
    /// 0 sets no limit.
    pub max_volumetric_speed: f64,
    /// `max_volumetric_speed` of every extruder in mm³/s, separated by
    /// commas in the order of the extruders, for filaments that melt at
    /// different rates; 0 sets no limit for that extruder. Extruders
    /// without an entry keep `max_volumetric_speed`, entries beyond
    /// `extruder_count` are ignored.
    pub filament_max_volumetric_speed: String,
    /// Most filament in mm³/s for the visible outside of the part, which
    /// many materials print glossy only below a certain flow: outer walls,
    /// overhanging walls, bridges and top surfaces that are not ironed
    /// (on a layer where no ironing of their object follows) are slowed
    /// down so that they take no more volume per second, on top of
    /// `max_volumetric_speed`. 0 sets no limit.
    pub max_external_volumetric_speed: f64,
    /// `max_external_volumetric_speed` of every extruder in mm³/s,
    /// separated by commas in the order of the extruders; 0 sets no limit
    /// for that extruder. Extruders without an entry keep
    /// `max_external_volumetric_speed`.
    pub filament_max_external_volumetric_speed: String,
    /// Fastest change of the volume extruded per second, in mm³/s²
    /// (extrusion rate smoothing): where a line follows another without a
    /// travel between them and takes filament at a different rate, the
    /// faster one is cut into pieces of
    /// `max_volumetric_extrusion_rate_slope_segment_length` that slow down
    /// towards the slower one and speed up again after it, so that the
    /// flow changes by no more than this per second. Only slows down;
    /// arcs are not fitted while it is on. 0 turns it off.
    pub max_volumetric_extrusion_rate_slope: f64,
    /// Length in mm of the pieces of
    /// `max_volumetric_extrusion_rate_slope`: shorter pieces give smoother
    /// ramps and more G-code.
    pub max_volumetric_extrusion_rate_slope_segment_length: f64,
    /// Whether `max_volumetric_extrusion_rate_slope` ramps only outer walls
    /// and overhang walls; the other lines keep their speed but still set
    /// the flow those ramp from and to.
    pub extrusion_rate_smoothing_external_perimeter_only: bool,
    /// Pressure advance (linear advance) factor written at the start of the
    /// print: `M900 K` for Marlin, `SET_PRESSURE_ADVANCE` for Klipper. 0
    /// leaves the printer's own value.
    pub pressure_advance: f64,
    /// Colour of the filament of every extruder, as `#RRGGBB` separated by
    /// commas in the order of the extruders, such as `#FF8000,#202020`;
    /// empty for none. With more than one extruder (`extruder_count`) at
    /// most one colour per extruder; extruders without one keep their
    /// colour from the built-in palette. With one extruder any number is
    /// accepted (as projects of Bambu Studio bring them) and the first one
    /// is used. Thumbnails draw every object in the colour of its extruder,
    /// a `.gcode.3mf` names the colour of every filament, and
    /// `flush_from_colours` derives purge volumes from them. Changes
    /// nothing in the G-code itself.
    pub filament_colours: String,
    /// Kind of the filament of every extruder, such as `PLA` or `PETG`,
    /// separated by commas in the order of the extruders; empty for none.
    /// Letters, digits, spaces and `+-_.` only; at most one per extruder
    /// as with `filament_colours`. Only written to the `.gcode.3mf`
    /// container (`PLA` where none is given).
    pub filament_type: String,

    // Process
    /// Layer height.
    pub layer_height: f64,
    /// Height of the first layer.
    pub first_layer_height: f64,
    /// Whether layers after the first one get thinner where the surface of
    /// the model is shallow and thicker where it is steep, between
    /// `min_layer_height` and `max_layer_height`. `layer_height` then only
    /// sets the thickness of the top and bottom shells (`top_layers` or
    /// `bottom_layers` times `layer_height`) and the steepest overhang that
    /// needs no support.
    pub adaptive_layers: bool,
    /// Thinnest layer with adaptive layers, used where the surface is nearly
    /// flat. On a sloped surface layers are only so thick that the steps
    /// they leave are no higher than on a flat one printed at this height.
    pub min_layer_height: f64,
    /// Thickest layer with adaptive layers, used where the walls are steep.
    pub max_layer_height: f64,
    /// How closely adaptive layers follow a sloped surface, in percent:
    /// 100 keeps the steps on a slope no higher than on a flat surface
    /// printed at `min_layer_height`; 0 allows steps as high as
    /// `max_layer_height`, so that layers only get thinner to end on flat
    /// surfaces. In between, the allowed step height lies in proportion
    /// between the two.
    pub adaptive_layer_quality: f64,
    /// Largest change of the layer height from one layer to the next with
    /// adaptive layers or layer heights of height ranges, in percent of the
    /// thinner of the two: at 20 a layer is at most 1.2 times as thick or
    /// as thin as the one below, so that a change from thick to thin
    /// layers is spread over several layers, which get thinner before
    /// thin ones are needed, never thicker than asked for. 0 sets no limit.
    /// The first layer keeps its own height and is not included.
    pub layer_height_max_change: f64,
    /// Width of one extruded line.
    pub line_width: f64,
    /// Width of the lines of the first layer, usually a little wider than
    /// `line_width` so that it sticks better; on a raft the width of its
    /// lowest layer. 0 prints the first layer at `line_width`.
    pub first_layer_line_width: f64,
    /// Width of the lines of the outer wall; 0 takes `line_width`. The first
    /// layer prints at `first_layer_line_width` instead, if that is set.
    pub outer_wall_line_width: f64,
    /// Width of the lines of the inner walls; 0 takes `line_width`. The first
    /// layer prints at `first_layer_line_width` instead, if that is set.
    pub inner_wall_line_width: f64,
    /// Width of the lines of the sparse infill; 0 takes `line_width`. The first
    /// layer prints at `first_layer_line_width` instead, if that is set.
    pub sparse_infill_line_width: f64,
    /// Width of the lines of the solid infill inside the model and of the bottom surface; 0 takes `line_width`. The first
    /// layer prints at `first_layer_line_width` instead, if that is set.
    pub solid_infill_line_width: f64,
    /// Width of the lines of the top surfaces; 0 takes `line_width`. The first
    /// layer prints at `first_layer_line_width` instead, if that is set.
    pub top_surface_line_width: f64,
    /// Width of the lines of supports and their interface layers; 0 takes
    /// `line_width`. The first layer prints at `first_layer_line_width`
    /// instead, if that is set.
    pub support_line_width: f64,
    /// Number of wall loops.
    pub wall_loops: u32,
    /// Order in which the walls of a layer are printed.
    pub wall_order: WallOrder,
    /// How narrow parts are filled: `classic` or `arachne`.
    pub wall_generator: WallGenerator,
    /// With `wall_generator = arachne`, how long a line along the middle of
    /// a narrow region takes to part into two where the region gets wide
    /// enough for them, in percent of the nozzle diameter.
    pub wall_transition_length: f64,
    /// With `wall_generator = arachne`, the thinnest part of the model
    /// that gets a line, in percent of the nozzle diameter.
    pub min_feature_size: f64,
    /// With `wall_generator = arachne`, the narrowest line in a thin part
    /// of the model, in percent of the nozzle diameter: thinner parts get
    /// lines this wide.
    pub min_bead_width: f64,
    /// With `wall_generator = arachne`, over how many walls, counted from
    /// the middle of a tapering strip, its changing thickness is spread;
    /// the walls further out keep `line_width`.
    pub wall_distribution_count: u32,
    /// With `wall_generator = arachne`, the angle of a wedge from which on
    /// the number of walls no longer changes gradually where it gets
    /// thinner, in degrees: in steeper places (sharp corners) the walls keep
    /// their width and the middle stays open.
    pub wall_transition_angle: f64,
    /// Where the walls of a layer start and end.
    pub seam_position: SeamPosition,
    /// Seams set by hand: points on the bed as `X,Y` in mm (the coordinates
    /// of the G-code), separated by semicolons, such as `110,140;150,90`;
    /// empty for none. Every wall loop starts at its point nearest to the
    /// nearest of them, whatever `seam_position` says. Triangles of a model
    /// painted to take the seam win over the points.
    pub seam_points: String,
    /// Closed wall loops stop this far before where they started, in mm,
    /// so that the end does not bulge over the start at the seam; 0 for
    /// none.
    pub seam_gap: f64,
    /// The seam of every inner wall moves back along its loop by a line
    /// width for each wall it lies inside the outer one, so that the seams
    /// of the walls do not lie on top of each other.
    pub staggered_inner_seams: bool,
    /// Scarf joint seam: which closed wall loops start low and rise to the
    /// height of their layer over `seam_slope_min_length` with the flow
    /// growing in proportion to the height above the layer below, and at
    /// their end go over that ramp again with the flow shrinking, so that
    /// the two ends overlap like a scarf joint and no seam shows. Never on
    /// the first layer or in vase mode.
    pub seam_slope_type: SeamSlopeType,
    /// Height in millimetres above the layer below where the ramp of a
    /// scarf joint starts; 0 starts on the layer below, the layer height or
    /// more turns the ramp off.
    pub seam_slope_start_height: f64,
    /// Length in millimetres of the ramp of a scarf joint along the loop,
    /// at most the whole loop; 0 turns the scarf joint off.
    pub seam_slope_min_length: f64,
    /// Number of equal steps the ramp of a scarf joint is divided into; the
    /// flow follows the height from step to step.
    pub seam_slope_steps: u32,
    /// Whether closed inner walls also get a scarf joint, as
    /// `seam_slope_type` says for the outer walls.
    pub seam_slope_inner_walls: bool,
    /// Highest speed in mm/s on the ramp of a scarf joint and where the end
    /// of the loop goes over it again; 0 keeps the speed of the wall.
    pub scarf_joint_speed: f64,
    /// Multiplier on the material of both passes over the ramp of a scarf
    /// joint, on top of `flow_ratio`.
    pub scarf_joint_flow_ratio: f64,
    /// Whether the ramp of a scarf joint runs round the whole loop instead
    /// of `seam_slope_min_length`.
    pub seam_slope_entire_loop: bool,
    /// Whether scarf joints go only on smooth loops, where no sharp corner
    /// hides the seam: none of their corners sharper than
    /// `scarf_angle_threshold` and nowhere hanging over the layer below by
    /// more than `scarf_overhang_threshold`.
    pub seam_slope_conditional: bool,
    /// Sharpest corner in degrees (180 runs straight on) a loop may have
    /// to get a scarf joint with `seam_slope_conditional`.
    pub scarf_angle_threshold: f64,
    /// Largest share in percent of its line width a loop may hang over the
    /// edge of the layer below anywhere to get a scarf joint with
    /// `seam_slope_conditional`.
    pub scarf_overhang_threshold: f64,
    /// Whether top surfaces get only the outer wall: where nothing of the
    /// model lies on the layer above, the inner walls give way to the top
    /// surface, which reaches out to the outer wall. Strips narrower than
    /// three line widths keep their walls.
    pub only_one_wall_top: bool,
    /// One wall more on every other layer, so that the sparse infill is
    /// wedged between the walls; not with 0 walls, 0 % infill or in vase
    /// mode.
    pub alternate_extra_wall: bool,
    /// Solid infill also where a sloping wall of a layer within the top or
    /// bottom shell is closer than the walls are thick, so that sloping
    /// surfaces keep the thickness of the shells.
    pub ensure_vertical_shell_thickness: bool,
    /// Where a bridge cannot be anchored at both ends in any direction (an
    /// overhang hanging out into the air), lines that grow out from the
    /// layer below instead, each one a line width further out and resting
    /// on the one before; the walls of the layer follow them and lean on
    /// them instead of hanging in the air.
    pub extra_perimeters_on_overhangs: bool,
    /// Narrowest top surface in mm that gets only the outer wall with
    /// `only_one_wall_top`; narrower strips keep their walls. 0 takes three
    /// line widths.
    pub min_width_top_surface: f64,
    /// Whether travel moves go round holes and notches inside the part
    /// instead of crossing them over open air, which also spares their
    /// retraction.
    pub avoid_crossing_walls: bool,
    /// Whether the outer wall gets a rough, textured surface: its points
    /// are moved in and out at random.
    pub fuzzy_skin: bool,
    /// How far fuzzy skin moves the points of the outer wall, in and out
    /// together.
    pub fuzzy_skin_thickness: f64,
    /// Distance between the moved points of fuzzy skin.
    pub fuzzy_skin_point_distance: f64,
    /// Number of solid layers at the top.
    pub top_layers: u32,
    /// Number of solid layers at the bottom.
    pub bottom_layers: u32,
    /// Least thickness of the top shell in millimetres: where `top_layers`
    /// layers are thinner (thin layers), there are as many more as it
    /// takes. 0 turns it off, and so do 0 `top_layers`. For the whole
    /// plate; objects keep their own `top_layers`.
    pub top_shell_thickness: f64,
    /// Least thickness of the bottom shell in millimetres, like
    /// `top_shell_thickness` for `bottom_layers`.
    pub bottom_shell_thickness: f64,
    /// Pattern of the solid infill of top surfaces: the parts of a layer
    /// with nothing above them. Other solid infill and bridges keep
    /// rectilinear lines.
    pub top_surface_pattern: SurfacePattern,
    /// Pattern of the solid infill of the first layer, the bottom surface
    /// on the bed.
    pub bottom_surface_pattern: SurfacePattern,
    /// Pattern of the solid infill inside the part, below top and above
    /// bottom surfaces.
    pub internal_solid_pattern: SurfacePattern,
    /// Vase mode: above the solid bottom layers, the outer wall alone is
    /// printed as one line rising continuously, without seams, infill or
    /// top layers. With several islands each one rises as a spiral of its
    /// own, with a travel between them; holes of the outline are left out.
    /// One wall loop, no supports.
    pub spiral_vase: bool,
    /// Sparse infill density in percent.
    pub infill_density: f64,
    /// Sparse infill pattern.
    pub infill_pattern: InfillPattern,
    /// Direction of the infill lines in degrees from the X axis; every
    /// other layer is turned by 90 degrees. Triangles, the gyroid,
    /// honeycomb and cubic keep it on every layer; concentric loops and
    /// lightning have no direction.
    pub infill_angle: f64,
    /// Whether the lines of rectilinear sparse infill are joined into
    /// zig-zags along the walls. Saves travel moves and retractions but
    /// uses more material (on small areas up to a third more infill).
    /// Along solid infill and bridges the lines stay apart.
    pub infill_connect: bool,
    /// How far infill reaches into the innermost wall, in percent of the line width.
    pub infill_overlap: f64,
    /// Pieces of sparse infill smaller than this many square millimetres
    /// get solid infill instead: in narrow corners and small parts sparse
    /// lines carry nothing and cost travels. 0 turns it off.
    pub min_sparse_infill_area: f64,
    /// Whether sparse infill is combined over several layers: printed on
    /// every second or third layer only, with the material of all of them.
    /// Saves time; the walls and solid infill keep every layer.
    pub infill_combination: bool,
    /// How thick combined sparse infill may get in mm, the layers it
    /// combines together; 0 takes the nozzle diameter.
    pub infill_combination_max_layer_height: f64,
    /// Whether top surfaces are ironed: the hot nozzle passes over them
    /// once more with very little material to smooth them.
    pub ironing: bool,
    /// Which top surfaces are ironed: only the topmost one of every part
    /// (`top`) or every one (`all`).
    pub ironing_type: IroningType,
    /// Material extruded while ironing, in percent of a normal line.
    pub ironing_flow: f64,
    /// Distance between the lines of ironing.
    pub ironing_spacing: f64,
    /// Whether the top of the dense support interface is ironed like a top
    /// surface (with `ironing_flow`, `ironing_spacing` and
    /// `ironing_speed`), so that the surface printed on it comes out
    /// smoother.
    pub support_ironing: bool,
    /// Supports keep exactly `support_top_z_distance` below the surface
    /// they carry and `support_bottom_z_distance` above the model they
    /// stand on, instead of a whole number of layers, as if they had layers
    /// of their own: both gaps are rounded up to whole layers; the top of
    /// the support gets a thin layer of interface of its own height that
    /// makes up the difference, and the lowest layer of a support on the
    /// model reaches down by it. With layers of different heights the gaps
    /// follow their heights.
    pub independent_support_layer_height: bool,
    /// Number of skirt loops around the first layer.
    pub skirt_loops: u32,
    /// Distance between skirt and model.
    pub skirt_distance: f64,
    /// Number of layers the skirt goes up, the same loops on every one.
    pub skirt_height: u32,
    /// Whether the skirt goes up the whole height of the print as a wall
    /// against draughts (a draft shield), around everything the print
    /// covers on any layer.
    pub draft_shield: bool,
    /// Width of the brim attached to the first layer; 0 disables it.
    pub brim_width: f64,
    /// Where the brim goes: around the outside, inside the holes, both, or
    /// as ears at the sharp corners of the outside.
    pub brim_type: BrimType,
    /// Largest angle in degrees between the edges of a corner of the
    /// outside that gets an ear with `brim_type = ears`: 90 for right
    /// angles and sharper ones, 180 for every corner.
    pub brim_ears_max_angle: f64,
    /// How far along the outline on either side of a corner its angle is
    /// measured for brim ears, in mm, so that a corner rounded off by many
    /// short edges counts like a sharp one.
    pub brim_ears_detection_length: f64,
    /// Gap between the brim and the model in mm, so that the brim comes
    /// off more easily.
    pub brim_object_gap: f64,
    /// Number of layers of a raft under the model and its supports; 0
    /// prints the model straight on the bed. A raft replaces the brim, the
    /// skirt goes around the raft, and the model starts
    /// `raft_contact_distance` above the raft.
    pub raft_layers: u32,
    /// How far the raft reaches beyond the outline of the first layer of
    /// the model and its supports.
    pub raft_expansion: f64,
    /// Gap between the top of the raft and the first layer of the model,
    /// so that the raft comes off. Ignored with `support_soluble`: the
    /// model then lies right on the raft's top, which dissolves.
    pub raft_contact_distance: f64,
    /// How far the outline of the first layer is moved inwards, against
    /// the first layer squashing out wider than the model (elephant foot).
    /// 0 turns it off.
    pub elephant_foot_compensation: f64,
    /// How far the outer outline of every layer moves outwards (negative:
    /// inwards), against parts printing larger or smaller than modelled.
    pub xy_contour_compensation: f64,
    /// How far the holes of every layer grow (negative: shrink), against
    /// holes printing smaller than modelled.
    pub xy_hole_compensation: f64,
    /// Whether to print supports under overhangs and bridges.
    pub supports: bool,
    /// Shape of the supports: straight columns (`normal`) or branches that
    /// merge into trunks (`tree`).
    pub support_style: SupportStyle,
    /// Overhangs flatter than this angle from the horizontal, in degrees
    /// from 0 to 89, get supports; steeper ones print without. 0 supports
    /// what reaches more than half a line width beyond the layer below
    /// (about 45 degrees at a layer height of half the line width).
    pub support_threshold_angle: f64,
    /// Supports only stand on the build plate: a support that would stand
    /// on the model is left out.
    pub support_on_build_plate_only: bool,
    /// Distance between the lines of a support. A tree branch that carries
    /// this much overhang squared is as thick as a tip (see
    /// `tree_tip_diameter`); one carrying more has as much more cross-section.
    pub support_spacing: f64,
    /// Direction of the support lines in degrees from the X axis, 0 to
    /// 359; the dense interface crosses them.
    pub support_angle: f64,
    /// No support under small overhangs that stand alone: pieces smaller
    /// than 5 mm² with nothing hanging free right above or below them, such
    /// as the underside of a small bump or embossed text, which print well
    /// enough without.
    pub support_remove_small_overhangs: bool,
    /// Thickness of the lines inside the body of the supports, in mm: they
    /// are printed only on every few layers, that many together, thicker
    /// and in less time (Cura's support infill layer thickness). The loops
    /// around the supports and the interface stay on every layer. 0 prints
    /// them on every layer.
    pub support_layer_height: f64,
    /// Pattern of the body of the supports: `lines`, `grid` or `hollow`.
    pub support_pattern: SupportPattern,
    /// Normal supports (`support_style = normal`) reach this much farther
    /// out beyond what they carry, in millimetres, or less for a negative
    /// value; they still keep their distance to the model.
    pub support_expansion: f64,
    /// Tree supports: the steepest a branch leans from the vertical on its
    /// way down, in degrees from 0 (straight down) to 75. Branches lean
    /// towards each other at this angle to merge.
    pub tree_branch_angle: f64,
    /// Tree supports: diameter of a branch where it touches the surface it
    /// carries, in millimetres, at least two line widths; 0 means two line
    /// widths.
    pub tree_tip_diameter: f64,
    /// Tree supports: diameter of the thickest trunk, in millimetres, at
    /// least `tree_tip_diameter`; 0 means 20 line widths.
    pub tree_branch_diameter: f64,
    /// Tree supports: distance between the points where branches touch the
    /// surface they carry, in millimetres. Farther apart there are fewer
    /// branches, which saves time and material; the dense interface spans
    /// the gaps between them.
    pub tree_contact_spacing: f64,
    /// Number of densely filled support layers right under the surface they carry.
    pub support_interface_layers: u32,
    /// Number of densely filled support layers where a support stands on
    /// the model (bottom interface), so that it leaves a smoother surface
    /// there; 0 turns them off.
    pub support_bottom_interface_layers: u32,
    /// Pattern of the dense interface layers: `lines`, `concentric` or
    /// `grid`.
    pub support_interface_pattern: SupportInterfacePattern,
    /// Distance between the lines (or loops) of the dense interface, at
    /// least one line width; 0 means two line widths.
    pub support_interface_spacing: f64,
    /// Bridges up to this length in millimetres get no supports; 0 supports
    /// every bridge.
    pub support_bridge_length: f64,
    /// Gap between the top of a support and the surface it carries, in
    /// millimetres, rounded to whole layers, at least one layer; 0 means
    /// one layer, whatever its thickness. Where the layers differ in height
    /// (`adaptive_layers`, layer heights of height ranges) the layers right
    /// below the surface are counted until their heights add up to the
    /// distance, otherwise layers of `layer_height`. With `support_soluble`
    /// 0 means no gap and the distance may round to no layer at all.
    pub support_top_z_distance: f64,
    /// Gap between the model a support stands on and the support, in
    /// millimetres, rounded to whole layers like `support_top_z_distance`,
    /// at least one layer; 0 means one layer, whatever its thickness. With
    /// `support_soluble` 0 means no gap and the distance may round to no
    /// layer at all.
    pub support_bottom_z_distance: f64,
    /// Distance between a support and the sides of the model, in
    /// millimetres; 0 means one line width, or no gap with
    /// `support_soluble`.
    pub support_xy_distance: f64,
    /// Whether the supports are printed in a material that dissolves (or
    /// otherwise comes off without a gap), so that they may touch the
    /// model: 0 in `support_top_z_distance`, `support_bottom_z_distance`
    /// and `support_xy_distance` then means no gap at all, and the dense
    /// interface lies right under the surface it carries. The loop around
    /// a support that lies under a surface is printed as interface too.
    /// Usually goes with `support_extruder` or `support_interface_extruder`.
    pub support_soluble: bool,
    /// Extruder that prints the supports and the lower layers of a raft
    /// (counted from 1, like the extruders of objects); 0 keeps the
    /// extruder that prints skirt and brim, the lowest one the objects
    /// use. Only with more than one extruder (`extruder_count`); a number
    /// above it is reported and counts as 0.
    pub support_extruder: u32,
    /// Extruder that prints the dense support interface and the solid top
    /// layers of a raft (counted from 1); 0 takes the one of
    /// `support_extruder`. With an interface extruder of
    /// its own, the loop around a support that lies under a surface is
    /// printed as interface too, so that only the interface material
    /// touches the model there.
    pub support_interface_extruder: u32,
    /// Extruder that prints the outer walls of all objects (counted from
    /// 1); 0 keeps the extruder of the object or part. Like the other
    /// `*_extruder` settings of line types it goes before the extruder of
    /// the object or part and after painting: where triangles are painted
    /// or coloured, their extruder prints every line type. Only with more
    /// than one extruder (`extruder_count`); a number above it is reported
    /// and counts as 0.
    pub outer_wall_extruder: u32,
    /// Extruder of the inner walls; 0 as in `outer_wall_extruder`. Gap fill
    /// between the walls prints with the inner walls, or with the outer
    /// ones when there is only one wall (`wall_loops`).
    pub inner_wall_extruder: u32,
    /// Extruder of the sparse infill; 0 as in `outer_wall_extruder`.
    pub sparse_infill_extruder: u32,
    /// Extruder of the solid infill inside the part and of bridges; 0 as in
    /// `outer_wall_extruder`.
    pub solid_infill_extruder: u32,
    /// Extruder of the top surfaces and their ironing; 0 as in
    /// `outer_wall_extruder`.
    pub top_surface_extruder: u32,
    /// Extruder of the solid infill of the first layer; 0 as in
    /// `outer_wall_extruder`.
    pub bottom_surface_extruder: u32,
    /// Extruder of the brim; 0 keeps the one that prints the skirt. Has no
    /// effect with a raft (`raft_layers`).
    pub brim_extruder: u32,
    /// Side of the square tower that every tool change primes the new
    /// extruder into, on every layer up to the last tool change; 0 disables
    /// it. Only used with more than one extruder.
    pub prime_tower_width: f64,
    /// X of the centre of the prime tower on the bed.
    pub prime_tower_x: f64,
    /// Y of the centre of the prime tower on the bed.
    pub prime_tower_y: f64,
    /// Where the tool change G-code purges by itself, as the printers that
    /// flush into a chute do (it then uses `flush_length`): how much every
    /// tool change primes into the tower, in mm³. The purge volumes
    /// (`flush_volumes`) go to that G-code alone there.
    pub prime_volume: f64,
    /// After a change of filament, print the support still to come on the
    /// layer first, with the new filament, and flush that much less. Only
    /// with a printer that flushes into its chute, and only support without
    /// a filament of its own.
    pub flush_into_support: bool,
    /// After a change of filament, print sparse infill of the layer first,
    /// with the new filament, and flush that much less.
    pub flush_into_infill: bool,
    /// The object soaks up changes of filament as a whole, walls and all:
    /// its colours are those the changes leave it.
    pub flush_into_objects: bool,
    /// The printer has one nozzle that all filaments go through (AMS,
    /// MMU); off for printers with a nozzle per extruder.
    pub single_extruder_multi_material: bool,
    /// Keeps the extruders that are not printing from oozing: each one
    /// cools by `standby_temperature_delta` when it is put away, is heated
    /// again before it prints, and is switched off after its last use.
    /// Only for printers with a nozzle per extruder
    /// (`single_extruder_multi_material` off); it does nothing otherwise.
    pub ooze_prevention: bool,
    /// How much warmer an extruder that waits is than while it prints, in
    /// °C: negative to cool it, 0 to leave it until its last use.
    pub standby_temperature_delta: f64,
    /// How far the colour painted on a side reaches into the model, in mm;
    /// 0 for as deep as the walls (`wall_loops` × `line_width`). Orca's
    /// key of the same name, whose 0 means up to the middle of the model.
    pub mmu_segmented_region_max_width: f64,
    /// On every other layer, starting with the first, painted colours reach
    /// this deep instead, in mm, so that the colours interlock; 0 turns it
    /// off. Left out while `interlocking_beam` is on.
    pub mmu_segmented_region_interlocking_depth: f64,
    /// Where two extruders meet, builds beams of one into the other so that
    /// the colours hold together (Orca's "beam interlocking"); off by
    /// default.
    pub interlocking_beam: bool,
    /// Width of the beams of the interlocking structure, in mm.
    pub interlocking_beam_width: f64,
    /// The direction of the beams, in degrees.
    pub interlocking_orientation: f64,
    /// How many layers high a beam is.
    pub interlocking_beam_layer_count: u32,
    /// How far from the boundary between two extruders the structure
    /// reaches, in cells (a cell is two beam widths).
    pub interlocking_depth: u32,
    /// How far from the outside of the model no structure is made, in cells.
    pub interlocking_boundary_avoidance: u32,
    /// Width of the brim around the foot of the prime tower, on its lowest
    /// layer, in mm; 0 prints none.
    pub prime_tower_brim_width: f64,
    /// The wall around the prime tower.
    pub prime_tower_wall: TowerWall,
    /// Width of the ribs of a rib wall in mm, at most half the side of the
    /// tower.
    pub prime_tower_rib_width: f64,
    /// How much longer than the diagonal the ribs of a rib wall are at the
    /// foot of the tower, in mm; they shorten towards its top.
    pub prime_tower_extra_rib_length: f64,
    /// Rounds the corners of a rib wall.
    pub prime_tower_fillet_wall: bool,
    /// Opening angle of the cone of a cone wall in degrees.
    pub prime_tower_cone_angle: f64,
    /// Turns the prime tower about its centre, in degrees counter-clockwise.
    pub prime_tower_rotation_angle: f64,
    /// The extruder that prints the wall of the prime tower, from 1; it
    /// takes part in every layer of the tower. 0 leaves the wall to the
    /// extruders that change there.
    pub prime_tower_extruder: u32,
    /// In which order the extruders of a layer print.
    pub toolchange_ordering: ToolchangeOrdering,
    /// The sequence of the cyclic order, extruders from 1 like `3,1,2`;
    /// those not named follow in ascending order.
    pub toolchange_cyclic_order: String,
    /// The cyclic order holds on the first layer too.
    pub toolchange_cyclic_first_layer: bool,
    /// The sequence of the first layer, extruders from 1 like `2,1`; empty
    /// leaves it to the order of the other layers.
    pub first_layer_print_sequence: String,
    /// How much a tool change purges into the prime tower, in mm³ of
    /// filament, for every pair of extruders: `extruder_count` ×
    /// `extruder_count` numbers separated by commas, row by row, row i
    /// being the change from extruder i (counted from 0) and column j the
    /// change to extruder j, such as `0,50,200,0` for two extruders; a `;`
    /// may end a row (`0,50;200,0`). The diagonal is ignored. With one
    /// extruder any square table is accepted and not used. Empty: every
    /// tool change shares the solid tower layer with the other changes of
    /// its layer.
    pub flush_volumes: String,
    /// Factor on every value of `flush_volumes`, also on the volumes that
    /// `flush_from_colours` derives.
    pub flush_multiplier: f64,
    /// Whether, while `flush_volumes` is empty and there is more than one
    /// extruder, the purge volumes are derived from `filament_colours`,
    /// which then needs a colour for every extruder. A change from colour
    /// A to colour B purges 50 + 500 × max(0, L(B) − L(A)) + 100 × D mm³
    /// (times `flush_multiplier`), where L is the lightness of a colour
    /// from 0 (black) to 1 (white), the square root of 0.2126 r² + 0.7152
    /// g² + 0.0722 b² with r, g, b from 0 to 1, and D the distance of the
    /// two colours from 0 (same) to 1 (black and white), the square root
    /// of the mean of the squared differences of r, g and b. So black to
    /// white purges 650 mm³, white to black 150 and a change between equal
    /// colours 50: a dark colour shows through a light one. Own rule of
    /// thumb, not measured.
    pub flush_from_colours: bool,
    /// Whether every object on the plate is printed completely, all its
    /// layers, before the next one starts, lowest first; between objects
    /// the nozzle rises above everything printed. The objects must stand
    /// `extruder_clearance_radius` apart, and all but the last one printed
    /// must be no taller than `gantry_height`, unless nothing printed after
    /// it reaches into the Y range of its upper part (`lid_height`). Every object gets its own
    /// brim; the skirt goes round the first object only, and there is no
    /// prime tower.
    pub sequential_print: bool,
    /// With `sequential_print`: radius around the nozzle that the print
    /// head takes up below the height of the objects; objects must be at
    /// least this far apart.
    pub extruder_clearance_radius: f64,
    /// With `sequential_print`: height of the lowest part of the gantry
    /// (the X axis) above the tip of the nozzle; every object but the last
    /// one printed must be lower.
    pub gantry_height: f64,
    /// With `sequential_print`: height of the lid or the top of the print
    /// head above the tip of the nozzle; only the last object printed may
    /// be taller. An object between `gantry_height` and this may stand
    /// where no object printed after it reaches into the Y range of its
    /// upper part, because the gantry rod only passes there. 0 uses
    /// `gantry_height`, as every object but the last one then has to stay
    /// below that.
    pub lid_height: f64,
    /// Whether arranging packs the objects by their convex outlines seen
    /// from above instead of their bounding rectangles, so round, slanted
    /// and triangular objects stand closer together. Off, arranging fills
    /// rows of rectangles as before.
    pub arrange_outlines: bool,
    /// Whether arranging may also turn objects about Z in steps of 45° where
    /// that packs them closer; the slicer turns the models it arranges, the
    /// desktop app adds the turn to their rotation. Packs by outlines even
    /// without `arrange_outlines`.
    pub arrange_rotation: bool,
    /// Whether arranging packs the objects by their real outlines seen
    /// from above, not their convex ones, so that L- and U-shapes reach into
    /// each other and small objects stand in the hollow of large ones; the
    /// overlap warning then compares the real outlines as well. Packs by
    /// outlines even without `arrange_outlines`. With `sequential_print`
    /// the convex outlines stay, as the print head needs its clearance
    /// around them.
    pub arrange_nonconvex: bool,

    // Speeds
    /// Speed of the outermost wall.
    pub outer_wall_speed: f64,
    /// Speed of inner walls.
    pub inner_wall_speed: f64,
    /// Speed of solid and sparse infill.
    pub infill_speed: f64,
    /// Speed of bridges: solid infill with nothing below it.
    pub bridge_speed: f64,
    /// Speed of top surfaces: the solid infill with nothing above it, which
    /// stays visible ("Top surface" in the G-code). 0 prints them at
    /// `infill_speed`.
    pub top_surface_speed: f64,
    /// Speed of gap infill: lines in gaps too narrow for another wall. 0
    /// prints them at `inner_wall_speed`.
    pub gap_infill_speed: f64,
    /// Speed of small wall loops, around holes, pins and fine details, so
    /// that they keep their shape; walls print no faster than this where
    /// their loop is no longer than a circle of `small_perimeter_threshold`
    /// radius. 0 turns it off.
    pub small_perimeter_speed: f64,
    /// Radius in millimetres of the largest circle whose wall loop counts as
    /// small (see `small_perimeter_speed`).
    pub small_perimeter_threshold: f64,
    /// Speed of walls where more than half the line hangs over the edge of
    /// the layer below; these parts of walls are printed as overhang walls
    /// with `overhang_fan_speed`. 0 turns it off: walls keep their speed.
    pub overhang_speed: f64,
    /// Speed of walls that hang free entirely, the middle of the line more
    /// than half a line width beyond the edge of the layer below; only with
    /// `overhang_speed`. 0 turns it off: they print at `overhang_speed`.
    pub overhang_speed_full: f64,
    /// Speed of walls where more than a tenth and up to a quarter of the
    /// line width hangs over the edge of the layer below (Orca's band from
    /// 10 % to 25 %). Like the other three bands it takes precedence over
    /// `overhang_speed` and `overhang_speed_full` where set; 0 leaves the
    /// band to them, or to the wall speed.
    pub overhang_1_4_speed: f64,
    /// Speed of walls where more than a quarter and up to half of the line
    /// width hangs over the layer below, see `overhang_1_4_speed`.
    pub overhang_2_4_speed: f64,
    /// Speed of walls where more than half and up to three quarters of the
    /// line width hangs over the layer below, see `overhang_1_4_speed`.
    pub overhang_3_4_speed: f64,
    /// Speed of walls where more than three quarters of the line width
    /// hangs over the layer below, up to walls that hang free entirely, see
    /// `overhang_1_4_speed`.
    pub overhang_4_4_speed: f64,
    /// Speed of ironing.
    pub ironing_speed: f64,
    /// Speed of supports; 0 prints them at `infill_speed`.
    pub support_speed: f64,
    /// Speed of the dense support interface layers; 0 prints them at
    /// `support_speed`.
    pub support_interface_speed: f64,
    /// Multiplier on the extruded amount of bridges, on top of `flow_ratio`.
    pub bridge_flow: f64,
    /// Whether bridges are round strands as thick as the nozzle:
    /// `nozzle_diameter` wide and that far apart, with the material of a
    /// round strand. They hang more reliably over long gaps than flat lines
    /// of the layer height, but look rougher from below.
    pub thick_bridges: bool,
    /// Speed of all extrusion on the first layer.
    pub first_layer_speed: f64,
    /// Speed of moves without extrusion.
    pub travel_speed: f64,
    /// Acceleration of the printer in mm/s². Only used to estimate the
    /// print time; it is not written to the G-code, unless an acceleration
    /// of a line type below is set and this one stands in for the others.
    pub acceleration: f64,
    /// Acceleration of outer walls and overhanging walls in mm/s², written to
    /// the G-code (`M204 S`, Klipper `SET_VELOCITY_LIMIT ACCEL`) where it
    /// changes; 0 takes `acceleration`. Only with one of these set are
    /// accelerations written at all.
    pub outer_wall_acceleration: f64,
    /// Acceleration of inner walls and gap infill in mm/s², written to the
    /// G-code (`M204 S`, Klipper `SET_VELOCITY_LIMIT ACCEL`) where it changes;
    /// 0 takes `acceleration`. Only with one of these set are accelerations
    /// written at all.
    pub inner_wall_acceleration: f64,
    /// Acceleration of top surfaces in mm/s², written to the G-code (`M204 S`,
    /// Klipper `SET_VELOCITY_LIMIT ACCEL`) where it changes; 0 takes
    /// `acceleration`. Only with one of these set are accelerations written at
    /// all.
    pub top_surface_acceleration: f64,
    /// Acceleration of sparse and solid infill and the bottom surface in mm/s²,
    /// written to the G-code (`M204 S`, Klipper `SET_VELOCITY_LIMIT ACCEL`)
    /// where it changes; 0 takes `acceleration`. Only with one of these set are
    /// accelerations written at all.
    pub infill_acceleration: f64,
    /// Acceleration of bridges in mm/s², written to the G-code (`M204 S`,
    /// Klipper `SET_VELOCITY_LIMIT ACCEL`) where it changes; 0 takes
    /// `acceleration`. Only with one of these set are accelerations written at
    /// all.
    pub bridge_acceleration: f64,
    /// Acceleration of travel moves in mm/s², written to the G-code (`M204 S`,
    /// Klipper `SET_VELOCITY_LIMIT ACCEL`) where it changes; 0 takes
    /// `acceleration`. Only with one of these set are accelerations written at
    /// all.
    pub travel_acceleration: f64,
    /// Acceleration of everything printed on the first layer in mm/s², written
    /// to the G-code (`M204 S`, Klipper `SET_VELOCITY_LIMIT ACCEL`) where it
    /// changes; 0 takes `acceleration`. Only with one of these set are
    /// accelerations written at all.
    pub first_layer_acceleration: f64,
    /// Largest speed change in mm/s the printer makes at once, for example
    /// at a corner. Only used to estimate the print time.
    pub jerk: f64,
    /// Seconds one `G28` (homing) in the start and end G-code takes. Only
    /// used to estimate the print time.
    pub homing_time: f64,
    /// How fast the nozzle heats up (and cools down), in °C per second.
    /// Only used to estimate the print time: waits for the nozzle (`M109`,
    /// `M116`) count with this rate. 0 leaves heating the nozzle out of the
    /// estimate.
    pub nozzle_heat_rate: f64,
    /// How fast the bed heats up (and cools down), in °C per second. Only
    /// used to estimate the print time: waits for the bed (`M190`, `M116`)
    /// count with this rate. 0 leaves heating the bed out of the estimate.
    pub bed_heat_rate: f64,
    /// Temperature of the nozzle and the bed before the print, for the
    /// time estimate of heating.
    pub ambient_temp: f64,
    /// Highest speed of the X axis in mm/s (Marlin `M203 X`); 0 for no
    /// limit. The time estimate slows every move so that its share along X
    /// stays within it. With Klipper the smaller of this and `max_speed_y`
    /// is the speed limit of the nozzle in any direction (`max_velocity`).
    pub max_speed_x: f64,
    /// Highest speed of the Y axis in mm/s (`M203 Y`); 0 for no limit.
    pub max_speed_y: f64,
    /// Highest speed of the Z axis in mm/s (`M203 Z`, Klipper
    /// `max_z_velocity`); 0 for no limit.
    pub max_speed_z: f64,
    /// Highest speed of the filament in mm/s (`M203 E`, Klipper
    /// `max_extrude_only_velocity`, there only for moves of the filament
    /// alone); 0 for no limit.
    pub max_speed_e: f64,
    /// Highest acceleration of the X axis in mm/s² (`M201 X`); 0 for no
    /// limit. The time estimate lowers the acceleration of every move so
    /// that its share along X stays within it.
    pub max_accel_x: f64,
    /// Highest acceleration of the Y axis in mm/s² (`M201 Y`); 0 for no
    /// limit.
    pub max_accel_y: f64,
    /// Highest acceleration of the Z axis in mm/s² (`M201 Z`, Klipper
    /// `max_z_accel`); 0 for no limit.
    pub max_accel_z: f64,
    /// Highest acceleration of the filament in mm/s² (`M201 E`, Klipper
    /// `max_extrude_only_accel`, there only for moves of the filament
    /// alone); 0 for no limit.
    pub max_accel_e: f64,
    /// Highest acceleration of moves that extrude, in mm/s² (`M204 P`); 0
    /// for no limit beyond `acceleration`. Klipper has one acceleration for
    /// all moves, the smallest of `acceleration`, this and
    /// `max_accel_travel`.
    pub max_accel_extruding: f64,
    /// Highest acceleration of moves without extrusion, in mm/s² (`M204
    /// T`); 0 for no limit beyond `acceleration`.
    pub max_accel_travel: f64,
    /// With `flavor = marlin`: acceleration of moves of the filament alone
    /// (retraction and its undoing) in mm/s² (`M204 R`); 0 for none, when
    /// they accelerate like travel.
    pub max_accel_retracting: f64,
    /// With `flavor = marlin`: the most the velocity along X changes at
    /// once, in mm/s (`M205 X`); 0 for no limit beyond `jerk`. The time
    /// estimate takes corners with the smaller of the two.
    pub max_jerk_x: f64,
    /// With `flavor = marlin`: the most the velocity along Y changes at
    /// once, in mm/s (`M205 Y`); 0 for no limit beyond `jerk`.
    pub max_jerk_y: f64,
    /// With `flavor = marlin` and corners by jerk (`junction_deviation` =
    /// 0): the most the velocity along Z changes at once, in mm/s (`M205
    /// Z`); the time estimate slows the junctions of moves that start or
    /// stop Z. 0 for no limit.
    pub max_jerk_z: f64,
    /// With `flavor = marlin` and corners by jerk: the most the velocity of
    /// the filament changes at once, in mm/s (`M205 E`), for example where
    /// a retraction starts or a line begins to extrude. 0 for no limit.
    pub max_jerk_e: f64,
    /// With `flavor = klipper`: the speed in mm/s at which the printer
    /// takes a 90° corner at `acceleration` (Klipper's
    /// `square_corner_velocity`); the time estimate takes the corners of
    /// Klipper with it instead of `jerk`.
    pub square_corner_velocity: f64,
    /// With `flavor = klipper`: the share of every move that is at least
    /// travelled at its top speed (Klipper's `minimum_cruise_ratio`); short
    /// moves reach a lower top speed. 0 turns it off.
    pub minimum_cruise_ratio: f64,
    /// With `flavor = marlin`: the junction deviation in mm (`M205 J`); the
    /// time estimate takes corners with it instead of `jerk`. 0 keeps
    /// `jerk`.
    pub junction_deviation: f64,
    /// Writes the machine limits above before the start G-code, so the
    /// printer runs as the estimate assumes: for Marlin `max_speed_*`,
    /// `max_accel_*`, `acceleration`, `jerk` or `junction_deviation` as
    /// `M201`, `M203`, `M204` and `M205`; for Klipper the speed limit of
    /// the nozzle, the acceleration, `square_corner_velocity` and
    /// `minimum_cruise_ratio` as `SET_VELOCITY_LIMIT` (the limits of Z and
    /// of the filament stay those of `printer.cfg`). Limits that the start
    /// G-code itself sets hold for the estimate from there on.
    pub emit_machine_limits: bool,

    // Retraction
    /// Filament length pulled back before a travel move; 0 disables retraction.
    pub retraction_length: f64,
    /// Filament pulled back before a change to another extruder, in
    /// millimetres, and pushed forward again when the extruder prints next;
    /// 0 takes `retraction_length`.
    pub retraction_length_toolchange: f64,
    /// The firmware retracts: `G10` and `G11` in place of moves of the
    /// filament, with the length and speeds set in the printer. Retraction
    /// still needs a `retraction_length` above 0; there is no wipe.
    pub firmware_retraction: bool,
    /// Speed of retraction and unretraction.
    pub retraction_speed: f64,
    /// Speed of pushing the filament forward again after a retraction; 0
    /// takes `retraction_speed`.
    pub deretraction_speed: f64,
    /// Filament pushed forward after a retraction beyond what was pulled
    /// back, in millimetres, against a thin start of the next line;
    /// negative values push less.
    pub retract_restart_extra: f64,
    /// Travel moves shorter than this do not retract.
    pub retraction_min_travel: f64,
    /// Nozzle lift during retracted travel moves; 0 disables it.
    pub z_hop: f64,
    /// The nozzle only lifts (`z_hop`) on layers at least this high, in
    /// millimetres.
    pub z_hop_above: f64,
    /// The nozzle only lifts (`z_hop`) on layers at most this high, in
    /// millimetres; 0 sets no limit.
    pub z_hop_below: f64,
    /// How the nozzle lifts: `normal`, `slope` or `spiral`.
    pub z_hop_type: ZHopType,
    /// Angle above the horizontal at which the nozzle lifts with
    /// `z_hop_type` `slope` or `spiral`, in degrees.
    pub travel_slope: f64,
    /// Retract (and wipe) before going up to the next layer, whatever the
    /// travel there.
    pub retract_on_layer_change: bool,
    /// Before a travel, the nozzle goes back this far along the line just
    /// printed while it retracts, wiping off what oozes; 0 turns it off.
    pub wipe_distance: f64,
    /// Speed of that wipe in mm/s; 0 takes `travel_speed`.
    pub wipe_speed: f64,
    /// Share of the retraction, in percent, pulled back in place before
    /// the wipe; the rest is pulled back on the way of the wipe.
    pub retract_before_wipe: f64,
    /// At the end of every wall loop the nozzle moves a nozzle diameter
    /// into the part before it travels on, so that what oozes stays
    /// inside and the seam shows less.
    pub wipe_on_loops: bool,
    /// The nozzle comes to every outer wall loop from a nozzle diameter
    /// inside the part, where a retracted filament is pushed forward
    /// again, so that no blob shows at the seam.
    pub wipe_before_external_loop: bool,

    // Custom G-code
    /// G-code inserted before the print. `{setting_name}` placeholders are
    /// replaced, also with a number added or taken away, such as
    /// `{nozzle_temp_first_layer-20}`; `{initial_extruder}` is the extruder
    /// the print starts with, counted from 0 as in `T<n>`. A line
    /// `T{initial_extruder}` selects it, and the print does not select it
    /// again.
    pub start_gcode: String,
    /// G-code inserted after the print. Placeholders as in `start_gcode`;
    /// `{max_layer_z}` is the height of the top layer, and `{min(a, b)}`
    /// the smaller of two numbers or placeholders, such as
    /// `{min(max_layer_z+100, 250)}`.
    pub end_gcode: String,
    /// G-code inserted at every tool change, after the old extruder has
    /// retracted and before `T<n>` selects the new one. Besides
    /// `{setting_name}`, `{previous_extruder}` and `{next_extruder}` are
    /// replaced, counted from 0 as in `T<n>`. A line `T{next_extruder}`
    /// selects the new extruder in place of the `T<n>` after the G-code, so
    /// that the G-code can wrap the change, as Bambu Lab printers need.
    /// `{flush_length}` is what the change flushes, in mm of filament: the
    /// volume of `flush_volumes` (times `flush_multiplier`; 280 mm³ without
    /// one) less what support or infill take up; `{flush_length_1}` to
    /// `{flush_length_4}` split it into parts of about 135 mm³, the unused
    /// ones 0, as Bambu Studio does. G-code that uses them flushes into the
    /// printer's chute, and the prime tower then only primes
    /// (`prime_volume`).
    pub toolchange_gcode: String,
    /// G-code for the filament, after the start G-code and after every
    /// change to it. Placeholders as in `start_gcode`, and `{extruder}`, the
    /// extruder of the filament, counted from 0.
    pub filament_start_gcode: String,
    /// G-code for the filament before a change away from it and before the
    /// end G-code. Placeholders as in `filament_start_gcode`.
    pub filament_end_gcode: String,
    /// Name of the output file where the command line is given none,
    /// beside the first model. Placeholders as in `start_gcode`, and
    /// `{input_filename_base}` (the name of the model without its
    /// extension), `{print_time}` (such as `1h02m03s`) and
    /// `{used_filament_length}` (in mm). A name ending in `.gcode.3mf`
    /// gives the container of Bambu Lab printers.
    pub filename_format: String,
    /// G-code at the very top of the file, before anything else, for
    /// printers that read the time and filament of a print from its first
    /// lines. Placeholders as in `start_gcode`, and `{print_time_total_sec}`
    /// (the estimated time in seconds), `{print_time_day}`,
    /// `{print_time_hour}`, `{print_time_minute}`, `{print_time_sec}` (its
    /// parts) and `{used_filament_length}` (in mm).
    pub file_start_gcode: String,
    /// G-code between the objects of a sequential print, once the nozzle
    /// is up above everything printed so far and before it goes over to
    /// the next object. Placeholders as in `start_gcode`, and
    /// `{max_layer_z}`, the height printed up to, in mm.
    pub printing_by_object_gcode: String,
    /// G-code inserted wherever the kind of line changes (outer wall,
    /// infill, support, ...), right after the `;TYPE:` comment.
    /// Placeholders as in `start_gcode`, and `{extrusion_role}`, the kind as
    /// in that comment.
    pub change_extrusion_role_gcode: String,
    /// G-code inserted at the start of every layer, right after the
    /// `;LAYER_CHANGE` comment and before the nozzle moves to the new
    /// height. Placeholders as in `start_gcode`, and `{layer_num}` (the
    /// layer, counted from 0 over the whole print), `{layer_z}` (its height
    /// in mm) and `{total_layer_count}`.
    pub before_layer_change_gcode: String,
    /// G-code inserted at the start of every layer after
    /// `before_layer_change_gcode`, such as the layer progress of a
    /// printer's display (`M73 L{layer_num+1}`). Placeholders as there.
    pub layer_change_gcode: String,
    /// G-code inserted at the start of every layer after
    /// `layer_change_gcode` to take a picture for a timelapse, such as
    /// `TIMELAPSE_TAKE_FRAME` for Klipper. Placeholders as there.
    pub timelapse_gcode: String,
    /// Heights in mm, separated by commas, at which the print pauses: before
    /// the first layer whose top lies at or above each height, the printer
    /// gets `pause_gcode`, such as to insert a magnet or change the
    /// filament by hand. Empty for none.
    pub pause_heights: String,
    /// G-code that pauses the print, see `pause_heights`; empty for the
    /// usual command of the flavor (`M601` for Marlin, `PAUSE` for
    /// Klipper). Placeholders as in `before_layer_change_gcode`.
    pub pause_gcode: String,
    /// Heights in mm, separated by commas, at which the filament is changed
    /// by hand for another colour: before the first layer whose top lies at
    /// or above each height, the printer gets `colour_change_gcode`. Empty
    /// for none.
    pub colour_change_heights: String,
    /// G-code that has the filament changed by hand, see
    /// `colour_change_heights`; empty for `M600`. Placeholders as in
    /// `before_layer_change_gcode`.
    pub colour_change_gcode: String,
    /// Changes to another extruder (another filament of a printer with
    /// several, such as the AMS) at heights, as `height:extruder` pairs
    /// separated by commas, such as `0.4:2,3:1`: from the first layer whose
    /// top lies at or above the height, everything the objects print is
    /// printed with that extruder (counted from 1), whatever extruder the
    /// objects ask for. Only with more than one extruder
    /// (`extruder_count`); empty for none.
    pub extruder_changes: String,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            technology: Technology::Fdm,
            bed_size_x: 220.0,
            bed_size_y: 220.0,
            max_print_height: 250.0,
            bed_origin_x: 0.0,
            bed_origin_y: 0.0,
            bed_round: false,
            bed_exclude_area: String::new(),
            nozzle_diameter: 0.4,
            printer_model: String::new(),
            printer_preset: String::new(),
            nozzle_type: NozzleType::None,
            bed_type: BedType::None,
            flavor: Flavor::Marlin,
            dialect: Dialect::Standard,
            extrusion_mode: ExtrusionMode::Relative,
            arc_fitting: false,
            arc_tolerance: 0.01,
            label_objects: false,
            thumbnails: String::new(),
            extruder_count: 1,
            extruder_offsets: String::new(),
            filament_diameter: 1.75,
            filament_density: 1.24,
            flow_ratio: 1.0,
            nozzle_temp: 210.0,
            nozzle_temp_first_layer: 215.0,
            bed_temp: 60.0,
            bed_temp_first_layer: 60.0,
            fan_speed: 100.0,
            fan_off_layers: 1,
            full_fan_speed_layer: 0,
            bridge_fan_speed: 100.0,
            fan_layer_time: 0.0,
            fan_max_speed: 100.0,
            overhang_fan_speed: 100.0,
            support_interface_fan_speed: -1.0,
            min_layer_time: 0.0,
            min_print_speed: 10.0,
            max_volumetric_speed: 0.0,
            filament_max_volumetric_speed: String::new(),
            filament_nozzle_temp: String::new(),
            filament_nozzle_temp_first_layer: String::new(),
            filament_bed_temp: String::new(),
            filament_bed_temp_first_layer: String::new(),
            filament_flow_ratio: String::new(),
            filament_fan_speed: String::new(),
            filament_fan_off_layers: String::new(),
            filament_overhang_fan_speed: String::new(),
            filament_min_layer_time: String::new(),
            filament_pressure_advance: String::new(),
            filament_retraction_length: String::new(),
            filament_densities: String::new(),
            max_external_volumetric_speed: 0.0,
            filament_max_external_volumetric_speed: String::new(),
            max_volumetric_extrusion_rate_slope: 0.0,
            max_volumetric_extrusion_rate_slope_segment_length: 3.0,
            extrusion_rate_smoothing_external_perimeter_only: false,
            pressure_advance: 0.0,
            filament_colours: String::new(),
            filament_type: String::new(),
            layer_height: 0.2,
            first_layer_height: 0.2,
            adaptive_layers: false,
            min_layer_height: 0.1,
            max_layer_height: 0.3,
            adaptive_layer_quality: 100.0,
            layer_height_max_change: 0.0,
            line_width: 0.45,
            first_layer_line_width: 0.0,
            outer_wall_line_width: 0.0,
            inner_wall_line_width: 0.0,
            sparse_infill_line_width: 0.0,
            solid_infill_line_width: 0.0,
            top_surface_line_width: 0.0,
            support_line_width: 0.0,
            wall_loops: 2,
            wall_order: WallOrder::InnerOuter,
            wall_generator: WallGenerator::Classic,
            wall_transition_length: 100.0,
            min_feature_size: 25.0,
            min_bead_width: 85.0,
            wall_distribution_count: 1,
            wall_transition_angle: 10.0,
            seam_position: SeamPosition::Rear,
            seam_points: String::new(),
            seam_slope_type: SeamSlopeType::None,
            seam_slope_start_height: 0.0,
            seam_slope_min_length: 20.0,
            seam_gap: 0.0,
            staggered_inner_seams: false,
            seam_slope_steps: 10,
            seam_slope_inner_walls: false,
            scarf_joint_speed: 0.0,
            scarf_joint_flow_ratio: 1.0,
            seam_slope_entire_loop: false,
            seam_slope_conditional: false,
            scarf_angle_threshold: 155.0,
            scarf_overhang_threshold: 40.0,
            only_one_wall_top: false,
            alternate_extra_wall: false,
            ensure_vertical_shell_thickness: false,
            extra_perimeters_on_overhangs: false,
            min_width_top_surface: 0.0,
            avoid_crossing_walls: false,
            fuzzy_skin: false,
            fuzzy_skin_thickness: 0.3,
            fuzzy_skin_point_distance: 0.8,
            top_layers: 5,
            bottom_layers: 4,
            top_shell_thickness: 0.0,
            bottom_shell_thickness: 0.0,
            top_surface_pattern: SurfacePattern::Rectilinear,
            bottom_surface_pattern: SurfacePattern::Rectilinear,
            internal_solid_pattern: SurfacePattern::Rectilinear,
            spiral_vase: false,
            infill_density: 15.0,
            infill_pattern: InfillPattern::Grid,
            infill_angle: 45.0,
            infill_connect: true,
            infill_overlap: 15.0,
            min_sparse_infill_area: 0.0,
            infill_combination: false,
            infill_combination_max_layer_height: 0.0,
            ironing: false,
            ironing_type: IroningType::All,
            ironing_flow: 10.0,
            ironing_spacing: 0.1,
            skirt_loops: 2,
            skirt_distance: 4.0,
            skirt_height: 1,
            draft_shield: false,
            brim_width: 0.0,
            brim_type: BrimType::Outer,
            brim_ears_max_angle: 125.0,
            brim_ears_detection_length: 1.0,
            brim_object_gap: 0.0,
            raft_layers: 0,
            raft_expansion: 1.5,
            raft_contact_distance: 0.1,
            elephant_foot_compensation: 0.0,
            xy_contour_compensation: 0.0,
            xy_hole_compensation: 0.0,
            supports: false,
            support_style: SupportStyle::Normal,
            support_spacing: 2.5,
            support_angle: 45.0,
            support_pattern: SupportPattern::Lines,
            support_layer_height: 0.0,
            support_remove_small_overhangs: false,
            support_ironing: false,
            independent_support_layer_height: false,
            support_expansion: 0.0,
            tree_branch_angle: 45.0,
            support_threshold_angle: 0.0,
            support_on_build_plate_only: false,
            tree_tip_diameter: 0.0,
            tree_branch_diameter: 0.0,
            tree_contact_spacing: 5.0,
            support_interface_layers: 2,
            support_bottom_interface_layers: 0,
            support_interface_pattern: SupportInterfacePattern::Lines,
            support_interface_spacing: 0.0,
            support_bridge_length: 10.0,
            support_top_z_distance: 0.0,
            support_bottom_z_distance: 0.0,
            support_xy_distance: 0.0,
            support_soluble: false,
            support_extruder: 0,
            support_interface_extruder: 0,
            outer_wall_extruder: 0,
            inner_wall_extruder: 0,
            sparse_infill_extruder: 0,
            solid_infill_extruder: 0,
            top_surface_extruder: 0,
            bottom_surface_extruder: 0,
            brim_extruder: 0,
            prime_tower_width: 15.0,
            prime_tower_x: 190.0,
            prime_tower_y: 190.0,
            prime_volume: 45.0,
            flush_into_support: false,
            flush_into_infill: false,
            flush_into_objects: false,
            single_extruder_multi_material: true,
            ooze_prevention: false,
            standby_temperature_delta: -5.0,
            mmu_segmented_region_max_width: 0.0,
            mmu_segmented_region_interlocking_depth: 0.0,
            interlocking_beam: false,
            interlocking_beam_width: 0.8,
            interlocking_orientation: 22.5,
            interlocking_beam_layer_count: 2,
            interlocking_depth: 2,
            interlocking_boundary_avoidance: 2,
            prime_tower_brim_width: 0.0,
            prime_tower_wall: TowerWall::Rectangle,
            prime_tower_rib_width: 8.0,
            prime_tower_extra_rib_length: 0.0,
            prime_tower_fillet_wall: true,
            prime_tower_cone_angle: 30.0,
            prime_tower_rotation_angle: 0.0,
            prime_tower_extruder: 0,
            toolchange_ordering: ToolchangeOrdering::Default,
            toolchange_cyclic_order: String::new(),
            toolchange_cyclic_first_layer: false,
            first_layer_print_sequence: String::new(),
            flush_volumes: String::new(),
            flush_multiplier: 1.0,
            flush_from_colours: false,
            sequential_print: false,
            extruder_clearance_radius: 35.0,
            gantry_height: 20.0,
            lid_height: 0.0,
            arrange_outlines: false,
            arrange_rotation: false,
            arrange_nonconvex: false,
            outer_wall_speed: 40.0,
            inner_wall_speed: 60.0,
            infill_speed: 80.0,
            bridge_speed: 30.0,
            top_surface_speed: 0.0,
            gap_infill_speed: 0.0,
            small_perimeter_speed: 0.0,
            small_perimeter_threshold: 5.0,
            overhang_speed: 0.0,
            overhang_speed_full: 0.0,
            overhang_1_4_speed: 0.0,
            overhang_2_4_speed: 0.0,
            overhang_3_4_speed: 0.0,
            overhang_4_4_speed: 0.0,
            ironing_speed: 20.0,
            support_speed: 0.0,
            support_interface_speed: 0.0,
            bridge_flow: 1.0,
            thick_bridges: false,
            first_layer_speed: 25.0,
            travel_speed: 150.0,
            acceleration: 1000.0,
            outer_wall_acceleration: 0.0,
            inner_wall_acceleration: 0.0,
            top_surface_acceleration: 0.0,
            infill_acceleration: 0.0,
            bridge_acceleration: 0.0,
            travel_acceleration: 0.0,
            first_layer_acceleration: 0.0,
            jerk: 8.0,
            homing_time: 10.0,
            nozzle_heat_rate: 0.0,
            bed_heat_rate: 0.0,
            ambient_temp: 25.0,
            max_speed_x: 0.0,
            max_speed_y: 0.0,
            max_speed_z: 0.0,
            max_speed_e: 0.0,
            max_accel_x: 0.0,
            max_accel_y: 0.0,
            max_accel_z: 0.0,
            max_accel_e: 0.0,
            max_accel_extruding: 0.0,
            max_accel_travel: 0.0,
            max_accel_retracting: 0.0,
            max_jerk_x: 0.0,
            max_jerk_y: 0.0,
            max_jerk_z: 0.0,
            max_jerk_e: 0.0,
            square_corner_velocity: 5.0,
            minimum_cruise_ratio: 0.5,
            junction_deviation: 0.0,
            emit_machine_limits: false,
            retraction_length: 0.8,
            retraction_length_toolchange: 0.0,
            firmware_retraction: false,
            retraction_speed: 35.0,
            deretraction_speed: 0.0,
            retract_restart_extra: 0.0,
            retraction_min_travel: 1.5,
            z_hop: 0.0,
            z_hop_above: 0.0,
            z_hop_below: 0.0,
            z_hop_type: ZHopType::Normal,
            travel_slope: 3.0,
            retract_on_layer_change: false,
            wipe_distance: 0.0,
            wipe_speed: 0.0,
            retract_before_wipe: 0.0,
            wipe_on_loops: false,
            wipe_before_external_loop: false,
            start_gcode: "M140 S{bed_temp_first_layer}\nM104 S{nozzle_temp_first_layer}\nG28\nM190 S{bed_temp_first_layer}\nM109 S{nozzle_temp_first_layer}"
                .to_owned(),
            end_gcode: "M104 S0\nM140 S0\nM107\nG91\nG1 Z10 F600\nG90\nM84".to_owned(),
            toolchange_gcode: String::new(),
            before_layer_change_gcode: String::new(),
            filament_start_gcode: String::new(),
            filament_end_gcode: String::new(),
            change_extrusion_role_gcode: String::new(),
            printing_by_object_gcode: String::new(),
            file_start_gcode: String::new(),
            filename_format: "{input_filename_base}.gcode".to_owned(),
            layer_change_gcode: String::new(),
            timelapse_gcode: String::new(),
            pause_heights: String::new(),
            pause_gcode: String::new(),
            colour_change_heights: String::new(),
            colour_change_gcode: String::new(),
            extruder_changes: String::new(),
        }
    }
}

/// A problem with settings.
#[derive(Debug, Clone, PartialEq)]
pub enum SettingsError {
    /// The TOML text could not be parsed or contains unknown keys or wrong types.
    Parse(String),
    /// A key that does not exist.
    UnknownKey(String),
    /// A value outside its allowed range.
    OutOfRange {
        /// Name of the setting.
        key: &'static str,
        /// The rejected value.
        value: f64,
        /// Human-readable description of the allowed range.
        allowed: String,
    },
}

impl fmt::Display for SettingsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Parse(message) => write!(f, "invalid settings: {message}"),
            Self::UnknownKey(key) => write!(f, "unknown setting '{key}'"),
            Self::OutOfRange {
                key,
                value,
                allowed,
            } => {
                write!(
                    f,
                    "setting '{key}' = {value} is out of range (allowed: {allowed})"
                )
            }
        }
    }
}

impl std::error::Error for SettingsError {}

impl slicer_core::Diagnose for SettingsError {
    fn code(&self) -> &'static str {
        match self {
            Self::Parse(_) => "settings.parse",
            Self::UnknownKey(_) => "settings.unknown_key",
            Self::OutOfRange { .. } => "settings.out_of_range",
        }
    }

    fn context(&self) -> Vec<(&'static str, String)> {
        match self {
            Self::Parse(_) => Vec::new(),
            Self::UnknownKey(key) => vec![("key", key.clone())],
            Self::OutOfRange {
                key,
                value,
                allowed,
            } => vec![
                ("key", (*key).to_owned()),
                ("value", value.to_string()),
                ("allowed", allowed.clone()),
            ],
        }
    }
}

fn range(key: &'static str, value: f64, min: f64, max: f64) -> Result<(), SettingsError> {
    if value.is_finite() && value >= min && value <= max {
        Ok(())
    } else {
        Err(SettingsError::OutOfRange {
            key,
            value,
            allowed: format!("{min} to {max}"),
        })
    }
}

/// The numbers of a list of volumetric speeds in mm³/s separated by commas
/// (setting `key`); empty for an empty text. Each lies between 0 and 1000.
/// The heights in mm of a list like `pause_heights`, lowest first; each
/// between 0 and 2000.
fn height_list(key: &'static str, text: &str) -> Result<Vec<f64>, SettingsError> {
    let mut heights = Vec::new();
    if text.trim().is_empty() {
        return Ok(heights);
    }
    for entry in text.split(',').map(str::trim) {
        let value: f64 = entry
            .parse()
            .map_err(|_| SettingsError::Parse(format!("{key}: '{entry}' is not a number")))?;
        range(key, value, 0.0, 2000.0)?;
        heights.push(value);
    }
    heights.sort_by(f64::total_cmp);
    Ok(heights)
}

/// `layers` solid layers, or as many of `layer_height` as `thickness` (mm)
/// takes if that is more; none for 0 `layers`.
fn shell_count(layers: u32, thickness: f64, layer_height: f64) -> u32 {
    if layers == 0 || thickness <= 0.0 || layer_height <= 0.0 {
        return layers;
    }
    // At most 100 mm over at least 0.02 mm (see `Settings::limits`).
    layers.max((thickness / layer_height - 1e-6).ceil() as u32)
}

fn volumetric_list(key: &'static str, text: &str) -> Result<Vec<f64>, SettingsError> {
    number_list(key, text, 0.0, 1000.0)
}

/// Numbers separated by commas, each from `min` to `max`.
fn number_list(
    key: &'static str,
    text: &str,
    min: f64,
    max: f64,
) -> Result<Vec<f64>, SettingsError> {
    if text.trim().is_empty() {
        return Ok(Vec::new());
    }
    text.split(',')
        .map(|entry| {
            let entry = entry.trim();
            let value: f64 = entry
                .parse()
                .map_err(|_| SettingsError::Parse(format!("{key}: '{entry}' is not a number")))?;
            range(key, value, min, max)?;
            Ok(value)
        })
        .collect()
}

/// Largest width or height of a picture in `thumbnails`, in pixels.
pub const MAX_THUMBNAIL_SIZE: u32 = 1024;

/// A colour written as `#RRGGBB` (hexadecimal digits in either case) as
/// red, green and blue.
pub fn parse_colour(text: &str) -> Option<[u8; 3]> {
    let digits = text.strip_prefix('#')?;
    if digits.len() != 6 || !digits.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let channel = |at: usize| u8::from_str_radix(&digits[at..at + 2], 16).ok();
    Some([channel(0)?, channel(2)?, channel(4)?])
}

/// A colour as `#RRGGBB` with upper-case digits.
pub fn colour_hex([r, g, b]: [u8; 3]) -> String {
    format!("#{r:02X}{g:02X}{b:02X}")
}

/// Purge volume in mm³ that a change from filament colour `from` to `to`
/// needs by the rule of thumb of `flush_from_colours`, before
/// `flush_multiplier`: 50 + 500 × max(0, L(to) − L(from)) + 100 × D, with
/// the lightness L and the colour distance D both from 0 to 1. Only
/// multiplications, additions and square roots, so the same on every
/// platform.
pub fn colour_flush_volume(from: [u8; 3], to: [u8; 3]) -> f64 {
    /// Purge of every change, also between equal colours.
    const BASE: f64 = 50.0;
    /// Purge for a change from black to white on top of the rest.
    const LIGHTER: f64 = 500.0;
    /// Purge for the largest colour distance.
    const DIFFERENT: f64 = 100.0;
    let unit = |colour: [u8; 3]| colour.map(|c| f64::from(c) / 255.0);
    let (a, b) = (unit(from), unit(to));
    // ponytail: squaring stands in for the sRGB curve (exponent 2.4), and
    // the square root of the luminance for perceived lightness.
    let lightness = |[r, g, b]: [f64; 3]| (0.2126 * r * r + 0.7152 * g * g + 0.0722 * b * b).sqrt();
    let squares: f64 = (0..3).map(|i| (a[i] - b[i]) * (a[i] - b[i])).sum();
    let distance = (squares / 3.0).sqrt();
    BASE + LIGHTER * (lightness(b) - lightness(a)).max(0.0) + DIFFERENT * distance
}

/// The positions of a setting written as `XxY` and joined by commas.
fn positions(key: &str, text: &str) -> Result<Vec<(f64, f64)>, SettingsError> {
    let list = text.trim();
    if list.is_empty() {
        return Ok(Vec::new());
    }
    list.split(',')
        .map(|entry| {
            let parsed = entry.trim().split_once('x').and_then(|(x, y)| {
                let x: f64 = x.trim().parse().ok()?;
                let y: f64 = y.trim().parse().ok()?;
                (x.is_finite() && y.is_finite()).then_some((x, y))
            });
            parsed.ok_or_else(|| {
                SettingsError::Parse(format!("{key}: '{entry}' is not a position like 0x25"))
            })
        })
        .collect()
}

impl Settings {
    /// Parses settings from TOML. Missing keys take their default value,
    /// unknown keys are rejected.
    pub fn from_toml(text: &str) -> Result<Self, SettingsError> {
        let mut settings = Settings::default();
        settings.apply_toml(text)?;
        Ok(settings)
    }

    /// Overrides the settings named in a TOML text and keeps all others.
    /// Applying several files in a row layers them: the last one wins.
    /// Unknown keys are rejected; on any error nothing is changed.
    pub fn apply_toml(&mut self, text: &str) -> Result<(), SettingsError> {
        let parse = |e: toml::de::Error| SettingsError::Parse(e.message().to_owned());
        let mut table = self.table();
        table.extend(text.parse::<toml::Table>().map_err(parse)?);
        let updated: Settings = table.try_into().map_err(parse)?;
        updated.validate()?;
        *self = updated;
        Ok(())
    }

    /// The names of the settings a TOML text sets, without checking that
    /// they exist.
    pub fn toml_keys(text: &str) -> Result<Vec<String>, SettingsError> {
        let table = text
            .parse::<toml::Table>()
            .map_err(|e| SettingsError::Parse(e.message().to_owned()))?;
        Ok(table.into_iter().map(|(key, _)| key).collect())
    }

    /// Serializes all settings as TOML.
    pub fn to_toml(&self) -> String {
        toml::to_string(self).unwrap_or_default()
    }

    /// Serializes only the named settings as TOML.
    pub fn to_toml_keys(&self, keys: &[&str]) -> String {
        let mut table = self.table();
        table.retain(|key, _| {
            let key: &str = key;
            keys.contains(&key)
        });
        toml::to_string(&table).unwrap_or_default()
    }

    /// Overrides a single setting from its textual value, as given on the
    /// command line.
    pub fn set(&mut self, key: &str, value: &str) -> Result<(), SettingsError> {
        self.set_all([(key, value)])
    }

    /// Overrides several settings from their textual values, like
    /// [`Settings::set`], and checks the limits only when all are set, so
    /// that values that depend on each other can change together. On any
    /// error nothing is changed.
    pub fn set_all<'a>(
        &mut self,
        values: impl IntoIterator<Item = (&'a str, &'a str)>,
    ) -> Result<(), SettingsError> {
        let mut table = self.table();
        for (key, value) in values {
            let Some(current) = table.get(key) else {
                return Err(SettingsError::UnknownKey(key.to_owned()));
            };
            let parsed = if current.is_str() {
                toml::Value::String(value.to_owned())
            } else {
                format!("v = {value}")
                    .parse::<toml::Table>()
                    .ok()
                    .and_then(|mut t| t.remove("v"))
                    .ok_or_else(|| {
                        SettingsError::Parse(format!("cannot parse '{value}' for '{key}'"))
                    })?
            };
            // A value of the wrong type names the setting.
            let mut probe = self.table();
            probe.insert(key.to_owned(), parsed.clone());
            probe.try_into::<Settings>().map_err(|e: toml::de::Error| {
                SettingsError::Parse(format!("{key}: {}", e.message()))
            })?;
            table.insert(key.to_owned(), parsed);
        }
        let updated: Settings = table
            .try_into()
            .map_err(|e: toml::de::Error| SettingsError::Parse(e.message().to_owned()))?;
        updated.validate()?;
        *self = updated;
        Ok(())
    }

    fn table(&self) -> toml::Table {
        toml::Table::try_from(self).unwrap_or_default()
    }

    /// All settings as text, keyed by name. Used to fill `{name}`
    /// placeholders in custom G-code.
    pub fn placeholder_values(&self) -> BTreeMap<String, String> {
        let mut values = self.values();
        values.retain(|key, _| !key.ends_with("_gcode"));
        values
    }

    /// Every setting as text, keyed by name, in the form [`Settings::set`]
    /// accepts.
    pub fn values(&self) -> BTreeMap<String, String> {
        self.table()
            .into_iter()
            .map(|(key, value)| {
                let text = match value {
                    toml::Value::String(s) => s,
                    toml::Value::Float(f) => f.to_string(),
                    other => other.to_string(),
                };
                (key, text)
            })
            .collect()
    }

    /// Checks every value against its allowed range and the settings against
    /// each other.
    pub fn validate(&self) -> Result<(), SettingsError> {
        for (key, value, min, max) in self.limits() {
            range(key, value, min, max)?;
        }
        self.thumbnail_sizes()?;
        number_list(
            "toolchange_cyclic_order",
            &self.toolchange_cyclic_order,
            1.0,
            16.0,
        )?;
        number_list(
            "first_layer_print_sequence",
            &self.first_layer_print_sequence,
            1.0,
            16.0,
        )?;
        self.filament_colours()?;
        self.filament_types()?;
        self.filament_max_volumetric_speeds()?;
        for (key, text, _, min, max) in self.filament_lists() {
            number_list(key, text, min, max)?;
        }
        self.pause_height_list()?;
        self.colour_change_height_list()?;
        self.extruder_change_list()?;
        self.seam_point_list()?;
        self.extruder_offset_list()?;
        self.bed_exclude_points()?;
        self.filament_max_external_volumetric_speeds()?;
        self.flush_matrix()?;
        Ok(())
    }

    /// The nozzle positions of `extruder_offsets`, in the order of the
    /// extruders.
    pub fn extruder_offset_list(&self) -> Result<Vec<(f64, f64)>, SettingsError> {
        positions("extruder_offsets", &self.extruder_offsets)
    }

    /// The corners of `bed_exclude_area`, in G-code coordinates.
    pub fn bed_exclude_points(&self) -> Result<Vec<(f64, f64)>, SettingsError> {
        positions("bed_exclude_area", &self.bed_exclude_area)
    }

    /// The colours of `filament_colours` as red, green and blue, in the
    /// order of the extruders; empty if none are given.
    pub fn filament_colours(&self) -> Result<Vec<[u8; 3]>, SettingsError> {
        let colours = self
            .per_extruder("filament_colours", &self.filament_colours)?
            .into_iter()
            .map(|entry| {
                parse_colour(entry).ok_or_else(|| {
                    SettingsError::Parse(format!(
                        "filament_colours: '{entry}' is not a colour like #FF8000"
                    ))
                })
            })
            .collect::<Result<Vec<_>, _>>()?;
        Ok(colours)
    }

    /// The kinds of `filament_type` in the order of the extruders; empty if
    /// none are given.
    pub fn filament_types(&self) -> Result<Vec<&str>, SettingsError> {
        let types = self.per_extruder("filament_type", &self.filament_type)?;
        let allowed = |c: char| c.is_ascii_alphanumeric() || " +-_.".contains(c);
        if let Some(entry) = types.iter().find(|entry| !entry.chars().all(allowed)) {
            return Err(SettingsError::Parse(format!(
                "filament_type: '{entry}' may only hold letters, digits, spaces and +-_."
            )));
        }
        Ok(types)
    }

    /// Number of solid layers at the top: `top_layers`, or more if
    /// `top_shell_thickness` takes more.
    pub fn top_layer_count(&self) -> u32 {
        shell_count(self.top_layers, self.top_shell_thickness, self.layer_height)
    }

    /// Number of solid layers at the bottom: `bottom_layers`, or more if
    /// `bottom_shell_thickness` takes more.
    pub fn bottom_layer_count(&self) -> u32 {
        shell_count(
            self.bottom_layers,
            self.bottom_shell_thickness,
            self.layer_height,
        )
    }

    /// The heights of `pause_heights` in mm, lowest first; empty if none
    /// are given. Each lies between 0 and 2000.
    pub fn pause_height_list(&self) -> Result<Vec<f64>, SettingsError> {
        height_list("pause_heights", &self.pause_heights)
    }

    /// The heights of `colour_change_heights` in mm, lowest first, like
    /// [`Settings::pause_height_list`].
    pub fn colour_change_height_list(&self) -> Result<Vec<f64>, SettingsError> {
        height_list("colour_change_heights", &self.colour_change_heights)
    }

    /// The changes of `extruder_changes` as heights in mm and extruders
    /// counted from 0, lowest first; empty if none are given. Heights lie
    /// between 0 and 2000, extruders between 1 and 16 as written.
    pub fn extruder_change_list(&self) -> Result<Vec<(f64, u32)>, SettingsError> {
        let key = "extruder_changes";
        let mut changes = Vec::new();
        for entry in self.extruder_changes.split(',').map(str::trim) {
            if entry.is_empty() && self.extruder_changes.trim().is_empty() {
                break;
            }
            let wrong = || SettingsError::Parse(format!("{key}: '{entry}' is not height:extruder"));
            let (height, extruder) = entry.split_once(':').ok_or_else(wrong)?;
            let height: f64 = height.trim().parse().map_err(|_| wrong())?;
            let extruder: u32 = extruder.trim().parse().map_err(|_| wrong())?;
            range(key, height, 0.0, 2000.0)?;
            range(key, f64::from(extruder), 1.0, 16.0)?;
            changes.push((height, extruder - 1));
        }
        changes.sort_by(|a, b| a.0.total_cmp(&b.0));
        Ok(changes)
    }

    /// The settings that differ from filament to filament: key, text, the
    /// single value they take the place of, and its limits.
    fn filament_lists(&self) -> [(&'static str, &str, f64, f64, f64); 12] {
        [
            (
                "filament_nozzle_temp",
                &self.filament_nozzle_temp,
                self.nozzle_temp,
                0.0,
                500.0,
            ),
            (
                "filament_nozzle_temp_first_layer",
                &self.filament_nozzle_temp_first_layer,
                self.nozzle_temp_first_layer,
                0.0,
                500.0,
            ),
            (
                "filament_bed_temp",
                &self.filament_bed_temp,
                self.bed_temp,
                0.0,
                200.0,
            ),
            (
                "filament_bed_temp_first_layer",
                &self.filament_bed_temp_first_layer,
                self.bed_temp_first_layer,
                0.0,
                200.0,
            ),
            (
                "filament_flow_ratio",
                &self.filament_flow_ratio,
                self.flow_ratio,
                0.5,
                2.0,
            ),
            (
                "filament_fan_speed",
                &self.filament_fan_speed,
                self.fan_speed,
                0.0,
                100.0,
            ),
            (
                "filament_fan_off_layers",
                &self.filament_fan_off_layers,
                f64::from(self.fan_off_layers),
                0.0,
                1000.0,
            ),
            (
                "filament_overhang_fan_speed",
                &self.filament_overhang_fan_speed,
                self.overhang_fan_speed,
                0.0,
                100.0,
            ),
            (
                "filament_min_layer_time",
                &self.filament_min_layer_time,
                self.min_layer_time,
                0.0,
                600.0,
            ),
            (
                "filament_pressure_advance",
                &self.filament_pressure_advance,
                self.pressure_advance,
                0.0,
                2.0,
            ),
            (
                "filament_retraction_length",
                &self.filament_retraction_length,
                self.retraction_length,
                0.0,
                20.0,
            ),
            (
                "filament_densities",
                &self.filament_densities,
                self.filament_density,
                0.1,
                20.0,
            ),
        ]
    }

    /// Whether some temperature, flow, cooling or extrusion setting differs
    /// from filament to filament.
    pub fn has_filament_values(&self) -> bool {
        (self.filament_lists().iter()).any(|(_, text, ..)| !text.trim().is_empty())
    }

    /// The settings the filament of extruder `tool` (from 0) prints with:
    /// its temperatures, flow ratio and cooling from the lists `filament_…`
    /// in place of the single values, where the lists have an entry for it.
    pub fn for_filament(&self, tool: u32) -> Cow<'_, Settings> {
        if !self.has_filament_values() {
            return Cow::Borrowed(self);
        }
        let [
            nozzle,
            first,
            bed,
            bed_first,
            flow,
            fan,
            fan_off,
            overhang_fan,
            layer_time,
            pressure_advance,
            retraction,
            density,
        ] = self.filament_lists().map(|(key, text, single, min, max)| {
            let list = number_list(key, text, min, max).unwrap_or_default();
            list.get(tool as usize).copied().unwrap_or(single)
        });
        let mut own = self.clone();
        own.nozzle_temp = nozzle;
        own.nozzle_temp_first_layer = first;
        own.bed_temp = bed;
        own.bed_temp_first_layer = bed_first;
        own.flow_ratio = flow;
        own.fan_speed = fan;
        // A speed above the one for short layers raises that one too.
        own.fan_max_speed = own.fan_max_speed.max(fan);
        own.fan_off_layers = fan_off.round() as u32;
        own.overhang_fan_speed = overhang_fan;
        own.min_layer_time = layer_time;
        own.pressure_advance = pressure_advance;
        own.retraction_length = retraction;
        own.filament_density = density;
        Cow::Owned(own)
    }

    /// For every extruder with an entry in `filament_densities`, its
    /// density over `filament_density`.
    pub fn density_factors(&self) -> Vec<f64> {
        let list = number_list("filament_densities", &self.filament_densities, 0.1, 20.0)
            .unwrap_or_default();
        list.into_iter()
            .map(|density| density / self.filament_density)
            .collect()
    }

    /// The entry of `filament_flow_ratio` of extruder `tool`, if it has one.
    pub fn filament_flow(&self, tool: u32) -> Option<f64> {
        if self.filament_flow_ratio.trim().is_empty() {
            return None;
        }
        let entry = self.filament_flow_ratio.split(',').nth(tool as usize)?;
        entry.trim().parse().ok()
    }

    /// The limits of `filament_max_volumetric_speed` in mm³/s in the order
    /// of the extruders; empty if none are given. Each lies between 0 and
    /// 1000 like `max_volumetric_speed`.
    pub fn filament_max_volumetric_speeds(&self) -> Result<Vec<f64>, SettingsError> {
        volumetric_list(
            "filament_max_volumetric_speed",
            &self.filament_max_volumetric_speed,
        )
    }

    /// The limits of `filament_max_external_volumetric_speed` in mm³/s in
    /// the order of the extruders, like
    /// [`Settings::filament_max_volumetric_speeds`].
    pub fn filament_max_external_volumetric_speeds(&self) -> Result<Vec<f64>, SettingsError> {
        volumetric_list(
            "filament_max_external_volumetric_speed",
            &self.filament_max_external_volumetric_speed,
        )
    }

    /// Most filament in mm³/s extruder `extruder` (counted from 0) may
    /// melt for the visible outside: its entry of
    /// `filament_max_external_volumetric_speed`, else
    /// `max_external_volumetric_speed`; 0 sets no limit.
    pub fn max_external_volumetric_speed_of(&self, extruder: u32) -> f64 {
        let limits = self
            .filament_max_external_volumetric_speeds()
            .unwrap_or_default();
        let own = usize::try_from(extruder).ok().and_then(|e| limits.get(e));
        own.copied().unwrap_or(self.max_external_volumetric_speed)
    }

    /// The points of `seam_points` as X and Y in mm; empty if none are
    /// given. Each coordinate lies between -10000 and 10000.
    pub fn seam_point_list(&self) -> Result<Vec<[f64; 2]>, SettingsError> {
        let key = "seam_points";
        if self.seam_points.trim().is_empty() {
            return Ok(Vec::new());
        }
        self.seam_points
            .split(';')
            .map(|entry| {
                let entry = entry.trim();
                let coordinates: Vec<f64> = entry
                    .split(',')
                    .map(|c| c.trim().parse::<f64>())
                    .collect::<Result<_, _>>()
                    .map_err(|_| {
                        SettingsError::Parse(format!(
                            "{key}: '{entry}' is not a point like 110,140"
                        ))
                    })?;
                let [x, y] = coordinates[..] else {
                    return Err(SettingsError::Parse(format!(
                        "{key}: '{entry}' is not a point like 110,140"
                    )));
                };
                range(key, x, -10000.0, 10000.0)?;
                range(key, y, -10000.0, 10000.0)?;
                Ok([x, y])
            })
            .collect()
    }

    /// Most filament in mm³/s extruder `extruder` (counted from 0) may
    /// melt: its entry of `filament_max_volumetric_speed`, else
    /// `max_volumetric_speed`; 0 sets no limit.
    pub fn max_volumetric_speed_of(&self, extruder: u32) -> f64 {
        let limits = self.filament_max_volumetric_speeds().unwrap_or_default();
        let own = usize::try_from(extruder).ok().and_then(|e| limits.get(e));
        own.copied().unwrap_or(self.max_volumetric_speed)
    }

    /// Speed in mm/s of the walls in overhang band `band`, the quarters of
    /// the line width that hang over the layer below counted from 1 (see
    /// `overhang_1_4_speed`); 0 where that band has no speed of its own
    /// and for band 0, walls that hang by a tenth of their width or less.
    pub fn overhang_band_speed(&self, band: u8) -> f64 {
        match band {
            1 => self.overhang_1_4_speed,
            2 => self.overhang_2_4_speed,
            3 => self.overhang_3_4_speed,
            4 => self.overhang_4_4_speed,
            _ => 0.0,
        }
    }

    /// The entries of a list with one value per extruder, separated by
    /// commas and trimmed; empty for an empty text. No entry may be empty,
    /// and with more than one extruder there may be at most one per
    /// extruder.
    fn per_extruder<'a>(&self, key: &str, text: &'a str) -> Result<Vec<&'a str>, SettingsError> {
        if text.trim().is_empty() {
            return Ok(Vec::new());
        }
        let entries: Vec<&str> = text.split(',').map(str::trim).collect();
        if entries.iter().any(|entry| entry.is_empty()) {
            return Err(SettingsError::Parse(format!(
                "{key}: an entry between commas is empty"
            )));
        }
        if self.extruder_count > 1 && entries.len() > self.extruder_count as usize {
            return Err(SettingsError::Parse(format!(
                "{key}: {} entries, but only {} extruders (extruder_count)",
                entries.len(),
                self.extruder_count
            )));
        }
        Ok(entries)
    }

    /// The purge volumes of `flush_volumes` in mm³, already multiplied by
    /// `flush_multiplier`: `matrix[i][j]` for the change from extruder `i`
    /// to extruder `j`, with zeros on the diagonal. With `flush_volumes`
    /// empty they come from `filament_colours` if `flush_from_colours` is
    /// on (see [`colour_flush_volume`]). Empty if there is only one
    /// extruder, or if `flush_volumes` is empty and not derived.
    pub fn flush_matrix(&self) -> Result<Vec<Vec<f64>>, SettingsError> {
        let invalid = |message: String| SettingsError::Parse(format!("flush_volumes: {message}"));
        let text = self.flush_volumes.trim();
        if text.is_empty() {
            return self.flush_matrix_from_colours();
        }
        let rows: Vec<&str> = text.trim_end_matches(';').split(';').collect();
        let mut values = Vec::new();
        let mut row_lengths = Vec::new();
        for row in &rows {
            let mut length = 0;
            for entry in row.split(',').map(str::trim) {
                let value = entry
                    .parse::<f64>()
                    .ok()
                    .filter(|v| v.is_finite() && *v >= 0.0)
                    .ok_or_else(|| {
                        invalid(format!(
                            "'{entry}' is not a volume in mm³ (a number of at least 0)"
                        ))
                    })?;
                values.push(value);
                length += 1;
            }
            row_lengths.push(length);
        }
        // The side of the table: the whole number whose square is the count.
        let side = (1..=values.len())
            .find(|n| n * n >= values.len())
            .unwrap_or(0);
        let several = self.extruder_count > 1;
        let wanted = if several {
            self.extruder_count as usize
        } else {
            side
        };
        if values.len() != wanted * wanted {
            return Err(invalid(if several {
                format!(
                    "{} values, but {} extruders (extruder_count) need {} ({wanted} rows of {wanted})",
                    values.len(),
                    wanted,
                    wanted * wanted
                )
            } else {
                format!(
                    "{} values do not form a square table (rows of as many values as there are rows)",
                    values.len()
                )
            }));
        }
        if rows.len() > 1 && row_lengths.iter().any(|&n| n != wanted) {
            return Err(invalid(format!(
                "every row separated by ';' needs {wanted} values"
            )));
        }
        if !several {
            return Ok(Vec::new());
        }
        Ok(values
            .chunks(wanted)
            .enumerate()
            .map(|(from, row)| {
                row.iter()
                    .enumerate()
                    .map(|(to, v)| {
                        if from == to {
                            0.0
                        } else {
                            v * self.flush_multiplier
                        }
                    })
                    .collect()
            })
            .collect())
    }

    /// The matrix of [`Settings::flush_matrix`] derived from the colours,
    /// if `flush_from_colours` asks for it and there are several extruders.
    fn flush_matrix_from_colours(&self) -> Result<Vec<Vec<f64>>, SettingsError> {
        if !self.flush_from_colours || self.extruder_count < 2 {
            return Ok(Vec::new());
        }
        let colours = self.filament_colours()?;
        let count = self.extruder_count as usize;
        if colours.len() < count {
            return Err(SettingsError::Parse(format!(
                "flush_from_colours: {} colours in filament_colours, but {count} extruders (extruder_count) need one each",
                colours.len()
            )));
        }
        Ok((0..count)
            .map(|from| {
                (0..count)
                    .map(|to| {
                        if from == to {
                            0.0
                        } else {
                            colour_flush_volume(colours[from], colours[to]) * self.flush_multiplier
                        }
                    })
                    .collect()
            })
            .collect())
    }

    /// The sizes of `thumbnails` as width and height in pixels, in the
    /// order given. Each side must be from 1 to [`MAX_THUMBNAIL_SIZE`]; a
    /// `/PNG` after a size, as other programs write it, is accepted.
    pub fn thumbnail_sizes(&self) -> Result<Vec<[u32; 2]>, SettingsError> {
        let invalid = |entry: &str| {
            SettingsError::Parse(format!(
                "thumbnails: '{entry}' is not a size like 300x300 (each side 1 to {MAX_THUMBNAIL_SIZE})"
            ))
        };
        let mut sizes = Vec::new();
        for entry in self.thumbnails.split(',').map(str::trim) {
            if entry.is_empty() {
                continue;
            }
            let size = entry
                .strip_suffix("/PNG")
                .or_else(|| entry.strip_suffix("/png"))
                .unwrap_or(entry);
            let side = |text: &str| {
                text.trim()
                    .parse::<u32>()
                    .ok()
                    .filter(|side| (1..=MAX_THUMBNAIL_SIZE).contains(side))
            };
            match size.split_once(['x', 'X']) {
                Some((width, height)) => match (side(width), side(height)) {
                    (Some(width), Some(height)) => sizes.push([width, height]),
                    _ => return Err(invalid(entry)),
                },
                None => return Err(invalid(entry)),
            }
        }
        Ok(sizes)
    }

    /// Every numeric setting with its value and the smallest and largest
    /// value allowed. Some limits depend on other settings.
    pub fn limits(&self) -> Vec<(&'static str, f64, f64, f64)> {
        let mut thickest = self.layer_height.max(self.first_layer_height);
        // The limits of adaptive layers only bind while they are on, so that
        // the defaults stay valid for nozzles thinner than they are thick.
        let tallest = if self.adaptive_layers {
            thickest = thickest.max(self.max_layer_height);
            self.nozzle_diameter
        } else {
            self.nozzle_diameter.max(self.max_layer_height)
        };
        // The prime tower must stand on the bed only while it is printed, so
        // that the defaults stay valid on small beds.
        let tower = self.extruder_count > 1 && self.prime_tower_width > 0.0;
        let tower_range = |bed: f64| {
            if tower {
                (
                    self.prime_tower_width / 2.0,
                    bed - self.prime_tower_width / 2.0,
                )
            } else {
                (0.0, 2000.0)
            }
        };
        let (tower_x, tower_y) = (tower_range(self.bed_size_x), tower_range(self.bed_size_y));
        vec![
            ("bed_size_x", self.bed_size_x, 10.0, 2000.0),
            ("bed_size_y", self.bed_size_y, 10.0, 2000.0),
            ("max_print_height", self.max_print_height, 1.0, 2000.0),
            ("bed_origin_x", self.bed_origin_x, -2000.0, 2000.0),
            ("bed_origin_y", self.bed_origin_y, -2000.0, 2000.0),
            ("nozzle_diameter", self.nozzle_diameter, 0.1, 2.0),
            ("extruder_count", f64::from(self.extruder_count), 1.0, 16.0),
            ("filament_diameter", self.filament_diameter, 1.0, 3.5),
            ("filament_density", self.filament_density, 0.1, 20.0),
            ("flow_ratio", self.flow_ratio, 0.5, 2.0),
            ("nozzle_temp", self.nozzle_temp, 0.0, 500.0),
            (
                "nozzle_temp_first_layer",
                self.nozzle_temp_first_layer,
                0.0,
                500.0,
            ),
            ("bed_temp", self.bed_temp, 0.0, 200.0),
            (
                "bed_temp_first_layer",
                self.bed_temp_first_layer,
                0.0,
                200.0,
            ),
            ("fan_speed", self.fan_speed, 0.0, 100.0),
            (
                "layer_height",
                self.layer_height,
                0.02,
                self.nozzle_diameter,
            ),
            (
                "first_layer_height",
                self.first_layer_height,
                0.02,
                self.nozzle_diameter,
            ),
            (
                "min_layer_height",
                self.min_layer_height,
                0.02,
                self.max_layer_height,
            ),
            ("max_layer_height", self.max_layer_height, 0.02, tallest),
            (
                "adaptive_layer_quality",
                self.adaptive_layer_quality,
                0.0,
                100.0,
            ),
            (
                "layer_height_max_change",
                self.layer_height_max_change,
                0.0,
                100.0,
            ),
            (
                "line_width",
                self.line_width,
                (0.6 * self.nozzle_diameter).max(1.05 * thickest),
                2.5 * self.nozzle_diameter,
            ),
            (
                "first_layer_line_width",
                self.first_layer_line_width,
                0.0,
                2.5 * self.nozzle_diameter,
            ),
            (
                "outer_wall_line_width",
                self.outer_wall_line_width,
                0.0,
                2.5 * self.nozzle_diameter,
            ),
            (
                "inner_wall_line_width",
                self.inner_wall_line_width,
                0.0,
                2.5 * self.nozzle_diameter,
            ),
            (
                "sparse_infill_line_width",
                self.sparse_infill_line_width,
                0.0,
                2.5 * self.nozzle_diameter,
            ),
            (
                "solid_infill_line_width",
                self.solid_infill_line_width,
                0.0,
                2.5 * self.nozzle_diameter,
            ),
            (
                "top_surface_line_width",
                self.top_surface_line_width,
                0.0,
                2.5 * self.nozzle_diameter,
            ),
            (
                "support_line_width",
                self.support_line_width,
                0.0,
                2.5 * self.nozzle_diameter,
            ),
            ("wall_loops", f64::from(self.wall_loops), 1.0, 50.0),
            (
                "wall_distribution_count",
                f64::from(self.wall_distribution_count),
                1.0,
                50.0,
            ),
            ("top_layers", f64::from(self.top_layers), 0.0, 1000.0),
            ("bottom_layers", f64::from(self.bottom_layers), 0.0, 1000.0),
            ("top_shell_thickness", self.top_shell_thickness, 0.0, 100.0),
            (
                "bottom_shell_thickness",
                self.bottom_shell_thickness,
                0.0,
                100.0,
            ),
            ("infill_density", self.infill_density, 0.0, 100.0),
            ("infill_overlap", self.infill_overlap, 0.0, 50.0),
            (
                "wall_transition_length",
                self.wall_transition_length,
                0.0,
                1000.0,
            ),
            ("min_feature_size", self.min_feature_size, 0.0, 100.0),
            (
                "wall_transition_angle",
                self.wall_transition_angle,
                1.0,
                59.0,
            ),
            ("min_bead_width", self.min_bead_width, 0.0, 200.0),
            (
                "infill_combination_max_layer_height",
                self.infill_combination_max_layer_height,
                0.0,
                2.0 * self.nozzle_diameter,
            ),
            (
                "min_sparse_infill_area",
                self.min_sparse_infill_area,
                0.0,
                10000.0,
            ),
            ("skirt_loops", f64::from(self.skirt_loops), 0.0, 20.0),
            ("skirt_distance", self.skirt_distance, 0.0, 50.0),
            ("skirt_height", f64::from(self.skirt_height), 1.0, 10000.0),
            ("brim_width", self.brim_width, 0.0, 50.0),
            ("brim_ears_max_angle", self.brim_ears_max_angle, 0.0, 180.0),
            (
                "brim_ears_detection_length",
                self.brim_ears_detection_length,
                0.01,
                20.0,
            ),
            ("brim_object_gap", self.brim_object_gap, 0.0, 10.0),
            (
                "min_width_top_surface",
                self.min_width_top_surface,
                0.0,
                100.0,
            ),
            (
                "seam_slope_start_height",
                self.seam_slope_start_height,
                0.0,
                10.0,
            ),
            (
                "seam_slope_min_length",
                self.seam_slope_min_length,
                0.0,
                1000.0,
            ),
            ("seam_gap", self.seam_gap, 0.0, 5.0),
            (
                "seam_slope_steps",
                f64::from(self.seam_slope_steps),
                1.0,
                1000.0,
            ),
            ("scarf_joint_speed", self.scarf_joint_speed, 0.0, 1000.0),
            (
                "scarf_joint_flow_ratio",
                self.scarf_joint_flow_ratio,
                0.5,
                2.0,
            ),
            (
                "scarf_angle_threshold",
                self.scarf_angle_threshold,
                0.0,
                180.0,
            ),
            (
                "scarf_overhang_threshold",
                self.scarf_overhang_threshold,
                0.0,
                100.0,
            ),
            ("raft_layers", f64::from(self.raft_layers), 0.0, 20.0),
            ("raft_expansion", self.raft_expansion, 0.0, 50.0),
            (
                "raft_contact_distance",
                self.raft_contact_distance,
                0.0,
                1.0,
            ),
            ("infill_angle", self.infill_angle, 0.0, 180.0),
            ("support_spacing", self.support_spacing, 0.5, 20.0),
            ("support_angle", self.support_angle, 0.0, 359.0),
            ("support_layer_height", self.support_layer_height, 0.0, 2.0),
            ("support_expansion", self.support_expansion, -10.0, 10.0),
            ("tree_branch_angle", self.tree_branch_angle, 0.0, 75.0),
            (
                "support_threshold_angle",
                self.support_threshold_angle,
                0.0,
                89.0,
            ),
            ("tree_tip_diameter", self.tree_tip_diameter, 0.0, 20.0),
            (
                "tree_branch_diameter",
                self.tree_branch_diameter,
                0.0,
                100.0,
            ),
            ("tree_contact_spacing", self.tree_contact_spacing, 0.5, 50.0),
            (
                "support_bridge_length",
                self.support_bridge_length,
                0.0,
                1000.0,
            ),
            (
                "support_interface_layers",
                f64::from(self.support_interface_layers),
                0.0,
                10.0,
            ),
            (
                "support_bottom_interface_layers",
                f64::from(self.support_bottom_interface_layers),
                0.0,
                10.0,
            ),
            (
                "support_interface_spacing",
                self.support_interface_spacing,
                0.0,
                20.0,
            ),
            (
                "support_top_z_distance",
                self.support_top_z_distance,
                0.0,
                10.0,
            ),
            (
                "support_bottom_z_distance",
                self.support_bottom_z_distance,
                0.0,
                10.0,
            ),
            ("support_xy_distance", self.support_xy_distance, 0.0, 10.0),
            (
                "support_extruder",
                f64::from(self.support_extruder),
                0.0,
                16.0,
            ),
            (
                "support_interface_extruder",
                f64::from(self.support_interface_extruder),
                0.0,
                16.0,
            ),
            (
                "outer_wall_extruder",
                f64::from(self.outer_wall_extruder),
                0.0,
                16.0,
            ),
            (
                "inner_wall_extruder",
                f64::from(self.inner_wall_extruder),
                0.0,
                16.0,
            ),
            (
                "sparse_infill_extruder",
                f64::from(self.sparse_infill_extruder),
                0.0,
                16.0,
            ),
            (
                "solid_infill_extruder",
                f64::from(self.solid_infill_extruder),
                0.0,
                16.0,
            ),
            (
                "top_surface_extruder",
                f64::from(self.top_surface_extruder),
                0.0,
                16.0,
            ),
            (
                "bottom_surface_extruder",
                f64::from(self.bottom_surface_extruder),
                0.0,
                16.0,
            ),
            (
                "prime_tower_extruder",
                f64::from(self.prime_tower_extruder),
                0.0,
                16.0,
            ),
            ("brim_extruder", f64::from(self.brim_extruder), 0.0, 16.0),
            ("prime_tower_width", self.prime_tower_width, 0.0, 100.0),
            ("prime_tower_x", self.prime_tower_x, tower_x.0, tower_x.1),
            ("prime_tower_y", self.prime_tower_y, tower_y.0, tower_y.1),
            ("prime_volume", self.prime_volume, 0.0, 1000.0),
            (
                "standby_temperature_delta",
                self.standby_temperature_delta,
                -500.0,
                500.0,
            ),
            (
                "mmu_segmented_region_max_width",
                self.mmu_segmented_region_max_width,
                0.0,
                100.0,
            ),
            (
                "mmu_segmented_region_interlocking_depth",
                self.mmu_segmented_region_interlocking_depth,
                0.0,
                100.0,
            ),
            (
                "interlocking_beam_width",
                self.interlocking_beam_width,
                0.01,
                20.0,
            ),
            (
                "interlocking_orientation",
                self.interlocking_orientation,
                0.0,
                360.0,
            ),
            (
                "interlocking_beam_layer_count",
                f64::from(self.interlocking_beam_layer_count),
                1.0,
                50.0,
            ),
            (
                "interlocking_depth",
                f64::from(self.interlocking_depth),
                1.0,
                20.0,
            ),
            (
                "interlocking_boundary_avoidance",
                f64::from(self.interlocking_boundary_avoidance),
                0.0,
                20.0,
            ),
            (
                "prime_tower_brim_width",
                self.prime_tower_brim_width,
                0.0,
                20.0,
            ),
            (
                "prime_tower_rib_width",
                self.prime_tower_rib_width,
                0.5,
                50.0,
            ),
            (
                "prime_tower_extra_rib_length",
                self.prime_tower_extra_rib_length,
                -300.0,
                300.0,
            ),
            (
                "prime_tower_cone_angle",
                self.prime_tower_cone_angle,
                0.0,
                90.0,
            ),
            (
                "prime_tower_rotation_angle",
                self.prime_tower_rotation_angle,
                -360.0,
                360.0,
            ),
            ("flush_multiplier", self.flush_multiplier, 0.0, 10.0),
            ("outer_wall_speed", self.outer_wall_speed, 1.0, 1000.0),
            ("inner_wall_speed", self.inner_wall_speed, 1.0, 1000.0),
            ("infill_speed", self.infill_speed, 1.0, 1000.0),
            ("bridge_speed", self.bridge_speed, 1.0, 1000.0),
            ("top_surface_speed", self.top_surface_speed, 0.0, 1000.0),
            ("gap_infill_speed", self.gap_infill_speed, 0.0, 1000.0),
            (
                "small_perimeter_speed",
                self.small_perimeter_speed,
                0.0,
                1000.0,
            ),
            (
                "small_perimeter_threshold",
                self.small_perimeter_threshold,
                0.0,
                100.0,
            ),
            ("bridge_flow", self.bridge_flow, 0.5, 2.0),
            ("bridge_fan_speed", self.bridge_fan_speed, 0.0, 100.0),
            ("fan_layer_time", self.fan_layer_time, 0.0, 600.0),
            ("fan_max_speed", self.fan_max_speed, 0.0, 100.0),
            ("overhang_fan_speed", self.overhang_fan_speed, 0.0, 100.0),
            ("overhang_speed", self.overhang_speed, 0.0, 1000.0),
            ("overhang_speed_full", self.overhang_speed_full, 0.0, 1000.0),
            ("overhang_1_4_speed", self.overhang_1_4_speed, 0.0, 1000.0),
            ("overhang_2_4_speed", self.overhang_2_4_speed, 0.0, 1000.0),
            ("overhang_3_4_speed", self.overhang_3_4_speed, 0.0, 1000.0),
            ("overhang_4_4_speed", self.overhang_4_4_speed, 0.0, 1000.0),
            ("first_layer_speed", self.first_layer_speed, 1.0, 1000.0),
            ("travel_speed", self.travel_speed, 1.0, 2000.0),
            ("acceleration", self.acceleration, 10.0, 100_000.0),
            (
                "outer_wall_acceleration",
                self.outer_wall_acceleration,
                0.0,
                100_000.0,
            ),
            (
                "inner_wall_acceleration",
                self.inner_wall_acceleration,
                0.0,
                100_000.0,
            ),
            (
                "top_surface_acceleration",
                self.top_surface_acceleration,
                0.0,
                100_000.0,
            ),
            (
                "infill_acceleration",
                self.infill_acceleration,
                0.0,
                100_000.0,
            ),
            (
                "bridge_acceleration",
                self.bridge_acceleration,
                0.0,
                100_000.0,
            ),
            (
                "travel_acceleration",
                self.travel_acceleration,
                0.0,
                100_000.0,
            ),
            (
                "first_layer_acceleration",
                self.first_layer_acceleration,
                0.0,
                100_000.0,
            ),
            ("jerk", self.jerk, 0.0, 1000.0),
            ("homing_time", self.homing_time, 0.0, 600.0),
            ("nozzle_heat_rate", self.nozzle_heat_rate, 0.0, 100.0),
            ("bed_heat_rate", self.bed_heat_rate, 0.0, 100.0),
            ("ambient_temp", self.ambient_temp, -20.0, 80.0),
            ("max_speed_x", self.max_speed_x, 0.0, 2000.0),
            ("max_speed_y", self.max_speed_y, 0.0, 2000.0),
            ("max_speed_z", self.max_speed_z, 0.0, 2000.0),
            ("max_speed_e", self.max_speed_e, 0.0, 2000.0),
            ("max_accel_x", self.max_accel_x, 0.0, 100_000.0),
            ("max_accel_y", self.max_accel_y, 0.0, 100_000.0),
            ("max_accel_z", self.max_accel_z, 0.0, 100_000.0),
            ("max_accel_e", self.max_accel_e, 0.0, 100_000.0),
            (
                "max_accel_extruding",
                self.max_accel_extruding,
                0.0,
                100_000.0,
            ),
            ("max_accel_travel", self.max_accel_travel, 0.0, 100_000.0),
            (
                "max_accel_retracting",
                self.max_accel_retracting,
                0.0,
                100_000.0,
            ),
            ("max_jerk_x", self.max_jerk_x, 0.0, 1000.0),
            ("max_jerk_y", self.max_jerk_y, 0.0, 1000.0),
            ("max_jerk_z", self.max_jerk_z, 0.0, 1000.0),
            ("max_jerk_e", self.max_jerk_e, 0.0, 1000.0),
            (
                "square_corner_velocity",
                self.square_corner_velocity,
                0.0,
                100.0,
            ),
            ("minimum_cruise_ratio", self.minimum_cruise_ratio, 0.0, 0.99),
            ("junction_deviation", self.junction_deviation, 0.0, 1.0),
            ("retraction_length", self.retraction_length, 0.0, 20.0),
            (
                "retraction_length_toolchange",
                self.retraction_length_toolchange,
                0.0,
                100.0,
            ),
            ("retraction_speed", self.retraction_speed, 1.0, 200.0),
            ("deretraction_speed", self.deretraction_speed, 0.0, 200.0),
            (
                "retract_restart_extra",
                self.retract_restart_extra,
                -2.0,
                10.0,
            ),
            (
                "full_fan_speed_layer",
                f64::from(self.full_fan_speed_layer),
                0.0,
                10000.0,
            ),
            (
                "retraction_min_travel",
                self.retraction_min_travel,
                0.0,
                100.0,
            ),
            ("z_hop", self.z_hop, 0.0, 10.0),
            ("z_hop_above", self.z_hop_above, 0.0, 2000.0),
            ("z_hop_below", self.z_hop_below, 0.0, 2000.0),
            ("travel_slope", self.travel_slope, 1.0, 90.0),
            ("wipe_speed", self.wipe_speed, 0.0, 1000.0),
            ("retract_before_wipe", self.retract_before_wipe, 0.0, 100.0),
            (
                "xy_contour_compensation",
                self.xy_contour_compensation,
                -2.0,
                2.0,
            ),
            ("xy_hole_compensation", self.xy_hole_compensation, -2.0, 2.0),
            ("min_layer_time", self.min_layer_time, 0.0, 600.0),
            ("min_print_speed", self.min_print_speed, 1.0, 1000.0),
            (
                "max_volumetric_speed",
                self.max_volumetric_speed,
                0.0,
                1000.0,
            ),
            (
                "max_external_volumetric_speed",
                self.max_external_volumetric_speed,
                0.0,
                1000.0,
            ),
            (
                "max_volumetric_extrusion_rate_slope",
                self.max_volumetric_extrusion_rate_slope,
                0.0,
                100_000.0,
            ),
            (
                "max_volumetric_extrusion_rate_slope_segment_length",
                self.max_volumetric_extrusion_rate_slope_segment_length,
                0.5,
                100.0,
            ),
            ("pressure_advance", self.pressure_advance, 0.0, 2.0),
            (
                "elephant_foot_compensation",
                self.elephant_foot_compensation,
                0.0,
                self.line_width,
            ),
            ("ironing_flow", self.ironing_flow, 0.0, 100.0),
            ("ironing_spacing", self.ironing_spacing, 0.01, 2.0),
            ("ironing_speed", self.ironing_speed, 1.0, 1000.0),
            ("support_speed", self.support_speed, 0.0, 1000.0),
            (
                "support_interface_speed",
                self.support_interface_speed,
                0.0,
                1000.0,
            ),
            (
                "support_interface_fan_speed",
                self.support_interface_fan_speed,
                -1.0,
                100.0,
            ),
            ("fuzzy_skin_thickness", self.fuzzy_skin_thickness, 0.0, 2.0),
            (
                "fuzzy_skin_point_distance",
                self.fuzzy_skin_point_distance,
                0.1,
                10.0,
            ),
            ("wipe_distance", self.wipe_distance, 0.0, 20.0),
            ("arc_tolerance", self.arc_tolerance, 0.001, 0.5),
            (
                "extruder_clearance_radius",
                self.extruder_clearance_radius,
                0.0,
                500.0,
            ),
            ("gantry_height", self.gantry_height, 0.0, 2000.0),
            ("lid_height", self.lid_height, 0.0, 2000.0),
        ]
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn filaments_take_their_own_temperatures_and_flow() {
        let mut settings = Settings::default();
        assert!(matches!(settings.for_filament(1), Cow::Borrowed(_)));
        settings.set("filament_nozzle_temp", "255,220").unwrap();
        settings.set("filament_flow_ratio", "0.95").unwrap();
        assert_eq!(settings.for_filament(1).nozzle_temp, 220.0);
        // Without an entry the single value stays.
        assert_eq!(settings.for_filament(1).flow_ratio, settings.flow_ratio);
        assert_eq!(settings.for_filament(5).nozzle_temp, settings.nozzle_temp);
        assert!(settings.set("filament_bed_temp", "60,999").is_err());
    }

    #[test]
    fn defaults_are_valid_and_roundtrip() {
        let defaults = Settings::default();
        defaults.validate().unwrap();
        assert_eq!(Settings::from_toml(&defaults.to_toml()).unwrap(), defaults);
    }

    #[test]
    fn partial_file_keeps_defaults() {
        let s = Settings::from_toml("layer_height = 0.1\nflavor = \"klipper\"\n").unwrap();
        assert_eq!(s.layer_height, 0.1);
        assert_eq!(s.flavor, Flavor::Klipper);
        assert_eq!(s.wall_loops, 2);
    }

    #[test]
    fn files_are_layered_and_the_last_one_wins() {
        let mut settings = Settings::default();
        settings
            .apply_toml("bed_size_x = 256.0\nnozzle_temp = 200.0")
            .unwrap();
        settings
            .apply_toml("nozzle_temp = 240.0\nbed_temp = 80.0")
            .unwrap();
        settings.apply_toml("layer_height = 0.12").unwrap();
        assert_eq!(settings.bed_size_x, 256.0);
        assert_eq!(settings.nozzle_temp, 240.0);
        assert_eq!(settings.bed_temp, 80.0);
        assert_eq!(settings.layer_height, 0.12);
        assert_eq!(settings.line_width, Settings::default().line_width);

        // A broken layer changes nothing.
        let before = settings.clone();
        assert!(
            settings
                .apply_toml("layer_height = 0.12\nnope = 1")
                .is_err()
        );
        assert!(settings.apply_toml("layer_height = 9.0").is_err());
        assert!(settings.apply_toml("layer_height = \"thin\"").is_err());
        assert_eq!(settings, before);
    }

    #[test]
    fn thumbnail_sizes_are_read_and_checked() {
        let mut settings = Settings::default();
        assert_eq!(settings.thumbnail_sizes().unwrap(), Vec::<[u32; 2]>::new());
        settings.set("thumbnails", "48x48, 300X200/PNG,,").unwrap();
        assert_eq!(
            settings.thumbnail_sizes().unwrap(),
            vec![[48, 48], [300, 200]]
        );
        for wrong in ["48", "0x48", "48x2000", "axb", "32x32/QOI"] {
            let error = settings.set("thumbnails", wrong).unwrap_err();
            assert!(error.to_string().contains("thumbnails"), "{error}");
        }
        assert_eq!(settings.thumbnails, "48x48, 300X200/PNG,,");
    }

    #[test]
    fn flush_volumes_are_read_and_checked() {
        let mut settings = Settings::default();
        assert!(settings.flush_matrix().unwrap().is_empty());
        // With one extruder any square table is kept and not used.
        settings.set("flush_volumes", "0,1,2;3,4,5;6,7,8").unwrap();
        assert!(settings.flush_matrix().unwrap().is_empty());
        settings
            .set_all([("extruder_count", "2"), ("flush_volumes", "0, 50, 200, 0")])
            .unwrap();
        assert_eq!(
            settings.flush_matrix().unwrap(),
            [[0.0, 50.0], [200.0, 0.0]]
        );
        // The diagonal is ignored, a row may end with ';', the multiplier
        // scales.
        settings.set("flush_volumes", "9,50;200,9;").unwrap();
        settings.set("flush_multiplier", "1.5").unwrap();
        assert_eq!(
            settings.flush_matrix().unwrap(),
            [[0.0, 75.0], [300.0, 0.0]]
        );
        for wrong in [
            "0,50,200",
            "0,-5,1,0",
            "0,x,1,0",
            "0,,1,0",
            "0,inf,1,0",
            "0,50,200;0",
            "0,1,2;3,4,5;6,7,8",
        ] {
            let error = settings.set("flush_volumes", wrong).unwrap_err();
            assert!(error.to_string().contains("flush_volumes"), "{error}");
        }
        let error = settings.set("flush_volumes", "0,1,2,3,4").unwrap_err();
        assert!(error.to_string().contains("extruder_count"), "{error}");
        assert_eq!(settings.flush_volumes, "9,50;200,9;");
        // A third extruder needs a bigger table.
        assert!(settings.set("extruder_count", "3").is_err());
        settings
            .set_all([("extruder_count", "3"), ("flush_volumes", "")])
            .unwrap();
        assert!(settings.set("flush_multiplier", "-1").is_err());
    }

    #[test]
    fn filament_colours_and_types_are_read_and_checked() {
        let mut settings = Settings::default();
        assert!(settings.filament_colours().unwrap().is_empty());
        assert!(settings.filament_types().unwrap().is_empty());
        // With one extruder any number is accepted, as projects bring them.
        settings
            .set("filament_colours", " #ff8000, #202020 ,#0000FF")
            .unwrap();
        assert_eq!(
            settings.filament_colours().unwrap(),
            [[0xFF, 0x80, 0x00], [0x20, 0x20, 0x20], [0, 0, 0xFF]]
        );
        settings
            .set("filament_type", "PLA, PETG HF,PLA-CF")
            .unwrap();
        assert_eq!(
            settings.filament_types().unwrap(),
            ["PLA", "PETG HF", "PLA-CF"]
        );
        for wrong in [
            "FF8000",
            "#FF800",
            "#FF80000",
            "#GG8000",
            "#FF8000,,#000000",
            "red",
        ] {
            let error = settings.set("filament_colours", wrong).unwrap_err();
            assert!(error.to_string().contains("filament_colours"), "{error}");
        }
        for wrong in ["PLA,<x>", "PLA,", "a\"b"] {
            let error = settings.set("filament_type", wrong).unwrap_err();
            assert!(error.to_string().contains("filament_type"), "{error}");
        }
        // With several extruders at most one each.
        assert!(settings.set("extruder_count", "2").is_err());
        settings
            .set_all([
                ("extruder_count", "2"),
                ("filament_colours", "#FF8000"),
                ("filament_type", "PLA,PETG"),
            ])
            .unwrap();
        assert_eq!(settings.filament_colours().unwrap(), [[0xFF, 0x80, 0]]);
        let error = settings
            .set("filament_colours", "#000000,#111111,#222222")
            .unwrap_err();
        assert!(error.to_string().contains("extruder_count"), "{error}");
        assert_eq!(colour_hex([0xFF, 0x80, 0x0A]), "#FF800A");
        assert_eq!(parse_colour("#ff800a"), Some([0xFF, 0x80, 0x0A]));
    }

    #[test]
    fn flush_volumes_come_from_colours_only_when_asked() {
        let mut settings = Settings::default();
        settings
            .set_all([
                ("extruder_count", "3"),
                ("filament_colours", "#101010,#F0F0F0,#FF0000"),
            ])
            .unwrap();
        // Off by default: no table, as before.
        assert!(settings.flush_matrix().unwrap().is_empty());
        settings.set("flush_from_colours", "true").unwrap();
        let matrix = settings.flush_matrix().unwrap();
        assert_eq!(matrix.len(), 3);
        for (i, row) in matrix.iter().enumerate() {
            assert_eq!(row.len(), 3);
            assert_eq!(row[i], 0.0);
        }
        // Dark to light purges more than light to dark.
        assert!(matrix[0][1] > matrix[1][0], "{matrix:?}");
        assert!(matrix[0][2] > matrix[2][0], "{matrix:?}");
        assert!(matrix[2][1] > matrix[1][2], "{matrix:?}");
        assert!(matrix.iter().flatten().all(|v| *v >= 0.0 && *v <= 650.001));
        // The ends of the scale.
        let (black, white) = ([0, 0, 0], [255, 255, 255]);
        let near = |a: f64, b: f64| (a - b).abs() < 1e-9;
        assert!(near(colour_flush_volume(black, white), 650.0));
        assert!(near(colour_flush_volume(white, black), 150.0));
        assert!(near(colour_flush_volume(white, white), 50.0));
        // The multiplier scales them, a table of its own wins.
        let before = matrix[0][1];
        settings.set("flush_multiplier", "2").unwrap();
        assert_eq!(settings.flush_matrix().unwrap()[0][1], 2.0 * before);
        settings.set("flush_volumes", "0,1,2;3,0,5;6,7,0").unwrap();
        assert_eq!(settings.flush_matrix().unwrap()[0][1], 2.0);
        // Every extruder needs a colour.
        settings.set("flush_volumes", "").unwrap();
        let error = settings
            .set("filament_colours", "#101010,#F0F0F0")
            .unwrap_err();
        assert!(error.to_string().contains("flush_from_colours"), "{error}");
        // One extruder purges nothing.
        settings
            .set_all([("extruder_count", "1"), ("filament_colours", "#101010")])
            .unwrap();
        assert!(settings.flush_matrix().unwrap().is_empty());
    }

    #[test]
    fn unknown_key_is_rejected() {
        let error = Settings::from_toml("layer_hight = 0.1\n").unwrap_err();
        assert!(error.to_string().contains("layer_hight"), "{error}");
    }

    #[test]
    fn out_of_range_names_key_value_and_range() {
        let error = Settings::from_toml("layer_height = 0.9\n").unwrap_err();
        assert_eq!(
            error.to_string(),
            "setting 'layer_height' = 0.9 is out of range (allowed: 0.02 to 0.4)"
        );
    }

    #[test]
    fn set_overrides_single_values() {
        let mut s = Settings::default();
        s.set("infill_density", "100").unwrap();
        s.set("wall_loops", "3").unwrap();
        s.set("infill_pattern", "rectilinear").unwrap();
        s.set("start_gcode", "G28").unwrap();
        assert_eq!(s.infill_density, 100.0);
        assert_eq!(s.wall_loops, 3);
        assert_eq!(s.infill_pattern, InfillPattern::Rectilinear);
        assert_eq!(s.start_gcode, "G28");
        assert_eq!(
            s.set("nope", "1"),
            Err(SettingsError::UnknownKey("nope".into()))
        );
        assert!(s.set("wall_loops", "many").is_err());
        assert!(s.set("technology", "fdm").is_ok());
        assert!(s.set("technology", "sla").is_err());
        assert!(s.set("infill_density", "150").is_err());
        assert_eq!(s.infill_density, 100.0);
    }

    #[test]
    fn set_all_checks_the_limits_once_at_the_end() {
        let mut s = Settings::default();
        // One after the other the layer is too thick for the old nozzle.
        assert!(s.clone().set("layer_height", "0.5").is_err());
        s.set_all([
            ("layer_height", "0.5"),
            ("line_width", "0.8"),
            ("nozzle_diameter", "0.8"),
        ])
        .unwrap();
        assert_eq!((s.layer_height, s.nozzle_diameter), (0.5, 0.8));
        let before = s.clone();
        let error = s
            .set_all([("wall_loops", "3"), ("bed_temp", "hot")])
            .unwrap_err();
        assert!(error.to_string().contains("bed_temp"), "{error}");
        assert_eq!(s, before);
        // Values read back are accepted as they are.
        let values = Settings::default().values();
        assert_eq!(values["end_gcode"], Settings::default().end_gcode);
        let mut copy = s.clone();
        copy.set_all(values.iter().map(|(k, v)| (k.as_str(), v.as_str())))
            .unwrap();
        assert_eq!(copy, Settings::default());
    }

    #[test]
    fn adaptive_layer_limits_bind_only_while_on() {
        // A thin nozzle keeps the defaults valid while adaptive layers are off.
        let mut s = Settings::from_toml("nozzle_diameter = 0.25\nline_width = 0.25\nlayer_height = 0.1\nfirst_layer_height = 0.15").unwrap();
        assert!(s.set("adaptive_layers", "true").is_err());
        s.set("max_layer_height", "0.25").unwrap();
        assert!(s.set("adaptive_layers", "true").is_err(), "line too narrow");
        s.set("line_width", "0.3").unwrap();
        s.set("adaptive_layers", "true").unwrap();
        assert!(s.set("min_layer_height", "0.3").is_err());
    }

    #[test]
    fn prime_tower_must_stand_on_the_bed_only_with_several_extruders() {
        let mut s = Settings::from_toml("bed_size_x = 150.0").unwrap();
        assert_eq!(s.extruder_count, 1);
        assert!(s.set("extruder_count", "2").is_err(), "tower off the bed");
        s.set("prime_tower_x", "140").unwrap();
        s.set("extruder_count", "2").unwrap();
        assert!(s.set("prime_tower_x", "145").is_err());
        s.set("prime_tower_width", "0").unwrap();
        s.set("prime_tower_x", "145").unwrap();
        assert!(s.set("extruder_count", "17").is_err());
    }

    #[test]
    fn placeholders_use_plain_numbers() {
        let values = Settings::default().placeholder_values();
        assert_eq!(values["nozzle_temp"], "210");
        assert_eq!(values["layer_height"], "0.2");
        assert_eq!(values["flavor"], "marlin");
        assert!(!values.contains_key("start_gcode"));
    }
}
