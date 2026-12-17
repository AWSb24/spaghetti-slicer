//! Project files of this program, read and written without a window, so
//! that the desktop app, the command line tool and the server slice a
//! project the same way.
//!
//! A project is a 3MF package (see [`slicer_formats::project`]): every model
//! on the plates is an object, as the app keeps it (after cutting,
//! mirroring or laying it on a face), and every placement a build item with
//! its transform, so other programs open the models where they lie. What
//! 3MF has no place for is kept in the part [`PROJECT_PART`], a TOML text:
//!
//! ```toml
//! version = 1
//! application = "spaghetti-slicer 0.1.0"
//!
//! [settings]
//! overrides = "brim_width = 5"       # the "More settings" text
//!
//! [settings.common]                  # the values of the side panel
//! layer_height = 0.2
//! infill_density = 15.0
//! wall_loops = 2
//! supports = false
//!
//! [settings.edits]                   # values set in the list of all settings
//! nozzle_temp = "215"
//!
//! [[settings.files]]                 # the settings files in use, in order
//! path = "builtin:printers/..."      # where it came from
//! name = "Generic 220"               # name shown in the list
//! text = "..."                       # its content when the project was saved
//!
//! [[objects]]                        # one per object of the package, in order
//! extruders = [[120, 0], [40, 1]]    # runs of triangles: count, extruder
//!
//! [[items]]                          # one per build item, in order
//! center = [110.0, 110.0]
//! rotation = 0.0
//! scale = 1.0
//! plate = 1                          # the plate, from 0; left out for 0
//! extruder = 1                       # filament slot of the whole object
//! overrides = { infill_density = "40" }
//!
//! [[items.parts]]                    # the parts, in triangle order
//! name = "Cube"
//! triangles = 12
//! extruder = 1                       # only the part's own slot, if any
//! offset = [0.0, 0.0, 2.0]           # moved inside the object, in mm
//! rotation = [0.0, 0.0, 90.0]        # turned around X, Y and Z, in degrees
//! scale = 1.0
//!
//! [[items.ranges]]                   # height ranges with settings
//! from = 5.0
//! to = 10.0
//! values = { infill_density = "100" }
//!
//! [[items.layer_profile]]            # layer height at chosen heights
//! z = 2.0                            # mm above the bed
//! height = 0.12                      # layer height there, in mm
//!
//! [[items.volumes]]                  # meshes that are not printed
//! name = "dense"
//! kind = "modifier"                  # or "negative", "blocker", "enforcer"
//! file = "Metadata/spaghetti-volumes/0-0.stl"
//! offset = [0.0, 0.0, 2.0]
//! rotation = [0.0, 0.0, 90.0]
//! scale = 1.0
//! values = { infill_density = "100" }
//! ```
//!
//! The meshes of the volumes are binary STL files inside the package (see
//! [`slicer_formats::ProjectPackage::files`]), so that other programs see
//! only the printed objects; the project data names them. Parts are stored
//! as triangle counts: the object's mesh holds all of them, in that order.
//!
//! Opening a project uses the stored text of the settings files, so it
//! slices as it did when it was saved, even where the files are missing.
//! Readers ignore keys they do not know and fill in missing ones (an item
//! without placement takes it from its transform), so later versions can
//! add fields without a new `version`; that only goes up when older readers
//! would misread a file.
//!
//! Besides the file format this module holds what slicing a plate of a
//! project needs: how the settings are built from the files and edits
//! ([`build_edited`]), where a model lands on the bed ([`placed_mesh`]) and
//! the settings, ranges and volumes of every object ([`own_settings`]).

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use slicer_core::polygon::sin_cos_degrees;
use slicer_core::{Diagnose, Diagnostic, Diagnostics, Mesh};
use slicer_formats::ProjectPackage;
use slicer_profiles::Settings;

use crate::{
    HeightRange, LayerProfile, MAX_MODIFIERS, MAX_NEGATIVES, MAX_SUPPORT_VOLUMES,
    MODIFIER_SETTINGS, Modifier, RANGE_SETTINGS, SupportVolume,
};

/// Name of the part with the project's own data inside the package.
pub const PROJECT_PART: &str = "Metadata/spaghetti-project.toml";

/// Version of the layout of [`PROJECT_PART`] written by this program.
pub const PROJECT_VERSION: u32 = 1;

// ---------------------------------------------------------------------------
// Settings

/// A settings file (TOML) in use.
#[derive(Debug, Clone, PartialEq)]
pub struct SettingsFile {
    /// Name shown in the list, usually the file name.
    pub name: String,
    /// Content of the file.
    pub text: String,
}

/// Applies settings files in order over the defaults; a later file
/// overrides an earlier one. The error names the file at fault.
pub fn load_settings(files: &[SettingsFile]) -> Result<Settings, Diagnostic> {
    let mut settings = Settings::default();
    for file in files {
        settings.apply_toml(&file.text).map_err(|e| {
            let mut diagnostic = e.diagnostic().with("file", &file.name);
            diagnostic.message = format!("{}: {}", file.name, diagnostic.message);
            diagnostic
        })?;
    }
    Ok(settings)
}

/// The settings the side panel of the app edits directly.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CommonSettings {
    /// Layer height in millimetres.
    pub layer_height: f64,
    /// Infill density in percent.
    pub infill_density: f64,
    /// Number of walls.
    pub wall_loops: u32,
    /// Whether supports are generated.
    pub supports: bool,
}

impl CommonSettings {
    /// The values as they are in `settings`.
    pub fn from_settings(settings: &Settings) -> Self {
        Self {
            layer_height: settings.layer_height,
            infill_density: settings.infill_density,
            wall_loops: settings.wall_loops,
            supports: settings.supports,
        }
    }

    /// Writes the values into `settings`, without checking them.
    pub fn apply(&self, settings: &mut Settings) {
        settings.layer_height = self.layer_height;
        settings.infill_density = self.infill_density;
        settings.wall_loops = self.wall_loops;
        settings.supports = self.supports;
    }
}

/// Splits override text into `(key, value)` pairs: one `key = value` per
/// line; empty lines and lines starting with `#` are skipped.
pub fn parse_overrides(text: &str) -> Result<Vec<(String, String)>, Diagnostic> {
    text.lines()
        .enumerate()
        .map(|(index, line)| (index, line.trim()))
        .filter(|(_, line)| !line.is_empty() && !line.starts_with('#'))
        .map(|(index, line)| {
            let (key, value) = line.split_once('=').ok_or_else(|| {
                Diagnostic::error(
                    "ui.invalid_override",
                    format!("line {}: expected key = value, got '{line}'", index + 1),
                )
                .with("line", index + 1)
            })?;
            Ok((key.trim().to_owned(), value.trim().to_owned()))
        })
        .collect()
}

/// The settings to slice with: `base` (from the files) with the common
/// values and the overrides applied, checked against their limits.
pub fn build_settings(
    base: &Settings,
    common: &CommonSettings,
    overrides: &str,
) -> Result<Settings, Diagnostic> {
    let mut settings = base.clone();
    common.apply(&mut settings);
    settings.validate().map_err(|e| e.diagnostic())?;
    for (key, value) in parse_overrides(overrides)? {
        settings.set(&key, &value).map_err(|e| e.diagnostic())?;
    }
    Ok(settings)
}

/// The settings to slice with as the app builds them: `base` (from the
/// files) with the values of the side panel, then the `overrides` text and
/// the values set in the list of all settings (`edits`); a later value of
/// the same key wins.
pub fn build_edited(
    base: &Settings,
    common: &CommonSettings,
    overrides: &str,
    edits: &BTreeMap<String, String>,
) -> Result<Settings, Diagnostic> {
    let mut settings = base.clone();
    common.apply(&mut settings);
    let overrides = parse_overrides(overrides)?;
    let values = overrides
        .iter()
        .map(|(key, value)| (key.as_str(), value.as_str()))
        .chain(
            edits
                .iter()
                .map(|(key, value)| (key.as_str(), value.as_str())),
        );
    settings.set_all(values).map_err(|e| e.diagnostic())?;
    Ok(settings)
}

// ---------------------------------------------------------------------------
// Geometry

/// A linear map of 3D points, by rows.
pub type Mat3 = [[f64; 3]; 3];

/// Where and how a model sits on the plate.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Placement {
    /// Centre of the model's bounding box seen from above, in bed
    /// coordinates (millimetres).
    pub center: [f64; 2],
    /// Rotation around the Z axis in degrees, counterclockwise seen from
    /// above.
    pub rotation_deg: f64,
    /// Uniform scale factor; 1 keeps the size from the file.
    pub scale: f64,
}

impl Placement {
    /// The model in the middle of the bed, unrotated, at its original size.
    pub fn centered(settings: &Settings) -> Self {
        Self {
            center: bed_center(settings),
            rotation_deg: 0.0,
            scale: 1.0,
        }
    }

    /// Rotates and scales a point of the model around its centre.
    pub fn turn(&self, p: [f64; 2]) -> [f64; 2] {
        let (sin, cos) = sin_cos_degrees(self.rotation_deg);
        [
            (p[0] * cos - p[1] * sin) * self.scale,
            (p[0] * sin + p[1] * cos) * self.scale,
        ]
    }
}

/// Middle of the bed in millimetres.
pub fn bed_center(settings: &Settings) -> [f64; 2] {
    [settings.bed_size_x / 2.0, settings.bed_size_y / 2.0]
}

/// Smallest and largest corner of a set of points.
pub fn bounds_2d(points: impl IntoIterator<Item = [f64; 2]>) -> Option<([f64; 2], [f64; 2])> {
    let mut points = points.into_iter();
    let first = points.next()?;
    Some(points.fold((first, first), |(lo, hi), p| {
        (
            [lo[0].min(p[0]), lo[1].min(p[1])],
            [hi[0].max(p[0]), hi[1].max(p[1])],
        )
    }))
}

/// Moves `mesh` so that the centre of its bounding box lies on the Z axis
/// and its lowest point at Z = 0, as the plate keeps a model. Returns the
/// size of the box in X, Y and Z; `None` (and the mesh unchanged) for a
/// mesh without geometry.
pub fn center_on_axis(mesh: &mut Mesh) -> Option<[f64; 3]> {
    let (min, max) = mesh.bounds()?;
    mesh.translate([-(min[0] + max[0]) / 2.0, -(min[1] + max[1]) / 2.0, -min[2]]);
    Some([max[0] - min[0], max[1] - min[1], max[2] - min[2]])
}

/// `mesh` turned by `placement` around Z and scaled.
fn turned(mesh: &Mesh, placement: &Placement) -> Mesh {
    let mut turned = mesh.clone();
    let (sin, cos) = sin_cos_degrees(placement.rotation_deg);
    for v in &mut turned.vertices {
        (v[0], v[1]) = (v[0] * cos - v[1] * sin, v[0] * sin + v[1] * cos);
        for c in v.iter_mut() {
            *c *= placement.scale;
        }
    }
    turned
}

/// The mesh of a model (as the plate keeps it, see [`center_on_axis`]) to
/// slice: rotated, scaled and moved to its place on the bed.
pub fn placed_mesh(mesh: &Mesh, placement: &Placement) -> Mesh {
    let mut placed = turned(mesh, placement);
    if let Some((lo, hi)) = placed.bounds() {
        placed.translate([
            placement.center[0] - (lo[0] + hi[0]) / 2.0,
            placement.center[1] - (lo[1] + hi[1]) / 2.0,
            0.0,
        ]);
    }
    placed
}

/// A mesh that belongs to the model `object` (a part, modifier, negative
/// volume or support volume), turned, scaled and moved with it onto the
/// bed.
pub fn placed_with(mesh: &Mesh, object: &Mesh, placement: &Placement) -> Mesh {
    let mut placed = turned(mesh, placement);
    if let Some((lo, hi)) = turned(object, placement).bounds() {
        placed.translate([
            placement.center[0] - (lo[0] + hi[0]) / 2.0,
            placement.center[1] - (lo[1] + hi[1]) / 2.0,
            0.0,
        ]);
    }
    placed
}

/// How a part or a volume is moved, turned and scaled inside its object.
///
/// The mesh is transformed around the centre of its own bounding box, then
/// moved by [`MeshTransform::offset`]. Offsets are in the object's
/// coordinates (millimetres), before the object's placement on the bed is
/// applied. The rotation is applied around X, then Y, then Z.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MeshTransform {
    /// Movement after turning and scaling, in the object's coordinates.
    pub offset: [f64; 3],
    /// Rotation around X, Y and Z in degrees.
    pub rotation_deg: [f64; 3],
    /// Uniform scale factor; 1 keeps the size from the file.
    pub scale: f64,
}

impl Default for MeshTransform {
    fn default() -> Self {
        Self {
            offset: [0.0; 3],
            rotation_deg: [0.0; 3],
            scale: 1.0,
        }
    }
}

fn dot3(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn apply(m: Mat3, v: [f64; 3]) -> [f64; 3] {
    m.map(|row| dot3(row, v))
}

fn mul(a: Mat3, b: Mat3) -> Mat3 {
    a.map(|row| [0, 1, 2].map(|c| row[0] * b[0][c] + row[1] * b[1][c] + row[2] * b[2][c]))
}

/// The turn by `degrees` around axis 0 (X), 1 (Y) or 2 (Z).
fn turn_around(axis: usize, degrees: f64) -> Mat3 {
    let (sin, cos) = sin_cos_degrees(degrees);
    match axis {
        0 => [[1.0, 0.0, 0.0], [0.0, cos, -sin], [0.0, sin, cos]],
        1 => [[cos, 0.0, sin], [0.0, 1.0, 0.0], [-sin, 0.0, cos]],
        _ => [[cos, -sin, 0.0], [sin, cos, 0.0], [0.0, 0.0, 1.0]],
    }
}

impl MeshTransform {
    /// Whether the mesh is left as it is.
    pub fn is_identity(&self) -> bool {
        self.offset == [0.0; 3]
            && self.rotation_deg == [0.0; 3]
            && (self.scale - 1.0).abs() < f64::EPSILON
    }

    /// The rotation and scaling as a matrix, by rows.
    pub fn rotation(&self) -> Mat3 {
        let [x, y, z] = self.rotation_deg;
        let m = mul(turn_around(2, z), mul(turn_around(1, y), turn_around(0, x)));
        m.map(|row| row.map(|value| value * self.scale))
    }

    /// Where the centre of the mesh's bounding box lands.
    pub fn translation(&self, center: [f64; 3]) -> [f64; 3] {
        let turned = apply(self.rotation(), center);
        [0, 1, 2].map(|axis| center[axis] + self.offset[axis] - turned[axis])
    }

    /// The rotation and scaling that undo [`MeshTransform::rotation`], by
    /// rows.
    fn inverse_rotation(&self) -> Mat3 {
        let [x, y, z] = self.rotation_deg;
        let m = mul(
            turn_around(0, -x),
            mul(turn_around(1, -y), turn_around(2, -z)),
        );
        let inverse = 1.0 / self.scale;
        m.map(|row| row.map(|value| value * inverse))
    }

    /// `mesh` with this transform undone: the geometry before [`Self::applied`].
    pub fn inverse_applied(&self, mesh: &Mesh) -> Mesh {
        if self.is_identity() {
            return mesh.clone();
        }
        let Some((lo, hi)) = mesh.bounds() else {
            return mesh.clone();
        };
        // The centre of the transformed mesh is the old centre moved by the
        // offset; turning and scaling keep the centre.
        let center = [0, 1, 2].map(|axis| (lo[axis] + hi[axis]) / 2.0);
        let origin = [0, 1, 2].map(|axis| center[axis] - self.offset[axis]);
        let rotation = self.inverse_rotation();
        let mut transformed = mesh.clone();
        for vertex in &mut transformed.vertices {
            let relative = [0, 1, 2].map(|axis| vertex[axis] - center[axis]);
            let placed = apply(rotation, relative);
            for (axis, value) in vertex.iter_mut().enumerate() {
                *value = placed[axis] + origin[axis];
            }
        }
        transformed
    }

    /// `mesh` turned and scaled around its centre and moved by the offset.
    pub fn applied(&self, mesh: &Mesh) -> Mesh {
        if self.is_identity() {
            return mesh.clone();
        }
        let Some((lo, hi)) = mesh.bounds() else {
            return mesh.clone();
        };
        let center = [0, 1, 2].map(|axis| (lo[axis] + hi[axis]) / 2.0);
        let rotation = self.rotation();
        let translation = self.translation(center);
        let mut transformed = mesh.clone();
        for vertex in &mut transformed.vertices {
            let placed = apply(rotation, *vertex);
            for (axis, value) in vertex.iter_mut().enumerate() {
                *value = placed[axis] + translation[axis];
            }
        }
        transformed
    }
}

// ---------------------------------------------------------------------------
// Parts, volumes and the settings of objects

/// What a [`Volume`] of an object does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VolumeKind {
    /// The object prints with settings of its own inside it.
    Modifier,
    /// Its volume is cut out of the object.
    Negative,
    /// Overhangs inside it get no support.
    SupportBlocker,
    /// Overhangs inside it get support.
    SupportEnforcer,
}

impl VolumeKind {
    /// The name for people, as the object tree shows it.
    pub fn label(self) -> &'static str {
        match self {
            Self::Modifier => "Modifier",
            Self::Negative => "Negative volume",
            Self::SupportBlocker => "Support blocker",
            Self::SupportEnforcer => "Support enforcer",
        }
    }

    /// The settings it may set for its part of the object, in the form
    /// [`Settings::set`] takes; none for kinds that change no setting.
    pub fn settings(self) -> &'static [&'static str] {
        match self {
            Self::Modifier => MODIFIER_SETTINGS,
            _ => &[],
        }
    }

    /// Largest number of volumes of this kind one object may have; the
    /// slicer takes no more.
    pub fn limit(self) -> usize {
        match self {
            Self::Modifier => MAX_MODIFIERS,
            Self::Negative => MAX_NEGATIVES,
            Self::SupportBlocker | Self::SupportEnforcer => MAX_SUPPORT_VOLUMES,
        }
    }

    /// How the kind is written in the project data.
    fn code(self) -> &'static str {
        match self {
            Self::Modifier => "modifier",
            Self::Negative => "negative",
            Self::SupportBlocker => "blocker",
            Self::SupportEnforcer => "enforcer",
        }
    }

    /// The kind written as `code`; `None` for one this version does not know.
    fn from_code(code: &str) -> Option<Self> {
        [
            Self::Modifier,
            Self::Negative,
            Self::SupportBlocker,
            Self::SupportEnforcer,
        ]
        .into_iter()
        .find(|kind| kind.code() == code)
    }
}

/// A mesh of an object that is not printed: a modifier, a negative volume,
/// a support blocker or enforcer (see [`VolumeKind`]). The mesh is in the
/// same coordinates as the object's, so it moves and turns with it.
#[derive(Debug, Clone, PartialEq)]
pub struct Volume {
    /// The name for people; unique among the volumes of its object.
    pub name: String,
    /// What it does.
    pub kind: VolumeKind,
    /// The geometry, in the object's coordinates.
    pub mesh: Mesh,
    /// How it is moved, turned and scaled inside the object.
    pub transform: MeshTransform,
    /// Settings by name with their values as text, in the form
    /// [`Settings::set`] takes; only the keys of [`VolumeKind::settings`]
    /// count. Empty for kinds that change no setting.
    pub values: Vec<(String, String)>,
}

impl Volume {
    /// A volume of `kind` that changes nothing yet.
    pub fn new(name: impl Into<String>, kind: VolumeKind, mesh: Mesh) -> Self {
        Self {
            name: name.into(),
            kind,
            mesh,
            transform: MeshTransform::default(),
            values: Vec::new(),
        }
    }

    /// The mesh as it sits in the object: turned, scaled and moved by its
    /// transform.
    pub fn transformed_mesh(&self) -> Mesh {
        self.transform.applied(&self.mesh)
    }
}

/// A part of an object: a mesh in the object's own coordinates. The object
/// is printed as all its parts together.
#[derive(Debug, Clone, PartialEq)]
pub struct Part {
    /// The name for people; unique among the parts of its object.
    pub name: String,
    /// The geometry, in the object's coordinates.
    pub mesh: std::sync::Arc<Mesh>,
    /// How it is moved, turned and scaled inside the object.
    pub transform: MeshTransform,
    /// The extruder that prints the whole part, counted from 0; `None`
    /// keeps the extruders the mesh came with.
    pub extruder: Option<u32>,
}

/// An object on a plate as slicing takes it: borrowed from the app's plate
/// or from a [`Project`].
#[derive(Debug, Clone, Copy)]
pub struct PlacedObject<'a> {
    /// The name for people, which errors name.
    pub name: &'a str,
    /// The mesh as the plate keeps it (see [`center_on_axis`]), with all
    /// its parts.
    pub mesh: &'a Mesh,
    /// Where it sits.
    pub placement: Placement,
    /// Settings of its own, by key, as text; only keys of
    /// [`crate::OBJECT_SETTINGS`].
    pub overrides: &'a BTreeMap<String, String>,
    /// Ranges of height with settings of their own.
    pub ranges: &'a [HeightRange],
    /// The layer height wanted at chosen heights, if any (see
    /// [`LayerProfile`]); its ranges count below `ranges`.
    pub layer_profile: Option<&'a LayerProfile>,
    /// Its modifiers, negative volumes and support volumes.
    pub volumes: &'a [Volume],
}

impl PlacedObject<'_> {
    /// The mesh to slice, where it is placed.
    pub fn placed_mesh(&self) -> Mesh {
        placed_mesh(self.mesh, &self.placement)
    }

    /// A mesh of the object's volumes as slicing takes it: turned, scaled
    /// and moved with the object.
    fn placed_volume(&self, volume: &Volume) -> Mesh {
        placed_with(&volume.transformed_mesh(), self.mesh, &self.placement)
    }

    /// The modifiers, as slicing takes them.
    pub fn modifiers(&self) -> Vec<Modifier> {
        self.volumes
            .iter()
            .filter(|v| v.kind == VolumeKind::Modifier)
            .map(|v| Modifier {
                mesh: self.placed_volume(v),
                values: v.values.clone(),
            })
            .collect()
    }

    /// The meshes cut out of the object, as slicing takes them.
    pub fn negatives(&self) -> Vec<Mesh> {
        self.volumes
            .iter()
            .filter(|v| v.kind == VolumeKind::Negative)
            .map(|v| self.placed_volume(v))
            .collect()
    }

    /// The support blockers and enforcers, as slicing takes them.
    pub fn support_volumes(&self) -> Vec<SupportVolume> {
        self.volumes
            .iter()
            .filter_map(|v| match v.kind {
                VolumeKind::SupportBlocker => Some(SupportVolume::blocker(self.placed_volume(v))),
                VolumeKind::SupportEnforcer => Some(SupportVolume::enforcer(self.placed_volume(v))),
                _ => None,
            })
            .collect()
    }
}

/// The settings, ranges and volumes of every object of a plate, as slicing
/// takes them (see [`crate::OwnSettings`]).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PlateOwnSettings {
    /// The settings of every object of its own, in the order of the
    /// objects; `None` where it prints with the plate's.
    pub object_settings: Vec<Option<Settings>>,
    /// The height ranges of every object.
    pub ranges: Vec<Vec<HeightRange>>,
    /// The modifiers of every object.
    pub modifiers: Vec<Vec<Modifier>>,
    /// The negative volumes of every object.
    pub negatives: Vec<Vec<Mesh>>,
    /// The support blockers and enforcers of every object.
    pub support_volumes: Vec<Vec<SupportVolume>>,
}

impl PlateOwnSettings {
    /// These settings for [`crate::generate_plate_with_own_settings`].
    pub fn borrowed(&self) -> crate::OwnSettings<'_> {
        crate::OwnSettings {
            objects: &self.object_settings,
            ranges: &self.ranges,
            modifiers: &self.modifiers,
            negatives: &self.negatives,
            support_volumes: &self.support_volumes,
        }
    }
}

/// `error` with the name of its object in front of the message.
fn named(mut error: Diagnostic, object: &str) -> Diagnostic {
    error.message = format!("{object}: {}", error.message);
    error
}

/// Checks that `values` only name settings of `allowed` and that each fits
/// `settings`; `what` names the volume or range in the message.
pub fn check_values(
    settings: &Settings,
    allowed: &[&str],
    values: &[(String, String)],
    what: &str,
) -> Result<(), Diagnostic> {
    for (key, value) in values {
        if !allowed.contains(&key.as_str()) {
            return Err(Diagnostic::error(
                "ui.setting_not_allowed",
                format!("{what}: '{key}' cannot be set there"),
            )
            .with("key", key)
            .with("allowed", allowed.join(", ")));
        }
        settings.clone().set(key, value).map_err(|e| {
            let mut error = e.diagnostic().with("where", what);
            error.message = format!("{what}: {}", error.message);
            error
        })?;
    }
    Ok(())
}

/// The settings of every object of its own, in order: `settings` with its
/// overrides, or `None` for an object without. Fails, naming the object, if
/// an override is not valid with `settings`.
pub fn object_settings(
    objects: &[PlacedObject],
    settings: &Settings,
) -> Result<Vec<Option<Settings>>, Diagnostic> {
    objects
        .iter()
        .map(|object| {
            if object.overrides.is_empty() {
                return Ok(None);
            }
            let mut own = settings.clone();
            let values = object
                .overrides
                .iter()
                .map(|(k, v)| (k.as_str(), v.as_str()));
            own.set_all(values).map_err(|e| {
                let mut error = e.diagnostic().with("object", object.name);
                error.message = format!(
                    "{} (settings of the object): {}",
                    object.name, error.message
                );
                error
            })?;
            Ok(Some(own))
        })
        .collect()
}

/// The settings, ranges and volumes of every object, for slicing over
/// `settings`, the plate's. Fails, naming the object, if a value there is
/// not valid, a range does not end above where it starts or an object has
/// more volumes of a kind than [`VolumeKind::limit`].
pub fn own_settings(
    objects: &[PlacedObject],
    settings: &Settings,
) -> Result<PlateOwnSettings, Diagnostic> {
    let own = PlateOwnSettings {
        object_settings: object_settings(objects, settings)?,
        ranges: objects
            .iter()
            .map(|o| {
                // The profile first: the object's own ranges override it.
                let mut ranges = o
                    .layer_profile
                    .map(LayerProfile::ranges)
                    .unwrap_or_default();
                ranges.extend_from_slice(o.ranges);
                ranges
            })
            .collect(),
        modifiers: objects.iter().map(PlacedObject::modifiers).collect(),
        negatives: objects.iter().map(PlacedObject::negatives).collect(),
        support_volumes: objects.iter().map(PlacedObject::support_volumes).collect(),
    };
    for object in objects {
        if let Some(profile) = object.layer_profile {
            profile.check(settings, object.name)?;
        }
        for range in object.ranges {
            if !(range.from.is_finite() && range.to.is_finite() && range.from < range.to) {
                return Err(Diagnostic::error(
                    "ui.invalid_range",
                    format!(
                        "{}: the height range from {} to {} mm does not end above where it starts",
                        object.name, range.from, range.to
                    ),
                ));
            }
            check_values(settings, RANGE_SETTINGS, &range.values, "height range")
                .map_err(|error| named(error, object.name))?;
        }
        for volume in object.volumes {
            let count = object
                .volumes
                .iter()
                .filter(|v| v.kind == volume.kind)
                .count();
            if count > volume.kind.limit() {
                return Err(Diagnostic::error(
                    "ui.too_many_volumes",
                    format!(
                        "{}: {} {} volumes, but the slicer takes {}",
                        object.name,
                        count,
                        volume.kind.label().to_lowercase(),
                        volume.kind.limit()
                    ),
                ));
            }
            check_values(
                settings,
                volume.kind.settings(),
                &volume.values,
                &volume.name,
            )
            .map_err(|error| named(error, object.name))?;
        }
    }
    Ok(own)
}

// ---------------------------------------------------------------------------
// The project file

/// The settings of a project, as the app keeps them.
#[derive(Debug, Clone, PartialEq)]
pub struct ProjectSettings {
    /// The settings files in use, in order, with where they came from
    /// (a path or a `builtin:` profile).
    pub files: Vec<(PathBuf, SettingsFile)>,
    /// The values of the side panel.
    pub common: CommonSettings,
    /// The values set in the list of all settings, by key.
    pub edits: BTreeMap<String, String>,
    /// Single `key = value` lines.
    pub overrides: String,
}

impl ProjectSettings {
    /// The settings the plates slice with, as the app builds them: the
    /// files over the defaults ([`load_settings`]), then [`build_edited`].
    pub fn settings(&self) -> Result<Settings, Diagnostic> {
        let files: Vec<SettingsFile> = self.files.iter().map(|(_, file)| file.clone()).collect();
        let base = load_settings(&files)?;
        build_edited(&base, &self.common, &self.overrides, &self.edits)
    }
}

/// What a project says about itself, for people: shown on the Project
/// page and written as the 3MF metadata `Title`, `Designer`,
/// `Description` and `LicenseTerms` for other programs.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ProjectInfo {
    /// The name of the project.
    pub title: String,
    /// Who made the models.
    pub designer: String,
    /// The licence the models are under.
    pub license: String,
    /// Notes, such as how to print or put the parts together.
    pub description: String,
}

impl ProjectInfo {
    /// The 3MF metadata of the fields that are not empty.
    pub fn metadata(&self) -> Vec<(String, String)> {
        [
            ("Title", &self.title),
            ("Designer", &self.designer),
            ("Description", &self.description),
            ("LicenseTerms", &self.license),
        ]
        .into_iter()
        .filter(|(_, value)| !value.trim().is_empty())
        .map(|(name, value)| (name.to_owned(), value.clone()))
        .collect()
    }
}

/// A model of a project: an object of the package, which several items
/// may share.
#[derive(Debug, Clone, PartialEq)]
pub struct ProjectModel {
    /// The name for people.
    pub name: String,
    /// The mesh with the extruders of its triangles, as the package stores
    /// it; the plate keeps it centred with [`center_on_axis`].
    pub mesh: Mesh,
}

/// A model on a plate of a project.
#[derive(Debug, Clone, PartialEq)]
pub struct ProjectItem {
    /// The model, by its index in [`Project::models`].
    pub model: usize,
    /// Where it sits.
    pub placement: Placement,
    /// Settings of its own, by key, as text; only keys of
    /// [`crate::OBJECT_SETTINGS`].
    pub overrides: BTreeMap<String, String>,
    /// The filament slot that prints the whole object, counted from 0. The
    /// model's mesh already carries it.
    pub extruder: Option<u32>,
    /// The parts the object is made of, in the model's (centred)
    /// coordinates, before their transforms; empty while the model is its
    /// only part.
    pub parts: Vec<Part>,
    /// Ranges of height with settings of their own.
    pub ranges: Vec<HeightRange>,
    /// The layer height wanted at chosen heights (see [`LayerProfile`]).
    pub layer_profile: Option<LayerProfile>,
    /// Modifiers, negative volumes and support volumes.
    pub volumes: Vec<Volume>,
}

/// A project: its models, its plates and its settings.
#[derive(Debug, Clone, PartialEq)]
pub struct Project {
    /// The settings to use.
    pub settings: ProjectSettings,
    /// What the project says about itself.
    pub info: ProjectInfo,
    /// The models, which the items name by index.
    pub models: Vec<ProjectModel>,
    /// The items of every plate; a read project has at least one plate.
    pub plates: Vec<Vec<ProjectItem>>,
    /// What every plate has of its own, in the order of `plates`; may be
    /// shorter.
    pub plate_properties: Vec<PlateProperties>,
}

/// What a plate has of its own.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PlateProperties {
    /// The name the user gave it; empty without one.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub name: String,
    /// Settings the plate prints with instead of the project's, by key.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub settings: BTreeMap<String, String>,
}

impl PlateProperties {
    /// `settings` with the plate's own values over them; a value they
    /// reject stays as it was.
    pub fn apply(&self, settings: &mut Settings) {
        for (key, value) in &self.settings {
            let _ = settings.set(key, value);
        }
    }
}

/// Whether `bytes` are a project file of this program, not just a model.
pub fn is_project(bytes: &[u8]) -> bool {
    slicer_formats::looks_like_3mf(bytes)
        && matches!(slicer_formats::read_part(bytes, PROJECT_PART), Ok(Some(_)))
}

/// The content of [`PROJECT_PART`].
#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
struct Document {
    version: u32,
    application: String,
    info: ProjectInfo,
    settings: SettingsDoc,
    objects: Vec<ObjectDoc>,
    items: Vec<ItemDoc>,
    /// Left out while no plate has anything of its own.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    plates: Vec<PlateProperties>,
}

#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
struct SettingsDoc {
    overrides: String,
    common: CommonDoc,
    edits: BTreeMap<String, String>,
    files: Vec<FileDoc>,
}

/// A missing value is taken from the settings files.
#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
struct CommonDoc {
    layer_height: Option<f64>,
    infill_density: Option<f64>,
    wall_loops: Option<u32>,
    supports: Option<bool>,
}

#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
struct FileDoc {
    path: String,
    name: String,
    text: String,
}

#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
struct ObjectDoc {
    #[serde(skip_serializing_if = "Vec::is_empty")]
    extruders: Vec<[u32; 2]>,
}

/// A missing value is taken from the item's transform.
#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
struct ItemDoc {
    center: Option<[f64; 2]>,
    rotation: Option<f64>,
    scale: Option<f64>,
    /// The plate the model is on, counted from 0.
    #[serde(skip_serializing_if = "is_zero")]
    plate: usize,
    /// The filament slot that prints the whole object, counted from 0.
    #[serde(skip_serializing_if = "Option::is_none")]
    extruder: Option<u32>,
    /// The model's settings of its own.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    overrides: BTreeMap<String, String>,
    /// The parts the model is made of, in the model's triangle order.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    parts: Vec<PartDoc>,
    /// Ranges of height with settings of their own.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    ranges: Vec<RangeDoc>,
    /// The layer profile: layer height at chosen heights.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    layer_profile: Vec<ProfilePointDoc>,
    /// Modifiers, negative volumes and support volumes; their meshes are
    /// files in the package.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    volumes: Vec<VolumeDoc>,
}

/// A part of an item: how many of the model's triangles belong to it, in
/// order.
#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
struct PartDoc {
    name: String,
    triangles: usize,
    extruder: Option<u32>,
    #[serde(default, skip_serializing_if = "is_zero_offset")]
    offset: [f64; 3],
    #[serde(default, skip_serializing_if = "is_zero_offset")]
    rotation: [f64; 3],
    #[serde(default = "unit_scale", skip_serializing_if = "is_unit_scale")]
    scale: f64,
}

/// A point of a layer profile.
#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
struct ProfilePointDoc {
    z: f64,
    height: f64,
}

/// A range of height that prints with settings of its own.
#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
struct RangeDoc {
    from: f64,
    to: f64,
    values: BTreeMap<String, String>,
}

/// A mesh of an item that is not printed.
#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
struct VolumeDoc {
    name: String,
    /// `modifier`, `negative`, `blocker` or `enforcer`.
    kind: String,
    /// Name of the mesh's file in the package.
    file: String,
    #[serde(default, skip_serializing_if = "is_zero_offset")]
    offset: [f64; 3],
    #[serde(default, skip_serializing_if = "is_zero_offset")]
    rotation: [f64; 3],
    #[serde(default = "unit_scale", skip_serializing_if = "is_unit_scale")]
    scale: f64,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    values: BTreeMap<String, String>,
}

fn is_zero(n: &usize) -> bool {
    *n == 0
}

fn is_zero_offset(offset: &[f64; 3]) -> bool {
    *offset == [0.0; 3]
}

fn unit_scale() -> f64 {
    1.0
}

fn is_unit_scale(scale: &f64) -> bool {
    (*scale - 1.0).abs() < f64::EPSILON
}

/// Writes `project` as a project file, with `thumbnail` (PNG, may be empty)
/// as the picture of the package. Programs that know no plates see the
/// models of all plates where they lie.
pub fn write_project(project: &Project, thumbnail: Vec<u8>) -> Result<Vec<u8>, Diagnostic> {
    let settings = &project.settings;
    let mut package = ProjectPackage {
        metadata: project.info.metadata(),
        ..ProjectPackage::default()
    };
    let mut document = Document {
        version: PROJECT_VERSION,
        application: format!("spaghetti-slicer {}", env!("CARGO_PKG_VERSION")),
        info: project.info.clone(),
        settings: SettingsDoc {
            overrides: settings.overrides.clone(),
            common: CommonDoc {
                layer_height: Some(settings.common.layer_height),
                infill_density: Some(settings.common.infill_density),
                wall_loops: Some(settings.common.wall_loops),
                supports: Some(settings.common.supports),
            },
            edits: settings.edits.clone(),
            files: settings
                .files
                .iter()
                .map(|(path, file)| FileDoc {
                    path: path.to_string_lossy().into_owned(),
                    name: file.name.clone(),
                    text: file.text.clone(),
                })
                .collect(),
        },
        ..Document::default()
    };
    for model in &project.models {
        package.objects.push(slicer_formats::ProjectObject {
            name: model.name.clone(),
            mesh: model.mesh.clone(),
        });
        document.objects.push(ObjectDoc {
            extruders: extruder_runs(&model.mesh),
        });
    }
    let items = project
        .plates
        .iter()
        .enumerate()
        .flat_map(|(index, plate)| plate.iter().map(move |item| (index, item)));
    for (item_number, (on, item)) in items.enumerate() {
        let Some(model) = project.models.get(item.model) else {
            return Err(Diagnostic::error(
                "project.write",
                format!("the project cannot be written: no model {}", item.model),
            ));
        };
        let placement = item.placement;
        package.items.push(slicer_formats::ProjectItem {
            object: item.model,
            transform: transform(&model.mesh, &placement),
        });
        let parts: Vec<PartDoc> = if item.parts.is_empty() {
            vec![PartDoc {
                name: model.name.clone(),
                triangles: model.mesh.triangles.len(),
                extruder: None,
                offset: [0.0; 3],
                rotation: [0.0; 3],
                scale: 1.0,
            }]
        } else {
            item.parts
                .iter()
                .map(|part| PartDoc {
                    name: part.name.clone(),
                    triangles: part.mesh.triangles.len(),
                    extruder: part.extruder,
                    offset: part.transform.offset,
                    rotation: part.transform.rotation_deg,
                    scale: part.transform.scale,
                })
                .collect()
        };
        let ranges: Vec<RangeDoc> = item
            .ranges
            .iter()
            .map(|range| RangeDoc {
                from: range.from,
                to: range.to,
                values: range.values.iter().cloned().collect(),
            })
            .collect();
        let volumes: Vec<VolumeDoc> = item
            .volumes
            .iter()
            .enumerate()
            .map(|(index, volume)| {
                let file = format!("Metadata/spaghetti-volumes/{item_number}-{index}.stl");
                package
                    .files
                    .push((file.clone(), slicer_formats::write_stl_binary(&volume.mesh)));
                VolumeDoc {
                    name: volume.name.clone(),
                    kind: volume.kind.code().to_owned(),
                    file,
                    offset: volume.transform.offset,
                    rotation: volume.transform.rotation_deg,
                    scale: volume.transform.scale,
                    values: volume.values.iter().cloned().collect(),
                }
            })
            .collect();
        document.items.push(ItemDoc {
            center: Some(placement.center),
            rotation: Some(placement.rotation_deg),
            scale: Some(placement.scale),
            plate: on,
            extruder: item.extruder,
            overrides: item.overrides.clone(),
            parts,
            ranges,
            layer_profile: item
                .layer_profile
                .iter()
                .flat_map(|profile| &profile.points)
                .map(|&(z, height)| ProfilePointDoc { z, height })
                .collect(),
            volumes,
        });
    }
    if (project.plate_properties.iter()).any(|plate| *plate != PlateProperties::default()) {
        document.plates.clone_from(&project.plate_properties);
    }
    let text = toml::to_string(&document).map_err(|e| {
        Diagnostic::error(
            "project.write",
            format!("the project cannot be written: {e}"),
        )
    })?;
    package.parts.push((PROJECT_PART.to_owned(), text));
    package.thumbnail = thumbnail;
    slicer_formats::write_project(&package).map_err(|e| e.diagnostic())
}

/// Reads a project file. The warnings say what could not be taken over.
/// Items whose model has no geometry are left out.
pub fn read_project(bytes: &[u8]) -> Result<(Project, Diagnostics), Diagnostic> {
    let package =
        slicer_formats::read_project(bytes, &[PROJECT_PART]).map_err(|e| e.diagnostic())?;
    let Some((_, text)) = package.parts.iter().find(|(name, _)| name == PROJECT_PART) else {
        return Err(Diagnostic::error(
            "project.not_a_project",
            "the file is a model, not a project",
        ));
    };
    let document: Document = toml::from_str(text).map_err(|e| {
        Diagnostic::error(
            "project.invalid",
            format!("the project data cannot be read: {}", e.message()),
        )
    })?;
    let mut warnings = Diagnostics::new();
    if document.version > PROJECT_VERSION {
        warnings.push(
            Diagnostic::warning(
                "project.newer_version",
                format!(
                    "the project was saved by a newer version ({}); what this version does not know is left out",
                    document.application
                ),
            )
            .with("version", document.version),
        );
    }

    let info = document.info;
    let doc = document.settings;
    let files: Vec<(PathBuf, SettingsFile)> = doc
        .files
        .into_iter()
        .map(|file| {
            let name = if file.name.is_empty() {
                file.path.clone()
            } else {
                file.name
            };
            let text = file.text;
            (PathBuf::from(file.path), SettingsFile { name, text })
        })
        .collect();
    let list: Vec<SettingsFile> = files.iter().map(|(_, file)| file.clone()).collect();
    let mut common = CommonSettings::from_settings(&load_settings(&list).unwrap_or_default());
    let saved = doc.common;
    common.layer_height = saved.layer_height.unwrap_or(common.layer_height);
    common.infill_density = saved.infill_density.unwrap_or(common.infill_density);
    common.wall_loops = saved.wall_loops.unwrap_or(common.wall_loops);
    common.supports = saved.supports.unwrap_or(common.supports);
    let settings = ProjectSettings {
        files,
        common,
        edits: doc.edits,
        overrides: doc.overrides,
    };

    // Placements first: they need the objects as stored.
    let placements: Vec<Placement> = package
        .items
        .iter()
        .enumerate()
        .map(|(index, item)| {
            let derived = package
                .objects
                .get(item.object)
                .map_or(Placement::default_at_origin(), |object| {
                    placement_from(&object.mesh, &item.transform)
                });
            let saved = document.items.get(index);
            Placement {
                center: saved.and_then(|s| s.center).unwrap_or(derived.center),
                rotation_deg: saved
                    .and_then(|s| s.rotation)
                    .unwrap_or(derived.rotation_deg),
                scale: saved.and_then(|s| s.scale).unwrap_or(derived.scale),
            }
        })
        .collect();
    let models: Vec<ProjectModel> = package
        .objects
        .into_iter()
        .enumerate()
        .map(|(index, object)| {
            let mut mesh = object.mesh;
            if let Some(doc) = document.objects.get(index) {
                set_extruder_runs(&mut mesh, &doc.extruders);
            }
            ProjectModel {
                name: object.name,
                mesh,
            }
        })
        .collect();
    // The models as the plate keeps them, which the parts are cut from;
    // `None` for those without geometry.
    let centred: Vec<Option<Mesh>> = models
        .iter()
        .map(|model| {
            let mut mesh = model.mesh.clone();
            center_on_axis(&mut mesh).map(|_| mesh)
        })
        .collect();
    let mut plates: Vec<Vec<ProjectItem>> = vec![Vec::new()];
    for (index, (item, placement)) in package.items.iter().zip(placements).enumerate() {
        let (Some(model), Some(Some(mesh))) = (models.get(item.object), centred.get(item.object))
        else {
            continue;
        };
        let doc = document.items.get(index);
        // ponytail: a plate number from a broken file could ask for very
        // many empty plates; 100 is more than anyone arranges by hand.
        let on = doc.map_or(0, |d| d.plate).min(99);
        while plates.len() <= on {
            plates.push(Vec::new());
        }
        let (mut parts, mut ranges, mut volumes) = (Vec::new(), Vec::new(), Vec::new());
        let mut layer_profile = None;
        if let Some(doc) = doc {
            if !doc.layer_profile.is_empty() {
                layer_profile = Some(LayerProfile {
                    points: doc.layer_profile.iter().map(|p| (p.z, p.height)).collect(),
                });
            }
            parts = parts_from(mesh, &doc.parts);
            ranges = doc.ranges.iter().map(range_from).collect();
            volumes = volumes_from(bytes, &model.name, &doc.volumes, &mut warnings);
        }
        plates[on].push(ProjectItem {
            model: item.object,
            placement,
            overrides: doc.map(|d| d.overrides.clone()).unwrap_or_default(),
            extruder: doc.and_then(|d| d.extruder),
            parts,
            ranges,
            layer_profile,
            volumes,
        });
    }
    // A plate with a name or values of its own stays without models.
    let plate_properties = document.plates;
    while plates.len() < plate_properties.len().min(100) {
        plates.push(Vec::new());
    }
    Ok((
        Project {
            settings,
            info,
            models,
            plates,
            plate_properties,
        },
        warnings,
    ))
}

impl Placement {
    /// At the origin, unrotated, at the original size.
    fn default_at_origin() -> Self {
        Self {
            center: [0.0, 0.0],
            rotation_deg: 0.0,
            scale: 1.0,
        }
    }
}

impl Project {
    /// The meshes of the items of plate `plate` (from 0) where they are
    /// placed, and their settings, ranges and volumes over `settings`, as
    /// the app slices that plate. Fails, naming the object, if a value of
    /// an object is not valid (see [`own_settings`]); a plate that does not
    /// exist has no objects.
    pub fn plate_input(
        &self,
        plate: usize,
        settings: &Settings,
    ) -> Result<(Vec<Mesh>, PlateOwnSettings), Diagnostic> {
        let items = self.plates.get(plate).map_or(&[][..], Vec::as_slice);
        let mut centred: Vec<Option<Mesh>> = vec![None; self.models.len()];
        for item in items {
            if let (Some(slot @ None), Some(model)) =
                (centred.get_mut(item.model), self.models.get(item.model))
            {
                let mut mesh = model.mesh.clone();
                if center_on_axis(&mut mesh).is_some() {
                    *slot = Some(mesh);
                }
            }
        }
        let objects: Vec<PlacedObject> = items
            .iter()
            .filter_map(|item| {
                let mesh = centred.get(item.model)?.as_ref()?;
                Some(PlacedObject {
                    name: &self.models.get(item.model)?.name,
                    mesh,
                    placement: item.placement,
                    overrides: &item.overrides,
                    ranges: &item.ranges,
                    layer_profile: item.layer_profile.as_ref(),
                    volumes: &item.volumes,
                })
            })
            .collect();
        let meshes = objects.iter().map(PlacedObject::placed_mesh).collect();
        Ok((meshes, own_settings(&objects, settings)?))
    }
}

/// The height range `doc` describes.
fn range_from(doc: &RangeDoc) -> HeightRange {
    HeightRange {
        from: doc.from,
        to: doc.to,
        values: doc
            .values
            .iter()
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect(),
    }
}

/// The parts of `mesh` as `docs` split it, by triangle counts; empty if the
/// counts do not cover the mesh or there is only one part.
fn parts_from(mesh: &Mesh, docs: &[PartDoc]) -> Vec<Part> {
    let total: usize = docs.iter().map(|doc| doc.triangles).sum();
    if docs.len() < 2 || total != mesh.triangles.len() {
        return Vec::new();
    }
    let mut parts = Vec::new();
    let mut first = 0;
    for doc in docs {
        let end = first + doc.triangles;
        let name = if doc.name.is_empty() {
            format!("Part {}", parts.len() + 1)
        } else {
            doc.name.clone()
        };
        let transform = MeshTransform {
            offset: doc.offset,
            rotation_deg: doc.rotation,
            scale: doc.scale,
        };
        // The package holds the object as it prints, after the parts'
        // transforms; the parts are stored as they were before.
        let part = transform.inverse_applied(&sub_mesh(mesh, first..end));
        parts.push(Part {
            name,
            mesh: std::sync::Arc::new(part),
            transform,
            extruder: doc.extruder,
        });
        first = end;
    }
    parts
}

/// The triangles `range` of `mesh` as a mesh of their own, with their
/// extruders, seam and support painting and without unused vertices.
pub fn sub_mesh(mesh: &Mesh, range: std::ops::Range<usize>) -> Mesh {
    let mut remap: BTreeMap<u32, u32> = BTreeMap::new();
    let mut part = Mesh::default();
    for index in range {
        let Some(triangle) = mesh.triangles.get(index) else {
            continue;
        };
        let mut ids = [0u32; 3];
        for (slot, &old) in ids.iter_mut().zip(triangle) {
            *slot = *remap.entry(old).or_insert_with(|| {
                part.vertices
                    .push(mesh.vertices.get(old as usize).copied().unwrap_or_default());
                (part.vertices.len() - 1) as u32
            });
        }
        part.triangles.push(ids);
        if !mesh.extruders.is_empty() {
            part.extruders.push(mesh.extruder(index));
        }
        if index < mesh.seams.len() {
            part.set_seam(part.triangles.len() - 1, mesh.seam(index));
        }
        if index < mesh.supports.len() {
            part.set_support(part.triangles.len() - 1, mesh.support(index));
        }
    }
    part
}

/// The volumes `docs` describe, their meshes read from the package of
/// `bytes`; what cannot be read is reported in `warnings` and left out.
fn volumes_from(
    bytes: &[u8],
    model: &str,
    docs: &[VolumeDoc],
    warnings: &mut Diagnostics,
) -> Vec<Volume> {
    let mut volumes = Vec::new();
    for doc in docs {
        let Some(kind) = VolumeKind::from_code(&doc.kind) else {
            warnings.push(Diagnostic::warning(
                "project.volume_skipped",
                format!(
                    "{model}: '{0}' is not a kind of volume this version knows; left out",
                    doc.kind
                ),
            ));
            continue;
        };
        let mesh = slicer_formats::read_file(bytes, &doc.file)
            .ok()
            .flatten()
            .and_then(|data| slicer_formats::parse_model(&data, None, warnings).ok());
        let Some(mesh) = mesh else {
            warnings.push(Diagnostic::warning(
                "project.volume_skipped",
                format!(
                    "{model}: the mesh of '{}' cannot be read; left out",
                    doc.name
                ),
            ));
            continue;
        };
        let name = if doc.name.is_empty() {
            kind.label().to_owned()
        } else {
            doc.name.clone()
        };
        let mut volume = Volume::new(name, kind, mesh);
        volume.transform = MeshTransform {
            offset: doc.offset,
            rotation_deg: doc.rotation,
            scale: doc.scale,
        };
        volume.values = doc
            .values
            .iter()
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect();
        volumes.push(volume);
    }
    volumes
}

/// The 3MF transform that puts the model `mesh` (centred as the plate keeps
/// it) where [`placed_mesh`] puts it: turned and scaled around the origin,
/// then moved so that the centre of its box lies at the placement's centre.
fn transform(mesh: &Mesh, placement: &Placement) -> [f64; 12] {
    let (sin, cos) = sin_cos_degrees(placement.rotation_deg);
    let s = placement.scale;
    let (a, b) = (s * cos, s * sin);
    let turned = used_vertices(mesh).map(|v| [a * v[0] - b * v[1], b * v[0] + a * v[1]]);
    let middle = bounds_2d(turned).map_or([0.0, 0.0], |(lo, hi)| {
        [(lo[0] + hi[0]) / 2.0, (lo[1] + hi[1]) / 2.0]
    });
    [
        a,
        b,
        0.0,
        -b,
        a,
        0.0,
        0.0,
        0.0,
        s,
        placement.center[0] - middle[0],
        placement.center[1] - middle[1],
        0.0,
    ]
}

/// The placement that comes closest to `m` for an object `mesh`: its turn
/// around Z and its scale in X, and the centre of the placed box. Tilts
/// and uneven scales are not kept.
///
/// ponytail: `atan2` may differ in the last bit between platforms; only
/// files without the saved placement (not written by this program) take
/// this path.
fn placement_from(mesh: &Mesh, m: &[f64; 12]) -> Placement {
    let placed = used_vertices(mesh).map(|v| {
        [
            v[0] * m[0] + v[1] * m[3] + v[2] * m[6] + m[9],
            v[0] * m[1] + v[1] * m[4] + v[2] * m[7] + m[10],
        ]
    });
    let center = bounds_2d(placed).map_or([0.0, 0.0], |(lo, hi)| {
        [(lo[0] + hi[0]) / 2.0, (lo[1] + hi[1]) / 2.0]
    });
    Placement {
        center,
        rotation_deg: m[1].atan2(m[0]).to_degrees(),
        scale: m[0].hypot(m[1]),
    }
}

/// The vertices that belong to a triangle.
fn used_vertices(mesh: &Mesh) -> impl Iterator<Item = [f64; 3]> + '_ {
    mesh.triangles
        .iter()
        .flatten()
        .filter_map(|&i| mesh.vertices.get(i as usize).copied())
}

/// The extruders of the triangles as runs of `[count, extruder]`; empty if
/// the mesh lists none.
fn extruder_runs(mesh: &Mesh) -> Vec<[u32; 2]> {
    let mut runs: Vec<[u32; 2]> = Vec::new();
    for &extruder in &mesh.extruders {
        match runs.last_mut() {
            Some([count, last]) if *last == extruder => *count += 1,
            _ => runs.push([1, extruder]),
        }
    }
    runs
}

/// Gives the triangles the extruders of `runs`, if the runs cover exactly
/// the triangles of the mesh.
fn set_extruder_runs(mesh: &mut Mesh, runs: &[[u32; 2]]) {
    let total: u64 = runs.iter().map(|&[count, _]| u64::from(count)).sum();
    if runs.is_empty() || total != mesh.triangles.len() as u64 {
        return;
    }
    mesh.extruders = runs
        .iter()
        .flat_map(|&[count, extruder]| std::iter::repeat_n(extruder, count as usize))
        .collect();
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    /// A project with two plates: a cube with a modifier and a height range
    /// on the first, a tall block on the second.
    fn sample() -> Project {
        let mut cube = Mesh::cuboid(10.0, 10.0, 10.0);
        center_on_axis(&mut cube).unwrap();
        let mut tall = Mesh::cuboid(5.0, 5.0, 20.0);
        center_on_axis(&mut tall).unwrap();
        let mut modifier = Volume::new("dense", VolumeKind::Modifier, Mesh::cuboid(4.0, 4.0, 4.0));
        modifier.values = vec![("infill_density".into(), "80".into())];
        modifier.transform.rotation_deg = [0.0, 0.0, 30.0];
        let item = |model, center| ProjectItem {
            model,
            placement: Placement {
                center,
                rotation_deg: 45.0,
                scale: 1.0,
            },
            overrides: BTreeMap::new(),
            extruder: None,
            parts: Vec::new(),
            ranges: Vec::new(),
            layer_profile: None,
            volumes: Vec::new(),
        };
        let mut first = item(0, [60.0, 70.0]);
        first.volumes.push(modifier);
        first.ranges.push(HeightRange {
            from: 2.0,
            to: 4.0,
            values: vec![("wall_loops".into(), "4".into())],
        });
        first.overrides.insert("infill_density".into(), "30".into());
        Project {
            info: ProjectInfo {
                title: "Test & co".into(),
                designer: "Someone".into(),
                license: String::new(),
                description: "Two lines\nof notes".into(),
            },
            settings: ProjectSettings {
                files: vec![(
                    PathBuf::from("printer.toml"),
                    SettingsFile {
                        name: "printer.toml".into(),
                        text: "layer_height = 0.28\n".into(),
                    },
                )],
                common: CommonSettings {
                    layer_height: 0.25,
                    infill_density: 20.0,
                    wall_loops: 3,
                    supports: false,
                },
                edits: BTreeMap::from([("brim_width".into(), "4".into())]),
                overrides: "skirt_loops = 2".into(),
            },
            models: vec![
                ProjectModel {
                    name: "cube".into(),
                    mesh: cube,
                },
                ProjectModel {
                    name: "tall".into(),
                    mesh: tall,
                },
            ],
            plates: vec![vec![first], vec![item(1, [100.0, 100.0])]],
            plate_properties: Vec::new(),
        }
    }

    #[test]
    fn what_a_plate_has_of_its_own_reads_back() {
        let mut project = sample();
        project.plate_properties = vec![
            PlateProperties::default(),
            PlateProperties {
                name: "Second".into(),
                settings: BTreeMap::from([("prime_tower_x".into(), "57.5".into())]),
            },
            // A named plate without models stays.
            PlateProperties {
                name: "Empty".into(),
                settings: BTreeMap::new(),
            },
        ];
        let bytes = write_project(&project, Vec::new()).unwrap();
        let (read, warnings) = read_project(&bytes).unwrap();
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(read.plate_properties, project.plate_properties);
        assert_eq!(read.plates.len(), 3);
        let mut settings = Settings::default();
        read.plate_properties[1].apply(&mut settings);
        assert_eq!(settings.prime_tower_x, 57.5);
    }

    #[test]
    fn a_written_project_reads_back() {
        let project = sample();
        let bytes = write_project(&project, Vec::new()).unwrap();
        assert!(is_project(&bytes));
        let (read, warnings) = read_project(&bytes).unwrap();
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(read.settings, project.settings);
        assert_eq!(read.models, project.models);
        assert_eq!(read.plates.len(), 2);
        let (a, b) = (&read.plates[0][0], &project.plates[0][0]);
        assert_eq!(a.placement, b.placement);
        assert_eq!(a.overrides, b.overrides);
        assert_eq!(a.ranges, b.ranges);
        assert_eq!(a.volumes[0].values, b.volumes[0].values);
        assert_eq!(a.volumes[0].transform, b.volumes[0].transform);
    }

    #[test]
    fn a_layer_profile_is_written_read_and_planned() {
        let mut project = sample();
        let profile = LayerProfile {
            points: vec![(1.0, 0.1), (4.0, 0.1), (8.0, 0.25)],
        };
        project.plates[0][0].layer_profile = Some(profile.clone());
        let bytes = write_project(&project, Vec::new()).unwrap();
        let (read, warnings) = read_project(&bytes).unwrap();
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(read.plates[0][0].layer_profile, Some(profile.clone()));
        assert_eq!(read.plates[1][0].layer_profile, None);

        // The profile's ranges come first, the object's own after them.
        let settings = project.settings.settings().unwrap();
        let (meshes, own) = read.plate_input(0, &settings).unwrap();
        let compiled = profile.ranges();
        assert_eq!(own.ranges[0].len(), compiled.len() + 1);
        assert_eq!(own.ranges[0][..compiled.len()], compiled[..]);
        assert_eq!(own.ranges[0].last().unwrap().values[0].0, "wall_loops");

        // The plan is thin low down and thick high up.
        let planned = crate::plan_layers(
            &meshes,
            own.borrowed(),
            crate::Placement::AsGiven,
            &settings,
            &mut Diagnostics::new(),
        )
        .unwrap();
        let at = |z: f64| planned.iter().find(|l| l.z > z).unwrap().height;
        assert!(at(2.5) < 0.12, "{planned:?}");
        assert!(at(9.5) > 0.2, "{planned:?}");
    }

    #[test]
    fn an_invalid_layer_profile_names_the_object() {
        let mut project = sample();
        project.plates[0][0].layer_profile = Some(LayerProfile {
            points: vec![(3.0, 0.1), (1.0, 0.1)],
        });
        let settings = project.settings.settings().unwrap();
        let error = project.plate_input(0, &settings).unwrap_err();
        assert_eq!(error.code, "ui.invalid_layer_profile");
        assert!(error.message.starts_with("cube: "), "{}", error.message);
    }

    #[test]
    fn settings_are_built_as_the_app_builds_them() {
        let settings = sample().settings.settings().unwrap();
        // The side panel over the file, then overrides and edits.
        assert_eq!(settings.layer_height, 0.25);
        assert_eq!(settings.wall_loops, 3);
        assert_eq!(settings.skirt_loops, 2);
        assert_eq!(settings.brim_width, 4.0);
    }

    #[test]
    fn a_plate_gives_its_meshes_and_object_settings() {
        let project = sample();
        let settings = project.settings.settings().unwrap();
        let (meshes, own) = project.plate_input(0, &settings).unwrap();
        assert_eq!(meshes.len(), 1);
        let (lo, hi) = meshes[0].bounds().unwrap();
        assert!(((lo[0] + hi[0]) / 2.0 - 60.0).abs() < 1e-9);
        assert!(((lo[1] + hi[1]) / 2.0 - 70.0).abs() < 1e-9);
        assert_eq!(
            own.object_settings[0].as_ref().unwrap().infill_density,
            30.0
        );
        assert_eq!(own.modifiers[0].len(), 1);
        assert_eq!(own.ranges[0].len(), 1);
        let (meshes, own) = project.plate_input(1, &settings).unwrap();
        assert_eq!(meshes.len(), 1);
        assert_eq!(own.object_settings, vec![None]);
        assert!(project.plate_input(5, &settings).unwrap().0.is_empty());
    }

    #[test]
    fn invalid_values_of_objects_name_the_object() {
        let mut project = sample();
        project.plates[0][0].ranges[0]
            .values
            .push(("nozzle_temp".into(), "200".into()));
        let settings = project.settings.settings().unwrap();
        let error = project.plate_input(0, &settings).unwrap_err();
        assert_eq!(error.code, "ui.setting_not_allowed");
        assert!(error.message.starts_with("cube: "), "{}", error.message);
    }

    #[test]
    fn turns_by_quarters_are_exact() {
        let placement = Placement {
            center: [0.0, 0.0],
            rotation_deg: 90.0,
            scale: 1.0,
        };
        assert_eq!(placement.turn([1.0, 0.0]), [0.0, 1.0]);
        let transform = MeshTransform {
            rotation_deg: [90.0, 0.0, 0.0],
            ..MeshTransform::default()
        };
        assert_eq!(
            apply(transform.rotation(), [0.0, 1.0, 0.0]),
            [0.0, 0.0, 1.0]
        );
    }

    #[test]
    fn models_are_not_projects() {
        let plain = slicer_formats::write_3mf(&Mesh::cuboid(1.0, 1.0, 1.0)).unwrap();
        assert!(!is_project(&plain));
        assert_eq!(
            read_project(&plain).unwrap_err().code,
            "project.not_a_project"
        );
    }
}
