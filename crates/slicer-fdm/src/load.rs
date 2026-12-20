//! Reading the models of a plate, as the command line tool and the server
//! do: model files (STL, 3MF), with the print settings that project files
//! of Orca Slicer and Bambu Studio store if asked for, split into their
//! objects where objects have settings of their own, and put on the bed.
//!
//! Settings are layered in this order, later ones winning: the defaults,
//! the settings of the projects ([`project_base`]), the caller's settings
//! for the plate. A single object starts from the plate's settings, takes
//! the values the project stores for it ([`model_objects`]) and then the
//! caller's settings for the objects of its model file ([`ObjectLayer`]).
//! Height ranges of an object ([`HeightRange`]) come from the project and
//! from the caller in the same order; they set their keys over whatever
//! the object ends up with. So do modifiers ([`Modifier`]): those of the
//! project first, then the caller's. Negative volumes of objects are
//! geometry, not settings: those of a project are always taken, with or
//! without its settings, followed by the caller's. Support blockers and
//! enforcers ([`SupportVolume`]) of the project (with its settings) and of
//! the caller go with their objects too.
//! [`read_plate`] does all of it; the steps are public for callers that
//! read their files in between.
//!
//! Nothing here touches the file system: models come as bytes.

use slicer_core::{Diagnose, Diagnostic, Diagnostics, Mesh};
use slicer_formats::{ObjectSettings, ProjectSettings};
use slicer_profiles::Settings;

use crate::{
    ARRANGE_GAP, HeightRange, MAX_MODIFIERS, MAX_NEGATIVES, MAX_SUPPORT_VOLUMES, Modifier,
    Placement, SupportVolume, apply_modifier_orca, apply_modifier_toml, apply_object_orca,
    apply_object_toml, apply_range_orca, apply_range_toml,
};

/// The first two of `items` (counted from 1) that overlap: their bounding
/// boxes meet, and at one of nine heights spread over the height they
/// share their cross-sections have more than 0.01 mm² in common.
fn overlapping_items(items: &[Mesh]) -> Option<(usize, usize)> {
    let bounds: Vec<Option<([f64; 3], [f64; 3])>> = items.iter().map(Mesh::bounds).collect();
    for (i, a) in items.iter().enumerate() {
        for (j, b) in items.iter().enumerate().skip(i + 1) {
            let (Some((alo, ahi)), Some((blo, bhi))) = (bounds[i], bounds[j]) else {
                continue;
            };
            if (0..3).any(|k| ahi[k] <= blo[k] || bhi[k] <= alo[k]) {
                continue;
            }
            let (lo, hi) = (alo[2].max(blo[2]), ahi[2].min(bhi[2]));
            let heights: Vec<f64> = (0..9)
                .map(|k| lo + (hi - lo) * (k as f64 + 0.5) / 9.0)
                .collect();
            let (sa, sb) = (
                slicer_core::slice::slice_mesh(a, &heights),
                slicer_core::slice::slice_mesh(b, &heights),
            );
            let common = sa.iter().zip(&sb).any(|(x, y)| {
                slicer_core::polygon::area(&slicer_core::polygon::intersection(x, y)) > 0.01
            });
            if common {
                return Some((i + 1, j + 1));
            }
        }
    }
    None
}

/// Largest number of setting names a warning lists in its message; the
/// `keys` field of the warning holds them all.
const LISTED_KEYS: usize = 12;

/// Largest number of height ranges of one object.
pub const MAX_RANGES: usize = 256;

/// The heights `Z1-Z2` of a height range in millimetres, as the command
/// line and the server take them, e.g. `10-20` or `2.5-7.25`; `None` unless
/// both are numbers with 0 <= Z1 < Z2.
pub fn parse_height_range(text: &str) -> Option<(f64, f64)> {
    let (from, to) = text.trim().split_once('-')?;
    let from: f64 = from.trim().parse().ok()?;
    let to: f64 = to.trim().parse().ok()?;
    (from.is_finite() && to.is_finite() && 0.0 <= from && from < to).then_some((from, to))
}

/// How messages name a model file or a settings text, e.g. by its path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Name {
    /// Put in front of messages, e.g. the path of a file or `model 2`.
    pub text: String,
    /// Key of the context entry naming it, e.g. `path` or `model`.
    pub key: &'static str,
    /// Value of that context entry.
    pub value: String,
}

impl Name {
    /// A name shown as `text` with the context entry `key` = `value`.
    pub fn new(text: impl Into<String>, key: &'static str, value: impl ToString) -> Self {
        Self {
            text: text.into(),
            key,
            value: value.to_string(),
        }
    }

    /// `diagnostic` with this name in front of its message and in its
    /// context.
    pub fn apply(&self, diagnostic: Diagnostic) -> Diagnostic {
        let mut diagnostic = diagnostic.with(self.key, &self.value);
        diagnostic.message = format!("{}: {}", self.text, diagnostic.message);
        diagnostic
    }
}

/// `diagnostic` named by `name`, unchanged without one.
fn named(name: Option<&Name>, diagnostic: Diagnostic) -> Diagnostic {
    match name {
        Some(name) => name.apply(diagnostic),
        None => diagnostic,
    }
}

/// One model file to slice.
#[derive(Debug, Clone, Copy)]
pub struct Model<'a> {
    /// The content of the file (STL or 3MF).
    pub bytes: &'a [u8],
    /// How messages about the file name it; without a name they do not.
    pub name: Option<&'a Name>,
}

/// Settings in TOML form for every object of one model file, layered over
/// the settings of each of them. They may only set
/// [`crate::OBJECT_SETTINGS`], for a height range
/// [`crate::RANGE_SETTINGS`], for a modifier [`crate::MODIFIER_SETTINGS`].
/// A layer may instead give a negative volume, which has no settings.
#[derive(Debug, Clone, PartialEq)]
pub struct ObjectLayer {
    /// The settings in TOML form.
    pub text: String,
    /// How errors about the text name it.
    pub name: Name,
    /// The heights in millimetres above the bed from which and up to which
    /// the settings count (see [`HeightRange`]); `None` for the whole
    /// object. Layers for the same heights go into one range.
    pub range: Option<(f64, f64)>,
    /// The volume of a modifier inside which the settings count (see
    /// [`Modifier`]), in the coordinates of the model file, which it is
    /// moved with; every layer with one makes a modifier of its own of
    /// every object of the model file. `range` must be `None` then.
    pub modifier: Option<Mesh>,
    /// A negative volume, in the coordinates of the model file, which it
    /// is moved with: cut out of every object of the model file (see
    /// [`crate::OwnSettings::negatives`]). `text` is not read then, and
    /// `range` and `modifier` must be `None`.
    pub negative: Option<Mesh>,
}

/// How the objects are put on the bed.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Placing {
    /// Keep every object where its file puts it, in bed coordinates, instead
    /// of centring or arranging.
    pub keep_positions: bool,
    /// Distance between arranged objects in millimetres, plus the brim.
    pub gap: f64,
}

impl Default for Placing {
    fn default() -> Self {
        Self {
            keep_positions: false,
            gap: ARRANGE_GAP,
        }
    }
}

/// The objects read from model files.
#[derive(Debug, Clone, Default)]
pub struct Objects {
    /// The mesh of every object.
    pub meshes: Vec<Mesh>,
    /// The settings of every object that has its own, for
    /// [`crate::generate_plate_with_object_settings`].
    pub settings: Vec<Option<Settings>>,
    /// The height ranges of every object, for
    /// [`crate::generate_plate_with_own_settings`].
    pub ranges: Vec<Vec<HeightRange>>,
    /// The modifiers of every object, for
    /// [`crate::generate_plate_with_own_settings`], placed with it.
    pub modifiers: Vec<Vec<Modifier>>,
    /// The negative volumes of every object, for
    /// [`crate::generate_plate_with_own_settings`], placed with it.
    pub negatives: Vec<Vec<Mesh>>,
    /// The support blockers and enforcers of every object, for
    /// [`crate::generate_plate_with_own_settings`], placed with it.
    pub support_volumes: Vec<Vec<SupportVolume>>,
    /// The model file (its index) every object comes from.
    pub model: Vec<usize>,
}

/// Up to [`LISTED_KEYS`] of `keys`, separated by commas, and how many more
/// there are.
fn listed(keys: &[&str]) -> String {
    let mut text = keys
        .iter()
        .take(LISTED_KEYS)
        .copied()
        .collect::<Vec<_>>()
        .join(", ");
    if keys.len() > LISTED_KEYS {
        text.push_str(&format!(" and {} more", keys.len() - LISTED_KEYS));
    }
    text
}

/// What plate `plate` (from 1) of a project of Orca Slicer or Bambu Studio
/// prints differently from the project's other plates: where its prime tower
/// stands, and whether it prints in vase mode. `config` are the project's
/// settings, `settings` those of the project as imported.
pub fn plate_settings(
    model: Model,
    config: Option<&str>,
    plate: u32,
    settings: &Settings,
) -> Result<Vec<(&'static str, String)>, Diagnostic> {
    let mut own = config.map_or_else(Vec::new, |config| {
        let index = plate.saturating_sub(1) as usize;
        let mut own = slicer_profiles::orca_plate_values(config, index, settings);
        own.extend(slicer_profiles::orca_filament_values(config));
        own
    });
    let plates =
        slicer_formats::read_plates(model.bytes).map_err(|e| named(model.name, e.diagnostic()))?;
    let info = plates.iter().find(|info| info.id == plate);
    if let Some(vase) = info.and_then(|info| info.spiral) {
        own.push(("spiral_vase", vase.to_string()));
    }
    let sequence = info.and_then(|info| info.print_sequence.as_deref());
    if let Some(values) =
        slicer_profiles::orca_sequence_values(config.unwrap_or_default(), sequence)
    {
        own.extend(values);
    }
    Ok(own)
}

/// Layers the settings of the whole project stored in a project file of
/// Orca Slicer or Bambu Studio over `base`. Returns what the file stores,
/// `None` if it is not a 3MF file. Settings without a counterpart are
/// reported (`project.settings_skipped`), as is a 3MF file that stores no
/// settings (`project.no_settings`). What is placed at layers of `plate`
/// (the first one for `None`) is taken: pauses as `pause_heights`, colour
/// changes by hand as `colour_change_heights` and changes to another
/// extruder as `extruder_changes`; custom G-code there is reported
/// (`project.layer_gcode_skipped`).
pub fn project_base(
    model: Model,
    plate: Option<u32>,
    base: &mut Settings,
    warnings: &mut Diagnostics,
) -> Result<Option<ProjectSettings>, Diagnostic> {
    if !slicer_formats::looks_like_3mf(model.bytes) {
        return Ok(None);
    }
    let name = model.name;
    let stored = slicer_formats::read_project_settings(model.bytes)
        .map_err(|e| named(name, e.diagnostic()))?;
    if stored.is_empty() {
        warnings.push(named(
            name,
            Diagnostic::warning(
                "project.no_settings",
                "the file stores no settings of Orca Slicer or Bambu Studio",
            ),
        ));
    }
    if let Some(config) = &stored.config {
        let import =
            slicer_profiles::import_orca(config, base).map_err(|e| named(name, e.diagnostic()))?;
        if !import.skipped.is_empty() {
            let keys: Vec<&str> = import.skipped.iter().map(|(k, _)| k.as_str()).collect();
            warnings.push(named(
                name,
                Diagnostic::warning(
                    "project.settings_skipped",
                    format!(
                        "{} of the project's settings have no counterpart and were left out ({} taken): {}",
                        keys.len(),
                        import.taken.len(),
                        listed(&keys)
                    ),
                )
                .with("taken", import.taken.len())
                .with("skipped", keys.len())
                .with("keys", keys.join(" ")),
            ));
        }
    }
    use slicer_formats::LayerGcode;
    let plate = plate.unwrap_or(1);
    for (key, value) in plate_settings(model, stored.config.as_deref(), plate, base)? {
        // A value our settings reject stays as it was.
        let _ = base.set(key, &value);
    }
    let entries: Vec<&LayerGcode> = (stored.layer_gcode.iter())
        .filter(|entry| entry.plate == plate)
        .collect();
    let heights = |kind: u32| -> String {
        let of_kind = entries.iter().filter(|entry| entry.kind == kind);
        of_kind
            .map(|e| e.top_z.to_string())
            .collect::<Vec<_>>()
            .join(",")
    };
    base.pause_heights = heights(LayerGcode::PAUSE);
    base.colour_change_heights = heights(LayerGcode::COLOUR_CHANGE);
    let changes: Vec<String> = (entries.iter())
        .filter(|entry| entry.kind == LayerGcode::EXTRUDER_CHANGE && entry.extruder > 0)
        .map(|entry| format!("{}:{}", entry.top_z, entry.extruder))
        .collect();
    base.extruder_changes = changes.join(",");
    let others = (entries.iter())
        .filter(|entry| {
            !matches!(
                (entry.kind, entry.extruder),
                (LayerGcode::PAUSE | LayerGcode::COLOUR_CHANGE, _)
                    | (LayerGcode::EXTRUDER_CHANGE, 1..)
            )
        })
        .count();
    if others > 0 {
        warnings.push(named(
            name,
            Diagnostic::warning(
                "project.layer_gcode_skipped",
                format!(
                    "{others} custom G-code entries placed at layers of plate {plate} are left out"
                ),
            )
            .with("count", others),
        ));
    }
    Ok(Some(stored))
}

/// What a project file sets for one object: its settings, `None` if they
/// change nothing, its height ranges, and the settings of its modifiers by
/// the identifier of their part (with no volume yet).
type ProjectObject = (Option<Settings>, Vec<HeightRange>, Vec<(u32, Modifier)>);

/// The settings of one object of a project file over `settings`, the
/// plate's, `None` if they change nothing, its height ranges and its
/// modifiers. Settings that are not taken are reported, as are ranges
/// whose heights are not valid.
fn project_object(
    name: Option<&Name>,
    object: &ObjectSettings,
    settings: &Settings,
    warnings: &mut Diagnostics,
) -> ProjectObject {
    let object_name = match &object.name {
        Some(object_name) => format!("object '{object_name}' (id {})", object.id),
        None => format!("object {}", object.id),
    };
    let mut own = settings.clone();
    let skipped = apply_object_orca(&mut own, &object.values);
    if !skipped.is_empty() {
        let keys: Vec<&str> = skipped.iter().map(|(k, _)| k.as_str()).collect();
        let reasons: Vec<String> = skipped
            .iter()
            .take(LISTED_KEYS)
            .map(|(key, reason)| format!("{key} ({reason})"))
            .collect();
        let more = if keys.len() > LISTED_KEYS {
            ", ..."
        } else {
            ""
        };
        warnings.push(named(
            name,
            Diagnostic::warning(
                "project.object_settings_skipped",
                format!(
                    "{object_name}: {} setting(s) were left out: {}{more}",
                    keys.len(),
                    reasons.join(", "),
                ),
            )
            .with("object", object.id)
            .with("keys", keys.join(" ")),
        ));
    }
    if !object.part_keys.is_empty() {
        let keys: Vec<&str> = object.part_keys.iter().map(String::as_str).collect();
        warnings.push(named(
            name,
            Diagnostic::warning(
                "project.part_settings_skipped",
                format!(
                    "{object_name}: settings of its parts other than modifiers are not read: {}",
                    listed(&keys)
                ),
            )
            .with("object", object.id)
            .with("keys", keys.join(" ")),
        ));
    }
    let ranges = project_ranges(name, object, &object_name, &own, warnings);
    let modifiers = project_modifiers(name, object, &object_name, &own, warnings);
    ((own != *settings).then_some(own), ranges, modifiers)
}

/// The settings of the modifiers of one object of a project file, whose
/// settings are `own`, by the identifier of their part; modifiers that
/// change nothing are left out. Settings that are not taken are reported
/// (`project.modifier_settings_skipped`).
fn project_modifiers(
    name: Option<&Name>,
    object: &ObjectSettings,
    object_name: &str,
    own: &Settings,
    warnings: &mut Diagnostics,
) -> Vec<(u32, Modifier)> {
    let mut modifiers = Vec::new();
    let mut skipped: Vec<String> = Vec::new();
    let mut reasons: Vec<String> = Vec::new();
    for stored in &object.modifiers {
        let mut modifier = Modifier::default();
        for (key, reason) in apply_modifier_orca(&mut modifier, own, &stored.values) {
            if !skipped.contains(&key) {
                if reasons.len() < LISTED_KEYS {
                    reasons.push(format!("{key} ({reason})"));
                }
                skipped.push(key);
            }
        }
        if !modifier.values.is_empty() {
            modifiers.push((stored.id, modifier));
        }
    }
    if !skipped.is_empty() {
        let more = if skipped.len() > LISTED_KEYS {
            ", ..."
        } else {
            ""
        };
        warnings.push(named(
            name,
            Diagnostic::warning(
                "project.modifier_settings_skipped",
                format!(
                    "{object_name}: {} setting(s) of its modifiers were left out: {}{more}",
                    skipped.len(),
                    reasons.join(", "),
                ),
            )
            .with("object", object.id)
            .with("keys", skipped.join(" ")),
        ));
    }
    modifiers
}

/// The height ranges of one object of a project file, whose settings are
/// `own`. Settings that are not taken are reported
/// (`project.range_settings_skipped`), as are ranges without valid heights
/// (`project.range_invalid`), which are left out.
// ponytail: the heights of a range are taken as heights above the bed;
// the project counts them from the bottom of the object, which is the
// same for objects standing on the bed.
fn project_ranges(
    name: Option<&Name>,
    object: &ObjectSettings,
    object_name: &str,
    own: &Settings,
    warnings: &mut Diagnostics,
) -> Vec<HeightRange> {
    let mut ranges = Vec::new();
    let mut skipped: Vec<String> = Vec::new();
    let mut reasons: Vec<String> = Vec::new();
    for stored in &object.ranges {
        let (from, to) = (stored.min_z, stored.max_z);
        if !(from.is_finite() && to.is_finite() && from < to) {
            warnings.push(named(
                name,
                Diagnostic::warning(
                    "project.range_invalid",
                    format!(
                        "{object_name}: a height range from {from} to {to} mm is not valid and was left out"
                    ),
                )
                .with("object", object.id),
            ));
            continue;
        }
        let mut range = HeightRange::new(from, to);
        for (key, reason) in apply_range_orca(&mut range, own, &stored.values) {
            if !skipped.contains(&key) {
                if reasons.len() < LISTED_KEYS {
                    reasons.push(format!("{key} ({reason})"));
                }
                skipped.push(key);
            }
        }
        if !range.values.is_empty() {
            ranges.push(range);
        }
    }
    if !skipped.is_empty() {
        let more = if skipped.len() > LISTED_KEYS {
            ", ..."
        } else {
            ""
        };
        warnings.push(named(
            name,
            Diagnostic::warning(
                "project.range_settings_skipped",
                format!(
                    "{object_name}: {} setting(s) of its height ranges were left out: {}{more}",
                    skipped.len(),
                    reasons.join(", "),
                ),
            )
            .with("object", object.id)
            .with("keys", skipped.join(" ")),
        ));
    }
    ranges
}

/// One object read by [`model_objects`]: its mesh, its settings if it has
/// its own, its height ranges, its modifiers, its negative volumes and its
/// support blockers and enforcers.
pub type ModelObject = (
    Mesh,
    Option<Settings>,
    Vec<HeightRange>,
    Vec<Modifier>,
    Vec<Mesh>,
    Vec<SupportVolume>,
);

/// Reads `model` as one object, or, if `stored` (what [`project_base`]
/// returned for it) gives settings of their own, height ranges or
/// modifiers with settings to objects on the plate (over `settings`, the
/// plate's), as one object per build item, each with the settings, ranges
/// and modifiers of its object. A project file with negative volumes
/// (parts with `subtype="negative_part"`) is always read as one object per
/// build item, each with its negative volumes, with or without `stored`.
/// `plate` selects a build plate of a project file with several plates.
/// Modifier parts and negative volumes of a project are never printed.
/// Support blockers and enforcers of a project split it like modifiers and
/// come with their objects, with `stored` only. Modifiers that name an
/// extruder of their own split it too, with or without `stored`, and keep
/// it as their value [`crate::MODIFIER_EXTRUDER`] (without `stored` the
/// only one). The colours of the triangles of a 3MF file are matched with
/// the filament colours of `settings` (see
/// [`slicer_formats::parse_3mf_plate_with_filaments`]).
pub fn model_objects(
    model: Model,
    stored: Option<&ProjectSettings>,
    settings: &Settings,
    plate: Option<u32>,
    warnings: &mut Diagnostics,
) -> Result<Vec<ModelObject>, Diagnostic> {
    let name = model.name;
    let with_project = stored.is_some();
    let stored = stored.filter(|stored| !stored.objects.is_empty());
    let is_3mf = slicer_formats::looks_like_3mf(model.bytes);
    let negative = is_3mf && slicer_formats::has_negative_parts(model.bytes);
    let coloured = is_3mf && slicer_formats::has_modifier_extruders(model.bytes);
    // The variable layer heights of a project count with its settings, as
    // its other settings of objects do.
    let profiles = if is_3mf && with_project {
        slicer_formats::read_layer_profiles(model.bytes).unwrap_or_default()
    } else {
        Default::default()
    };
    let profiled = !profiles.is_empty();
    let filaments = settings.filament_colours().unwrap_or_default();
    if stored.is_some() || negative || coloured || profiled {
        let mut found = Diagnostics::new();
        let objects = slicer_formats::parse_3mf_plate_parts_with_filaments(
            model.bytes,
            plate,
            &filaments,
            &mut found,
        )
        .map_err(|e| named(name, e.diagnostic()))?;
        // The settings of every object on the plate, once per object.
        let mut by_id: Vec<(u32, ProjectObject)> = Vec::new();
        for object in stored.map_or(&[][..], |_| objects.as_slice()) {
            if by_id.iter().all(|(known, _)| *known != object.id) {
                let own = match stored.and_then(|stored| stored.object(object.id)) {
                    Some(stored) => project_object(name, stored, settings, &mut found),
                    None => (None, Vec::new(), Vec::new()),
                };
                by_id.push((object.id, own));
            }
        }
        // Without settings of their own, negative volumes or support
        // blockers and enforcers the objects are read as one, as without
        // the project's settings.
        let supported = stored.is_some() && objects.iter().any(|o| !o.support_parts.is_empty());
        if negative
            || supported
            || coloured
            || profiled
            || by_id.iter().any(|(_, (own, ranges, modifiers))| {
                own.is_some() || !ranges.is_empty() || !modifiers.is_empty()
            })
        {
            for warning in found.as_slice() {
                warnings.push(warning.clone());
            }
            // Read without the project's settings, its modifiers are left
            // out, as when it is read as one, unless they name an extruder.
            let unprinted: usize = (objects.iter())
                .map(|o| o.modifiers.len() - o.modifier_extruders.len())
                .sum();
            if stored.is_none() && unprinted > 0 {
                warnings.push(
                    Diagnostic::warning(
                        "model.modifiers_not_printed",
                        format!(
                            "{unprinted} modifier part(s) of the project are not printed; their settings count only with the project's settings"
                        ),
                    )
                    .with("parts", unprinted),
                );
            }
            // So are its support blockers and enforcers.
            let unapplied: usize = objects.iter().map(|o| o.support_parts.len()).sum();
            if stored.is_none() && unapplied > 0 {
                warnings.push(
                    Diagnostic::warning(
                        "model.support_parts_not_applied",
                        format!(
                            "{unapplied} support blocker(s) or enforcer(s) of the project are not printed; they count only with the project's settings"
                        ),
                    )
                    .with("parts", unapplied),
                );
            }
            return Ok(objects
                .into_iter()
                .map(|object| {
                    let volumes = object
                        .support_parts
                        .into_iter()
                        .filter(|_| stored.is_some())
                        .map(|(kind, mesh)| match kind {
                            slicer_formats::SupportPart::Blocker => SupportVolume::blocker(mesh),
                            slicer_formats::SupportPart::Enforcer => SupportVolume::enforcer(mesh),
                        })
                        .collect();
                    let (own, mut ranges, stored) =
                        match by_id.iter().find(|(known, _)| *known == object.id) {
                            Some((_, (own, ranges, stored))) => {
                                (own.clone(), ranges.clone(), stored.as_slice())
                            }
                            None => (None, Vec::new(), &[][..]),
                        };
                    // The profile's ranges come first: the object's own
                    // ranges override them where they overlap.
                    if let (Some(points), Some((lo, hi))) =
                        (profiles.get(&object.id), object.mesh.bounds())
                    {
                        let label = format!("object {}", object.id);
                        if let Some(profile) = crate::project_layer_profile(
                            points,
                            hi[2] - lo[2],
                            &label,
                            settings,
                            warnings,
                        ) {
                            let mut all = profile.ranges();
                            all.append(&mut ranges);
                            ranges = all;
                        }
                    }
                    // Every modifier with settings or an extruder gets its
                    // volume.
                    let extruders = object.modifier_extruders;
                    let modifiers = object
                        .modifiers
                        .into_iter()
                        .filter_map(|(part, mesh)| {
                            let extruder = extruders.iter().find(|(id, _)| *id == part);
                            let mut modifier = match stored.iter().find(|(id, _)| *id == part) {
                                Some((_, modifier)) => Modifier {
                                    mesh,
                                    ..modifier.clone()
                                },
                                None if extruder.is_some() => Modifier::new(mesh),
                                None => return None,
                            };
                            if let Some((_, extruder)) = extruder {
                                let value = (extruder + 1).to_string();
                                (modifier.values).push((crate::MODIFIER_EXTRUDER.into(), value));
                            }
                            Some(modifier)
                        })
                        .collect();
                    (
                        object.mesh,
                        own,
                        ranges,
                        modifiers,
                        object.negatives,
                        volumes,
                    )
                })
                .collect());
        }
        // Only what was found about the settings counts, the rest is
        // found again below.
        for warning in found.as_slice() {
            if warning.code.starts_with("project.") {
                warnings.push(warning.clone());
            }
        }
    }
    let mesh = slicer_formats::parse_model_with_filaments(model.bytes, plate, &filaments, warnings)
        .map_err(|e| named(name, e))?;
    // Read as one, the build items of a 3MF print as one solid; where two
    // of them overlap that is likely a mistake in the file.
    if is_3mf {
        let items =
            slicer_formats::parse_3mf_plate_objects(model.bytes, plate, &mut Diagnostics::new())
                .map(|items| items.into_iter().map(|(_, mesh)| mesh).collect::<Vec<_>>())
                .unwrap_or_default();
        if let Some((a, b)) = overlapping_items(&items) {
            warnings.push(
                named(
                    name,
                    Diagnostic::warning(
                        "model.items_overlap",
                        format!(
                            "build items {a} and {b} of the 3MF file overlap; they print as one solid"
                        ),
                    ),
                )
                .with("items", format!("{a},{b}")),
            );
        }
    }
    Ok(vec![(
        mesh,
        None,
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
    )])
}

impl Objects {
    /// Reads the objects of every one of `models` with [`model_objects`];
    /// `stored[i]` is what [`project_base`] returned for model `i` (none if
    /// the slice is shorter), `layers[i]` the settings for the objects of
    /// model `i`, layered over each of them in order: first those for the
    /// whole object, then those for height ranges and modifiers. Fails if
    /// an object ends up with more than [`MAX_RANGES`] height ranges
    /// (`settings.too_many_ranges`), [`MAX_MODIFIERS`] modifiers
    /// (`settings.too_many_modifiers`), [`MAX_NEGATIVES`] negative volumes
    /// (`model.too_many_negatives`) or [`MAX_SUPPORT_VOLUMES`] support
    /// blockers and enforcers (`settings.too_many_support_volumes`); the
    /// negative volumes of `layers` follow those of the project.
    pub fn read(
        models: &[Model],
        stored: &[Option<ProjectSettings>],
        settings: &Settings,
        layers: &[Vec<ObjectLayer>],
        plate: Option<u32>,
        warnings: &mut Diagnostics,
    ) -> Result<Self, Diagnostic> {
        let mut objects = Self::default();
        for (index, model) in models.iter().enumerate() {
            let stored = stored.get(index).and_then(Option::as_ref);
            let layers = layers.get(index).map_or(&[][..], Vec::as_slice);
            // A project of Orca Slicer or Bambu Studio keeps its plates in a
            // grid, one beside the other; bring the models of the chosen plate
            // to where they stand on a bed of their own.
            let origin = plate_grid_origin(*model, plate, settings);
            for (mut mesh, mut own, mut ranges, mut modifiers, mut negatives, mut volumes) in
                model_objects(*model, stored, settings, plate, warnings)?
            {
                if origin != [0.0, 0.0] {
                    let offset = [-origin[0], -origin[1], 0.0];
                    mesh.translate(offset);
                    for modifier in &mut modifiers {
                        modifier.mesh.translate(offset);
                    }
                    for volume in &mut negatives {
                        volume.translate(offset);
                    }
                    for volume in &mut volumes {
                        volume.mesh.translate(offset);
                    }
                }
                let whole = |layer: &&ObjectLayer| {
                    layer.range.is_none() && layer.modifier.is_none() && layer.negative.is_none()
                };
                for layer in layers.iter().filter(whole) {
                    let object = own.get_or_insert_with(|| settings.clone());
                    apply_object_toml(object, &layer.text).map_err(|e| layer.name.apply(e))?;
                }
                let object = own.as_ref().unwrap_or(settings);
                for layer in layers {
                    if let Some(volume) = &layer.negative {
                        negatives.push(volume.clone());
                        continue;
                    }
                    if let Some(volume) = &layer.modifier {
                        let mut modifier = Modifier::new(volume.clone());
                        apply_modifier_toml(&mut modifier, object, &layer.text)
                            .map_err(|e| layer.name.apply(e))?;
                        modifiers.push(modifier);
                        continue;
                    }
                    let Some((from, to)) = layer.range else {
                        continue;
                    };
                    let at = match ranges.iter().position(|r| r.from == from && r.to == to) {
                        Some(at) => at,
                        None => {
                            ranges.push(HeightRange::new(from, to));
                            ranges.len() - 1
                        }
                    };
                    apply_range_toml(&mut ranges[at], object, &layer.text)
                        .map_err(|e| layer.name.apply(e))?;
                }
                if ranges.len() > MAX_RANGES {
                    return Err(named(
                        model.name,
                        Diagnostic::error(
                            "settings.too_many_ranges",
                            format!(
                                "an object has {} height ranges; at most {MAX_RANGES} are allowed",
                                ranges.len()
                            ),
                        )
                        .with("ranges", ranges.len())
                        .with("max", MAX_RANGES),
                    ));
                }
                if modifiers.len() > MAX_MODIFIERS {
                    return Err(named(
                        model.name,
                        Diagnostic::error(
                            "settings.too_many_modifiers",
                            format!(
                                "an object has {} modifiers; at most {MAX_MODIFIERS} are allowed",
                                modifiers.len()
                            ),
                        )
                        .with("modifiers", modifiers.len())
                        .with("max", MAX_MODIFIERS),
                    ));
                }
                if negatives.len() > MAX_NEGATIVES {
                    return Err(named(
                        model.name,
                        Diagnostic::error(
                            "model.too_many_negatives",
                            format!(
                                "an object has {} negative volumes; at most {MAX_NEGATIVES} are allowed",
                                negatives.len()
                            ),
                        )
                        .with("negatives", negatives.len())
                        .with("max", MAX_NEGATIVES),
                    ));
                }
                too_many_support_volumes(volumes.len()).map_err(|e| named(model.name, e))?;
                objects.meshes.push(mesh);
                objects.settings.push(own);
                objects.ranges.push(ranges);
                objects.modifiers.push(modifiers);
                objects.negatives.push(negatives);
                objects.support_volumes.push(volumes);
                objects.model.push(index);
            }
        }
        Ok(objects)
    }

    /// Adds the support blockers and enforcers `volumes[i]`, in the
    /// coordinates of model file `i`, to every object of that file, after
    /// those of the project. Fails if an object ends up with more than
    /// [`MAX_SUPPORT_VOLUMES`] (`settings.too_many_support_volumes`).
    pub fn add_support_volumes(
        &mut self,
        volumes: &[Vec<SupportVolume>],
    ) -> Result<(), Diagnostic> {
        for (own, &file) in self.support_volumes.iter_mut().zip(&self.model) {
            if let Some(added) = volumes.get(file) {
                too_many_support_volumes(own.len() + added.len())?;
                own.extend(added.iter().cloned());
            }
        }
        Ok(())
    }

    /// Puts the objects on the bed: as the files place them, centred (one
    /// model file, `files` < 2) or arranged side by side (several). The
    /// objects of one model file keep their places relative to each other;
    /// modifiers, negative volumes, support blockers and enforcers move
    /// with their objects. Returns how
    /// [`crate::generate_plate`] is to take them.
    pub fn place(&mut self, files: usize, placing: Placing, settings: &Settings) -> Placement {
        if placing.keep_positions {
            return Placement::AsGiven;
        }
        if files < 2 {
            return Placement::Centre;
        }
        let meshes = &mut self.meshes;
        let (modifiers, negatives) = (&mut self.modifiers, &mut self.negatives);
        let volumes = &mut self.support_volumes;
        if meshes.len() == files {
            let spots = crate::plate::arrangement(meshes, settings, placing.gap);
            for (object, (mesh, spot)) in meshes.iter_mut().zip(spots).enumerate() {
                if let Some(spot) = spot {
                    spot.apply(mesh);
                    move_parts(modifiers, negatives, object, |volume| spot.apply(volume));
                    move_support_volumes(volumes, object, |volume| spot.apply(volume));
                }
            }
            return Placement::AsGiven;
        }
        if crate::arranges_outlines(settings) {
            // The outline of every file's objects together, arranged as one
            // and turned together.
            let spots = if settings.arrange_nonconvex {
                let mut shapes: Vec<slicer_core::Shapes> = vec![Vec::new(); files];
                for (mesh, &file) in meshes.iter().zip(&self.model) {
                    if let Some(slot) = shapes.get_mut(file) {
                        slot.extend(crate::top_view(mesh));
                    }
                }
                crate::arrange_footprints(&shapes, settings, placing.gap)
            } else {
                let mut points: Vec<Vec<[f64; 2]>> = vec![Vec::new(); files];
                for (mesh, &file) in meshes.iter().zip(&self.model) {
                    if let Some(slot) = points.get_mut(file) {
                        slot.extend(crate::footprint(mesh));
                    }
                }
                crate::arrange_outlines(&points, settings, placing.gap)
            };
            for (object, (mesh, &file)) in meshes.iter_mut().zip(&self.model).enumerate() {
                if let Some(spot) = spots.get(file) {
                    spot.apply(mesh);
                    move_parts(modifiers, negatives, object, |volume| spot.apply(volume));
                    move_support_volumes(volumes, object, |volume| spot.apply(volume));
                }
            }
            return Placement::AsGiven;
        }
        // The bounds of every file's objects together, arranged as one.
        let mut bounds: Vec<Option<([f64; 3], [f64; 3])>> = vec![None; files];
        for (mesh, &file) in meshes.iter().zip(&self.model) {
            let Some(slot) = bounds.get_mut(file) else {
                continue;
            };
            if let Some((lo, hi)) = mesh.bounds() {
                *slot = Some(match *slot {
                    Some((a, b)) => (
                        [0, 1, 2].map(|i| a[i].min(lo[i])),
                        [0, 1, 2].map(|i| b[i].max(hi[i])),
                    ),
                    None => (lo, hi),
                });
            }
        }
        let sizes: Vec<[f64; 2]> = bounds
            .iter()
            .map(|b| b.map_or([0.0, 0.0], |(lo, hi)| [hi[0] - lo[0], hi[1] - lo[1]]))
            .collect();
        let corners = crate::arrange(&sizes, settings, placing.gap);
        for (object, (mesh, &file)) in meshes.iter_mut().zip(&self.model).enumerate() {
            if let (Some(Some((lo, _))), Some(corner)) = (bounds.get(file), corners.get(file)) {
                let shift = [corner[0] - lo[0], corner[1] - lo[1], 0.0];
                mesh.translate(shift);
                move_parts(modifiers, negatives, object, |volume| {
                    volume.translate(shift);
                });
                move_support_volumes(volumes, object, |volume| volume.translate(shift));
            }
        }
        Placement::AsGiven
    }
}

/// Takes the colours of the materials of a 3MF file as the filament
/// colours of `settings` and of the objects with settings of their own,
/// where those have none: `found` are the warnings [`Objects::read`] gave,
/// whose first `model.materials` names the colours in the order of the
/// extruders. Up to the first material without a colour, and at most
/// `extruder_count` of them with more than one extruder; fewer than two
/// change nothing, as a single material changes no extruder. Returns
/// whether the colours were taken.
pub fn material_colours(
    settings: &mut Settings,
    objects: &mut Objects,
    found: &[Diagnostic],
) -> bool {
    if !settings.filament_colours.trim().is_empty() {
        return false;
    }
    let Some(list) = (found.iter())
        .find(|warning| warning.code == "model.materials")
        .and_then(|warning| warning.context.get("colours"))
    else {
        return false;
    };
    let limit = match settings.extruder_count {
        0 | 1 => usize::MAX,
        count => count as usize,
    };
    let colours: Vec<&str> = (list.split_whitespace())
        .take_while(|colour| *colour != "-")
        .take(limit)
        .collect();
    let text = colours.join(",");
    if colours.len() < 2 || settings.set("filament_colours", &text).is_err() {
        return false;
    }
    for own in objects.settings.iter_mut().flatten() {
        if own.filament_colours.trim().is_empty() {
            own.filament_colours.clone_from(&text);
        }
    }
    true
}

/// Moves the modifiers and negative volumes of object `object` among
/// `modifiers` and `negatives` with `apply`, as the object was moved.
fn move_parts(
    modifiers: &mut [Vec<Modifier>],
    negatives: &mut [Vec<Mesh>],
    object: usize,
    apply: impl Fn(&mut Mesh),
) {
    for modifier in modifiers.get_mut(object).into_iter().flatten() {
        apply(&mut modifier.mesh);
    }
    for volume in negatives.get_mut(object).into_iter().flatten() {
        apply(volume);
    }
}

/// Where Bambu Studio puts the plate with `index` (from 0) of `count` plates
/// in its grid, in millimetres: one bed plus a fifth of a gap per step, the
/// columns filled first and as many as the square root of `count`, rounded up.
/// The first plate lies at the origin, the next ones to its right and below.
pub fn plate_origin(index: u32, count: u32, bed: [f64; 2]) -> [f64; 2] {
    let count = count.max(1);
    let root = f64::from(count).sqrt();
    let rounded = root.round();
    let cols = if root > rounded {
        rounded + 1.0
    } else {
        rounded
    }
    .max(1.0) as u32;
    let col = index % cols;
    let row = index / cols;
    [
        f64::from(col) * bed[0] * 1.2,
        -f64::from(row) * bed[1] * 1.2,
    ]
}

/// Where plate `plate` (from 1) of the project `model` lies in the grid of
/// its plates, in millimetres; the origin for the first plate, for a file
/// that is no project with several plates, and for a plate it does not have
/// (reading it names that).
fn plate_grid_origin(model: Model, plate: Option<u32>, settings: &Settings) -> [f64; 2] {
    let Some(number) = plate.filter(|&number| number >= 2) else {
        return [0.0, 0.0];
    };
    if !slicer_formats::looks_like_3mf(model.bytes) {
        return [0.0, 0.0];
    }
    let Ok(plates) = slicer_formats::read_plates(model.bytes) else {
        return [0.0, 0.0];
    };
    let count = plates.iter().map(|info| info.id).max().unwrap_or(0);
    if number > count {
        return [0.0, 0.0];
    }
    plate_origin(
        number - 1,
        count,
        [settings.bed_size_x, settings.bed_size_y],
    )
}

/// Moves the support blockers and enforcers of object `object` among
/// `volumes` with `apply`, as the object was moved.
fn move_support_volumes(
    volumes: &mut [Vec<SupportVolume>],
    object: usize,
    apply: impl Fn(&mut Mesh),
) {
    for volume in volumes.get_mut(object).into_iter().flatten() {
        apply(&mut volume.mesh);
    }
}

/// Fails if an object has more than [`MAX_SUPPORT_VOLUMES`] support
/// blockers and enforcers (`settings.too_many_support_volumes`).
fn too_many_support_volumes(count: usize) -> Result<(), Diagnostic> {
    if count <= MAX_SUPPORT_VOLUMES {
        return Ok(());
    }
    Err(Diagnostic::error(
        "settings.too_many_support_volumes",
        format!(
            "an object has {count} support blockers and enforcers; at most {MAX_SUPPORT_VOLUMES} are allowed"
        ),
    )
    .with("support_volumes", count)
    .with("max", MAX_SUPPORT_VOLUMES))
}

/// What [`read_plate`] does besides reading the models.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Options {
    /// Use the print settings stored in project files of Orca Slicer or
    /// Bambu Studio.
    pub project_settings: bool,
    /// Build plate of a project file with several plates.
    pub plate: Option<u32>,
    /// How the objects are put on the bed.
    pub placing: Placing,
}

/// A plate read by [`read_plate`], ready for
/// [`crate::generate_plate_with_object_settings`].
#[derive(Debug, Clone)]
pub struct Plate {
    /// The settings of the plate.
    pub settings: Settings,
    /// The objects, put on the bed.
    pub objects: Objects,
    /// How the objects are to be taken.
    pub placement: Placement,
}

/// Reads `models` onto one plate. The plate's settings are the defaults,
/// with [`Options::project_settings`] the projects' settings over them
/// ([`project_base`], in the order of the models), and over those what
/// `settings` makes of them (the caller's settings for the plate). Then the
/// objects are read ([`Objects::read`]) with `layers` over the settings of
/// the objects of each model, get the support blockers and enforcers
/// `support_volumes[i]` of model `i` ([`Objects::add_support_volumes`]),
/// take the colours of the materials of a 3MF file as filament colours if
/// the settings have none ([`material_colours`]) and are put on the bed
/// ([`Objects::place`]).
/// Warnings, among them those about stored settings that are left out, go
/// to `warnings`.
///
/// A project file of this program as the only model is read with
/// [`read_project_plate`] instead (see [`check_project`]).
pub fn read_plate(
    models: &[Model],
    options: Options,
    settings: impl FnOnce(Settings) -> Result<Settings, Diagnostic>,
    layers: &[Vec<ObjectLayer>],
    support_volumes: &[Vec<SupportVolume>],
    warnings: &mut Diagnostics,
) -> Result<Plate, Diagnostic> {
    let own = layers.iter().any(|l| !l.is_empty()) || support_volumes.iter().any(|v| !v.is_empty());
    let bytes: Vec<&[u8]> = models.iter().map(|model| model.bytes).collect();
    if let (true, [model]) = (check_project(&bytes, own)?, models) {
        return read_project_plate(*model, options.plate, settings, warnings);
    }
    let mut base = Settings::default();
    let mut stored = Vec::new();
    if options.project_settings {
        for model in models {
            stored.push(project_base(*model, options.plate, &mut base, warnings)?);
        }
    }
    let mut settings = settings(base)?;
    let before = warnings.as_slice().len();
    let mut objects = Objects::read(models, &stored, &settings, layers, options.plate, warnings)?;
    material_colours(&mut settings, &mut objects, &warnings.as_slice()[before..]);
    objects.add_support_volumes(support_volumes)?;
    let placement = objects.place(models.len(), options.placing, &settings);
    Ok(Plate {
        settings,
        objects,
        placement,
    })
}

/// Whether `models` are one project file of this program (see
/// [`crate::project`]), which is sliced as the app slices it. Fails if a
/// project file comes with other model files (`project.with_models`) or,
/// when `own` says that settings, height ranges or volumes were given for
/// single objects, with those (`project.with_object_settings`): a project
/// stores them itself. Other model files, also other 3MF files, are not
/// projects.
pub fn check_project(models: &[&[u8]], own: bool) -> Result<bool, Diagnostic> {
    if !models.iter().any(|bytes| crate::project::is_project(bytes)) {
        return Ok(false);
    }
    if models.len() > 1 {
        return Err(Diagnostic::error(
            "project.with_models",
            "a project file of Spaghetti Slicer is sliced alone; give it without other model files",
        ));
    }
    if own {
        return Err(Diagnostic::error(
            "project.with_object_settings",
            "a project file of Spaghetti Slicer stores the settings, height ranges and volumes of its objects; they cannot be given for it",
        ));
    }
    Ok(true)
}

/// Reads plate `plate` (from 1; the first without) of a project file of
/// this program, as the app slices it: the project's models where it
/// placed them, its settings with what `settings` makes of them (the
/// caller's settings for the plate) and the settings, height ranges,
/// modifiers, negative volumes and support volumes of its objects. Fails
/// for a plate the project does not have (`model.unknown_plate`) or one
/// without models (`project.empty_plate`); what could not be taken over
/// from the file goes to `warnings`.
pub fn read_project_plate(
    model: Model,
    plate: Option<u32>,
    settings: impl FnOnce(Settings) -> Result<Settings, Diagnostic>,
    warnings: &mut Diagnostics,
) -> Result<Plate, Diagnostic> {
    let name = model.name;
    let (project, found) = crate::project::read_project(model.bytes).map_err(|e| named(name, e))?;
    for warning in found.as_slice() {
        warnings.push(named(name, warning.clone()));
    }
    let count = project.plates.len();
    let index = match plate {
        None => 0,
        Some(number) => (number as usize)
            .checked_sub(1)
            .filter(|&index| index < count)
            .ok_or_else(|| {
                let available = (1..=count).filter_map(|n| u32::try_from(n).ok()).collect();
                named(
                    name,
                    slicer_formats::ThreeMfError::UnknownPlate {
                        plate: number,
                        available,
                    }
                    .diagnostic(),
                )
            })?,
    };
    if project.plates.get(index).is_none_or(Vec::is_empty) {
        return Err(named(
            name,
            Diagnostic::error(
                "project.empty_plate",
                format!("plate {} of the project has no models", index + 1),
            )
            .with("plate", index + 1),
        ));
    }
    let mut base = project.settings.settings().map_err(|e| named(name, e))?;
    if let Some(plate) = project.plate_properties.get(index) {
        plate.apply(&mut base);
    }
    let settings = settings(base)?;
    let (meshes, own) = project
        .plate_input(index, &settings)
        .map_err(|e| named(name, e))?;
    let objects = Objects {
        model: vec![0; meshes.len()],
        meshes,
        settings: own.object_settings,
        ranges: own.ranges,
        modifiers: own.modifiers,
        negatives: own.negatives,
        support_volumes: own.support_volumes,
    };
    Ok(Plate {
        settings,
        objects,
        placement: Placement::AsGiven,
    })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    /// A project file of Orca Slicer reduced to what is read: two cubes,
    /// the project's settings and settings of object 2 of its own.
    fn project() -> Vec<u8> {
        let settings = "<config><object id=\"2\"><metadata key=\"name\" value=\"Right\"/><metadata key=\"sparse_infill_density\" value=\"60%\"/><metadata key=\"skirt_loops\" value=\"3\"/></object></config>";
        project_with(settings)
    }

    /// The project of [`project`] with `settings` as its
    /// `Metadata/model_settings.config`.
    fn project_with(settings: &str) -> Vec<u8> {
        let cube = Mesh::cuboid(20.0, 20.0, 6.0);
        let vertices: String = cube
            .vertices
            .iter()
            .map(|[x, y, z]| format!("<vertex x=\"{x}\" y=\"{y}\" z=\"{z}\"/>"))
            .collect();
        let triangles: String = cube
            .triangles
            .iter()
            .map(|[a, b, c]| format!("<triangle v1=\"{a}\" v2=\"{b}\" v3=\"{c}\"/>"))
            .collect();
        let mesh = format!(
            "<mesh><vertices>{vertices}</vertices><triangles>{triangles}</triangles></mesh>"
        );
        let model = format!(
            "<?xml version=\"1.0\"?><model unit=\"millimeter\" xmlns=\"http://schemas.microsoft.com/3dmanufacturing/core/2015/02\"><resources><object id=\"1\" type=\"model\">{mesh}</object><object id=\"2\" type=\"model\">{mesh}</object></resources><build><item objectid=\"1\" transform=\"1 0 0 0 1 0 0 0 1 80 100 0\"/><item objectid=\"2\" transform=\"1 0 0 0 1 0 0 0 1 140 100 0\"/></build></model>"
        );
        let config = r#"{ "layer_height": "0.25", "wall_loops": "3", "made_up_setting": "7" }"#;
        slicer_formats::write_package(&[
            ("3D/3dmodel.model", &model),
            ("Metadata/project_settings.config", config),
            ("Metadata/model_settings.config", settings),
        ])
        .unwrap()
    }

    #[test]
    fn overlapping_build_items_of_a_3mf_are_reported() {
        let cube = Mesh::cuboid(20.0, 20.0, 6.0);
        let moved = |dx: f64, dz: f64| {
            let mut mesh = cube.clone();
            mesh.translate([dx, 0.0, dz]);
            mesh
        };
        // Side by side, touching, or stacked: nothing in common.
        assert_eq!(
            overlapping_items(&[moved(0.0, 0.0), moved(30.0, 0.0)]),
            None
        );
        assert_eq!(
            overlapping_items(&[moved(0.0, 0.0), moved(20.0, 0.0)]),
            None
        );
        assert_eq!(overlapping_items(&[moved(0.0, 0.0), moved(0.0, 6.0)]), None);
        // Half inside one another.
        let items = [moved(0.0, 0.0), moved(50.0, 0.0), moved(10.0, 0.0)];
        assert_eq!(overlapping_items(&items), Some((1, 3)));
    }

    #[test]
    fn settings_are_layered_in_order() {
        let bytes = project();
        let name = Name::new("a.3mf", "path", "a.3mf");
        let models = [Model {
            bytes: &bytes,
            name: Some(&name),
        }];
        let options = Options {
            project_settings: true,
            ..Options::default()
        };
        let layers = vec![vec![ObjectLayer {
            text: "wall_loops = 5".into(),
            name: Name::new("one.toml", "path", "one.toml"),
            range: None,
            modifier: None,
            negative: None,
        }]];
        let mut warnings = Diagnostics::new();
        let plate = read_plate(
            &models,
            options,
            |mut base| {
                // The caller's settings go over the project's.
                assert_eq!(base.layer_height, 0.25);
                base.set("wall_loops", "4").unwrap();
                Ok(base)
            },
            &layers,
            &[],
            &mut warnings,
        )
        .unwrap();
        assert_eq!(plate.settings.layer_height, 0.25);
        assert_eq!(plate.settings.wall_loops, 4);
        // Split into its two objects, which keep their places on the bed.
        assert_eq!(plate.objects.meshes.len(), 2);
        assert_eq!(plate.objects.model, [0, 0]);
        assert_eq!(plate.placement, Placement::Centre);
        // Object 2 has the project's infill over the plate's, the layer
        // over both; object 1 only the layer.
        let [first, second] = [0, 1].map(|i| plate.objects.settings[i].clone().unwrap());
        assert_eq!((first.wall_loops, second.wall_loops), (5, 5));
        assert_eq!(second.infill_density, 60.0);
        assert_eq!(first.infill_density, plate.settings.infill_density);
        assert_eq!(
            warnings.codes(),
            [
                "project.settings_skipped",
                "project.object_settings_skipped"
            ]
        );
        let skipped = &warnings.as_slice()[1];
        assert_eq!(skipped.context["path"], "a.3mf");
        assert!(skipped.message.starts_with("a.3mf: object 'Right' (id 2)"));

        // Without the option nothing of the project counts.
        let mut warnings = Diagnostics::new();
        let plate = read_plate(&models, Options::default(), Ok, &[], &[], &mut warnings).unwrap();
        assert_eq!(plate.settings, Settings::default());
        assert_eq!(plate.objects.meshes.len(), 1);
        assert!(warnings.is_empty());
    }

    #[test]
    fn height_ranges_come_from_the_project_and_the_caller() {
        let settings = concat!(
            "<config><object id=\"1\"><metadata key=\"name\" value=\"Left\"/>",
            "<layer_config_ranges>",
            "<range min_z=\"2\" max_z=\"4\"><metadata key=\"sparse_infill_density\" value=\"100%\"/>",
            "<metadata key=\"layer_height\" value=\"0.1\"/>",
            "<metadata key=\"travel_speed\" value=\"300\"/></range>",
            "<range min_z=\"5\" max_z=\"1\"><metadata key=\"wall_loops\" value=\"4\"/></range>",
            "</layer_config_ranges></object></config>"
        );
        let bytes = project_with(settings);
        let name = Name::new("a.3mf", "path", "a.3mf");
        let models = [Model {
            bytes: &bytes,
            name: Some(&name),
        }];
        let options = Options {
            project_settings: true,
            ..Options::default()
        };
        let layer = |text: &str, range| ObjectLayer {
            text: text.into(),
            name: Name::new("r.toml", "path", "r.toml"),
            range,
            modifier: None,
            negative: None,
        };
        let layers = vec![vec![
            layer("wall_loops = 4", Some((2.0, 4.0))),
            layer("top_layers = 2", Some((4.0, 6.0))),
            layer("infill_density = 30.0", None),
        ]];
        let mut warnings = Diagnostics::new();
        let plate = read_plate(&models, options, Ok, &layers, &[], &mut warnings).unwrap();
        // The ranges alone split the project into its objects.
        let objects = &plate.objects;
        assert_eq!(objects.meshes.len(), 2);
        let first = &objects.ranges[0];
        assert_eq!(first.len(), 2);
        assert_eq!((first[0].from, first[0].to), (2.0, 4.0));
        let low = crate::range_settings(objects.settings[0].as_ref().unwrap(), &first[0]);
        assert_eq!((low.infill_density, low.wall_loops), (100.0, 4));
        assert_eq!(low.layer_height, 0.1);
        // The caller's ranges go to every object of the model.
        assert_eq!(objects.ranges[1].len(), 2);
        assert_eq!(
            objects.ranges[1][0].values,
            [("wall_loops".into(), "4".into())]
        );
        assert_eq!(
            objects.ranges[1][1].values,
            [("top_layers".into(), "2".into())]
        );
        assert_eq!(objects.settings[1].as_ref().unwrap().infill_density, 30.0);
        assert_eq!(
            warnings.codes(),
            [
                "project.settings_skipped",
                "project.range_invalid",
                "project.range_settings_skipped"
            ]
        );
        assert_eq!(warnings.as_slice()[2].context["keys"], "travel_speed");

        // Settings that a range cannot have fail, naming their file.
        let layers = vec![vec![layer("travel_speed = 300.0", Some((1.0, 2.0)))]];
        let error =
            read_plate(&models, options, Ok, &layers, &[], &mut Diagnostics::new()).unwrap_err();
        assert_eq!(error.code, "settings.not_per_range");
        assert!(error.message.starts_with("r.toml: "));
        assert_eq!(parse_height_range(" 2.5-7.25 "), Some((2.5, 7.25)));
        for text in ["", "5", "5-5", "6-5", "-1-5", "a-b", "inf-5"] {
            assert_eq!(parse_height_range(text), None, "{text}");
        }
    }

    #[test]
    fn errors_name_the_model() {
        let name = Name::new("model 2", "model", 2);
        let models = [Model {
            bytes: b"not a model",
            name: Some(&name),
        }];
        let options = Options {
            project_settings: true,
            ..Options::default()
        };
        let error =
            read_plate(&models, options, Ok, &[], &[], &mut Diagnostics::new()).unwrap_err();
        assert_eq!(error.code, "model.unrecognized");
        assert!(error.message.starts_with("model 2: "));
        assert_eq!(error.context["model"], "2");
    }

    /// The mesh of `cube` as 3MF elements.
    fn mesh_xml(cube: &Mesh) -> String {
        let vertices: String = cube
            .vertices
            .iter()
            .map(|[x, y, z]| format!("<vertex x=\"{x}\" y=\"{y}\" z=\"{z}\"/>"))
            .collect();
        let triangles: String = cube
            .triangles
            .iter()
            .map(|[a, b, c]| format!("<triangle v1=\"{a}\" v2=\"{b}\" v3=\"{c}\"/>"))
            .collect();
        format!("<mesh><vertices>{vertices}</vertices><triangles>{triangles}</triangles></mesh>")
    }

    /// A project file of Orca Slicer reduced to what is read: a 20 mm
    /// cube (object 3) of a body and a modifier with 100 % infill, 5 mm
    /// inside it, placed at 80, 100.
    fn project_with_modifier() -> Vec<u8> {
        let body = mesh_xml(&Mesh::cuboid(20.0, 20.0, 20.0));
        let inside = mesh_xml(&Mesh::cuboid(10.0, 10.0, 10.0));
        let model = format!(
            "<?xml version=\"1.0\"?><model unit=\"millimeter\" xmlns=\"http://schemas.microsoft.com/3dmanufacturing/core/2015/02\"><resources><object id=\"1\" type=\"model\">{body}</object><object id=\"2\" type=\"model\">{inside}</object><object id=\"3\" type=\"model\"><components><component objectid=\"1\"/><component objectid=\"2\" transform=\"1 0 0 0 1 0 0 0 1 5 5 5\"/></components></object></resources><build><item objectid=\"3\" transform=\"1 0 0 0 1 0 0 0 1 80 100 0\"/></build></model>"
        );
        let settings = concat!(
            "<config><object id=\"3\"><metadata key=\"name\" value=\"Box\"/>",
            "<part id=\"1\" subtype=\"normal_part\"/>",
            "<part id=\"2\" subtype=\"modifier_part\"><metadata key=\"name\" value=\"Core\"/>",
            "<metadata key=\"sparse_infill_density\" value=\"100%\"/>",
            "<metadata key=\"outer_wall_speed\" value=\"40\"/></part>",
            "</object></config>"
        );
        slicer_formats::write_package(&[
            ("3D/3dmodel.model", &model),
            ("Metadata/project_settings.config", "{}"),
            ("Metadata/model_settings.config", settings),
        ])
        .unwrap()
    }

    /// The project of [`project_with_modifier`] whose modifier also names
    /// extruder 2.
    fn project_with_coloured_modifier() -> Vec<u8> {
        let body = mesh_xml(&Mesh::cuboid(20.0, 20.0, 20.0));
        let inside = mesh_xml(&Mesh::cuboid(10.0, 10.0, 10.0));
        let model = format!(
            "<?xml version=\"1.0\"?><model unit=\"millimeter\" xmlns=\"http://schemas.microsoft.com/3dmanufacturing/core/2015/02\"><resources><object id=\"1\" type=\"model\">{body}</object><object id=\"2\" type=\"model\">{inside}</object><object id=\"3\" type=\"model\"><components><component objectid=\"1\"/><component objectid=\"2\" transform=\"1 0 0 0 1 0 0 0 1 5 5 5\"/></components></object></resources><build><item objectid=\"3\" transform=\"1 0 0 0 1 0 0 0 1 80 100 0\"/></build></model>"
        );
        let settings = concat!(
            "<config><object id=\"3\"><metadata key=\"name\" value=\"Box\"/>",
            "<metadata key=\"extruder\" value=\"1\"/>",
            "<part id=\"1\" subtype=\"normal_part\"/>",
            "<part id=\"2\" subtype=\"modifier_part\"><metadata key=\"name\" value=\"Core\"/>",
            "<metadata key=\"extruder\" value=\"2\"/>",
            "<metadata key=\"sparse_infill_density\" value=\"100%\"/></part>",
            "</object></config>"
        );
        slicer_formats::write_package(&[
            ("3D/3dmodel.model", &model),
            ("Metadata/project_settings.config", "{}"),
            ("Metadata/model_settings.config", settings),
        ])
        .unwrap()
    }

    #[test]
    fn modifiers_keep_their_extruder_with_or_without_the_settings() {
        let bytes = project_with_coloured_modifier();
        let models = [Model {
            bytes: &bytes,
            name: None,
        }];
        let extruder = (crate::MODIFIER_EXTRUDER.to_string(), "2".to_string());
        // Without the project's settings the modifier keeps only its
        // extruder, and is not reported as left out.
        let mut warnings = Diagnostics::new();
        let plate = read_plate(&models, Options::default(), Ok, &[], &[], &mut warnings).unwrap();
        assert!(warnings.is_empty(), "{:?}", warnings.codes());
        let [modifier] = plate.objects.modifiers[0].as_slice() else {
            panic!("one modifier expected");
        };
        assert_eq!(modifier.values, std::slice::from_ref(&extruder));
        assert_eq!(modifier.extruder(), Some(1));
        let (lo, hi) = modifier.mesh.bounds().unwrap();
        assert_eq!((lo, hi), ([85.0, 105.0, 5.0], [95.0, 115.0, 15.0]));
        // With them it has its settings too.
        let options = Options {
            project_settings: true,
            ..Options::default()
        };
        let plate = read_plate(&models, options, Ok, &[], &[], &mut warnings).unwrap();
        let [modifier] = plate.objects.modifiers[0].as_slice() else {
            panic!("one modifier expected");
        };
        assert_eq!(modifier.values.last(), Some(&extruder));
        assert!(modifier.values.len() > 1);
        assert_eq!(modifier.extruder(), Some(1));
    }

    /// A 3MF file with a white and a black cube (base materials).
    fn two_materials() -> Vec<u8> {
        let mut beside = Mesh::cuboid(10.0, 10.0, 10.0);
        beside.translate([20.0, 0.0, 0.0]);
        let model = format!(
            "<?xml version=\"1.0\"?><model unit=\"millimeter\" xmlns=\"http://schemas.microsoft.com/3dmanufacturing/core/2015/02\"><resources><basematerials id=\"1\"><base name=\"White\" displaycolor=\"#FFFFFF\"/><base name=\"Black\" displaycolor=\"#000000\"/></basematerials><object id=\"2\" type=\"model\" pid=\"1\" pindex=\"0\">{}</object><object id=\"3\" type=\"model\" pid=\"1\" pindex=\"1\">{}</object></resources><build><item objectid=\"2\"/><item objectid=\"3\"/></build></model>",
            mesh_xml(&Mesh::cuboid(10.0, 10.0, 10.0)),
            mesh_xml(&beside)
        );
        slicer_formats::write_package(&[("3D/3dmodel.model", &model)]).unwrap()
    }

    #[test]
    fn material_colours_become_filament_colours() {
        let bytes = two_materials();
        let models = [Model {
            bytes: &bytes,
            name: None,
        }];
        let read = |settings: &str| {
            let text = settings.to_string();
            let mut warnings = Diagnostics::new();
            let plate = read_plate(
                &models,
                Options::default(),
                |mut base: Settings| {
                    base.apply_toml(&text).map_err(|e| e.diagnostic())?;
                    Ok(base)
                },
                &[],
                &[],
                &mut warnings,
            )
            .unwrap();
            assert_eq!(warnings.codes(), ["model.materials"]);
            let mesh = &plate.objects.meshes[0];
            (
                plate.settings.filament_colours,
                mesh.extruder(0),
                mesh.extruder(12),
            )
        };
        // Without filament colours the materials bring theirs, in the order
        // of their extruders.
        assert_eq!(read(""), ("#FFFFFF,#000000".to_string(), 0, 1));
        // Given ones stay, and the materials take the nearest of them.
        assert_eq!(
            read("filament_colours = \"#000000,#F0F0F0\""),
            ("#000000,#F0F0F0".to_string(), 1, 0)
        );
    }

    #[test]
    fn modifiers_come_from_the_project_and_the_caller() {
        let bytes = project_with_modifier();
        let models = [Model {
            bytes: &bytes,
            name: None,
        }];
        let options = Options {
            project_settings: true,
            ..Options::default()
        };
        let mut volume = Mesh::cuboid(4.0, 4.0, 4.0);
        volume.translate([82.0, 102.0, 2.0]);
        let layers = vec![vec![ObjectLayer {
            text: "infill_pattern = \"gyroid\"".into(),
            name: Name::new("m.toml", "path", "m.toml"),
            range: None,
            modifier: Some(volume.clone()),
            negative: None,
        }]];
        let mut warnings = Diagnostics::new();
        let plate = read_plate(&models, options, Ok, &layers, &[], &mut warnings).unwrap();
        let objects = &plate.objects;
        // The modifier alone splits the project into its object; it is not
        // printed.
        assert_eq!(objects.meshes.len(), 1);
        assert_eq!(objects.meshes[0].triangles.len(), 12);
        assert_eq!(objects.settings[0], None);
        let [stored, given] = objects.modifiers[0].as_slice() else {
            panic!("two modifiers expected");
        };
        assert_eq!(stored.mesh.bounds().unwrap().0, [85.0, 105.0, 5.0]);
        assert_eq!(
            stored.values,
            [("infill_density".to_string(), "100".to_string())]
        );
        assert_eq!(given.mesh, volume);
        assert_eq!(
            crate::modifier_settings(&plate.settings, given).infill_pattern,
            slicer_profiles::InfillPattern::Gyroid
        );
        assert_eq!(warnings.codes(), ["project.modifier_settings_skipped"]);
        assert_eq!(warnings.as_slice()[0].context["keys"], "outer_wall_speed");

        // Without the project's settings the modifier is not printed
        // either.
        let mut warnings = Diagnostics::new();
        let plate = read_plate(&models, Options::default(), Ok, &[], &[], &mut warnings).unwrap();
        assert_eq!(plate.objects.meshes[0].triangles.len(), 12);
        assert!(plate.objects.modifiers[0].is_empty());
        assert_eq!(warnings.codes(), ["model.modifiers_not_printed"]);

        // Arranged with another model, the modifiers move with their
        // object.
        let other = slicer_formats::write_3mf(&Mesh::cuboid(10.0, 10.0, 10.0)).unwrap();
        let both = [
            models[0],
            Model {
                bytes: &other,
                name: None,
            },
        ];
        let plate = read_plate(&both, options, Ok, &layers, &[], &mut Diagnostics::new()).unwrap();
        assert_eq!(plate.placement, Placement::AsGiven);
        let corner = plate.objects.meshes[0].bounds().unwrap().0;
        assert_ne!(corner, [80.0, 100.0, 0.0]);
        let inside = plate.objects.modifiers[0][0].mesh.bounds().unwrap().0;
        assert_eq!([0, 1, 2].map(|a| inside[a] - corner[a]), [5.0, 5.0, 5.0]);

        // Settings a modifier cannot have fail, naming their file.
        let layers = vec![vec![ObjectLayer {
            text: "fan_speed = 30.0".into(),
            name: Name::new("m.toml", "path", "m.toml"),
            range: None,
            modifier: Some(volume),
            negative: None,
        }]];
        let error =
            read_plate(&models, options, Ok, &layers, &[], &mut Diagnostics::new()).unwrap_err();
        assert_eq!(error.code, "settings.not_per_modifier");
        assert!(error.message.starts_with("m.toml: "));
    }

    /// A project file of Orca Slicer reduced to what is read: a 20 mm
    /// cube (object 4) of a body, a negative part (a 10 mm square column
    /// through it, 5 mm in from its sides) and a modifier, placed at 80,
    /// 100.
    fn project_with_negative() -> Vec<u8> {
        let body = mesh_xml(&Mesh::cuboid(20.0, 20.0, 20.0));
        let column = mesh_xml(&Mesh::cuboid(10.0, 10.0, 22.0));
        let inside = mesh_xml(&Mesh::cuboid(4.0, 4.0, 4.0));
        let model = format!(
            "<?xml version=\"1.0\"?><model unit=\"millimeter\" xmlns=\"http://schemas.microsoft.com/3dmanufacturing/core/2015/02\"><resources><object id=\"1\" type=\"model\">{body}</object><object id=\"2\" type=\"model\">{column}</object><object id=\"3\" type=\"model\">{inside}</object><object id=\"4\" type=\"model\"><components><component objectid=\"1\"/><component objectid=\"2\" transform=\"1 0 0 0 1 0 0 0 1 5 5 -1\"/><component objectid=\"3\"/></components></object></resources><build><item objectid=\"4\" transform=\"1 0 0 0 1 0 0 0 1 80 100 0\"/></build></model>"
        );
        let settings = concat!(
            "<config><object id=\"4\"><metadata key=\"name\" value=\"Box\"/>",
            "<part id=\"1\" subtype=\"normal_part\"/>",
            "<part id=\"2\" subtype=\"negative_part\"/>",
            "<part id=\"3\" subtype=\"modifier_part\"><metadata key=\"sparse_infill_density\" value=\"100%\"/></part>",
            "</object></config>"
        );
        slicer_formats::write_package(&[
            ("3D/3dmodel.model", &model),
            ("Metadata/project_settings.config", "{}"),
            ("Metadata/model_settings.config", settings),
        ])
        .unwrap()
    }

    #[test]
    fn negative_volumes_come_from_the_project_and_the_caller() {
        let bytes = project_with_negative();
        let models = [Model {
            bytes: &bytes,
            name: None,
        }];
        // Without the project's settings the negative part is taken all
        // the same, the modifier is not.
        let mut warnings = Diagnostics::new();
        let plate = read_plate(&models, Options::default(), Ok, &[], &[], &mut warnings).unwrap();
        let objects = &plate.objects;
        assert_eq!(objects.meshes.len(), 1);
        assert_eq!(objects.meshes[0].triangles.len(), 12);
        let [stored] = objects.negatives[0].as_slice() else {
            panic!("one negative volume expected");
        };
        assert_eq!(stored.bounds().unwrap().0, [85.0, 105.0, -1.0]);
        assert!(objects.modifiers[0].is_empty());
        assert_eq!(warnings.codes(), ["model.modifiers_not_printed"]);

        // With them, both; the caller's negative volumes follow.
        let options = Options {
            project_settings: true,
            ..Options::default()
        };
        let mut volume = Mesh::cuboid(2.0, 2.0, 30.0);
        volume.translate([81.0, 101.0, -5.0]);
        let layers = vec![vec![ObjectLayer {
            text: String::new(),
            name: Name::new("n.stl", "path", "n.stl"),
            range: None,
            modifier: None,
            negative: Some(volume.clone()),
        }]];
        let mut warnings = Diagnostics::new();
        let plate = read_plate(&models, options, Ok, &layers, &[], &mut warnings).unwrap();
        assert_eq!(plate.objects.modifiers[0].len(), 1);
        assert_eq!(plate.objects.negatives[0].len(), 2);
        assert_eq!(plate.objects.negatives[0][1], volume);
        assert_eq!(plate.objects.settings[0], None);
        assert!(!warnings.codes().contains(&"model.parts_ignored"));

        // Arranged with another model, the negative volumes move with
        // their object.
        let other = slicer_formats::write_3mf(&Mesh::cuboid(10.0, 10.0, 10.0)).unwrap();
        let both = [
            models[0],
            Model {
                bytes: &other,
                name: None,
            },
        ];
        let plate = read_plate(&both, options, Ok, &layers, &[], &mut Diagnostics::new()).unwrap();
        let corner = plate.objects.meshes[0].bounds().unwrap().0;
        assert_ne!(corner, [80.0, 100.0, 0.0]);
        let inside = plate.objects.negatives[0][0].bounds().unwrap().0;
        assert_eq!([0, 1, 2].map(|a| inside[a] - corner[a]), [5.0, 5.0, -1.0]);
        assert!(plate.objects.negatives[1].is_empty());

        // An object takes at most MAX_NEGATIVES of them.
        let many = vec![layers[0][0].clone(); MAX_NEGATIVES];
        let error =
            read_plate(&models, options, Ok, &[many], &[], &mut Diagnostics::new()).unwrap_err();
        assert_eq!(error.code, "model.too_many_negatives");
    }

    /// A project file reduced to what is read: a 20 mm cube (object 3)
    /// with a support blocker and a support enforcer of 10 mm, 5 mm inside
    /// it, placed at 80, 100, and no settings of its own.
    fn project_with_support_parts() -> Vec<u8> {
        let body = mesh_xml(&Mesh::cuboid(20.0, 20.0, 20.0));
        let inside = mesh_xml(&Mesh::cuboid(10.0, 10.0, 10.0));
        let model = format!(
            "<?xml version=\"1.0\"?><model unit=\"millimeter\" xmlns=\"http://schemas.microsoft.com/3dmanufacturing/core/2015/02\"><resources><object id=\"1\" type=\"model\">{body}</object><object id=\"2\" type=\"model\">{inside}</object><object id=\"4\" type=\"model\">{inside}</object><object id=\"3\" type=\"model\"><components><component objectid=\"1\"/><component objectid=\"2\" transform=\"1 0 0 0 1 0 0 0 1 5 5 5\"/><component objectid=\"4\" transform=\"1 0 0 0 1 0 0 0 1 5 5 15\"/></components></object></resources><build><item objectid=\"3\" transform=\"1 0 0 0 1 0 0 0 1 80 100 0\"/></build></model>"
        );
        let settings = concat!(
            "<config><object id=\"3\"><metadata key=\"name\" value=\"Box\"/>",
            "<part id=\"1\" subtype=\"normal_part\"/>",
            "<part id=\"2\" subtype=\"support_blocker\"/>",
            "<part id=\"4\" subtype=\"support_enforcer\"/>",
            "</object></config>"
        );
        slicer_formats::write_package(&[
            ("3D/3dmodel.model", &model),
            ("Metadata/project_settings.config", "{}"),
            ("Metadata/model_settings.config", settings),
        ])
        .unwrap()
    }

    #[test]
    fn support_volumes_come_from_the_project_and_the_caller() {
        use crate::SupportVolumeKind;

        let bytes = project_with_support_parts();
        let models = [Model {
            bytes: &bytes,
            name: None,
        }];
        let options = Options {
            project_settings: true,
            ..Options::default()
        };
        let mut given = Mesh::cuboid(4.0, 4.0, 4.0);
        given.translate([82.0, 102.0, 2.0]);
        let caller = vec![vec![SupportVolume::blocker(given.clone())]];
        let mut warnings = Diagnostics::new();
        let plate = read_plate(&models, options, Ok, &[], &caller, &mut warnings).unwrap();
        assert!(warnings.is_empty(), "{:?}", warnings.codes());
        let objects = &plate.objects;
        // They split the project into its object and are not printed.
        assert_eq!(objects.meshes.len(), 1);
        assert_eq!(objects.meshes[0].triangles.len(), 12);
        assert_eq!(objects.settings[0], None);
        let kinds: Vec<SupportVolumeKind> = objects.support_volumes[0]
            .iter()
            .map(|volume| volume.kind)
            .collect();
        assert_eq!(
            kinds,
            [
                SupportVolumeKind::Blocker,
                SupportVolumeKind::Enforcer,
                SupportVolumeKind::Blocker
            ]
        );
        let corner = |index: usize| objects.support_volumes[0][index].mesh.bounds().unwrap().0;
        assert_eq!(corner(0), [85.0, 105.0, 5.0]);
        assert_eq!(corner(1), [85.0, 105.0, 15.0]);
        assert_eq!(objects.support_volumes[0][2].mesh, given);

        // Without the project's settings they are left out, and that is
        // said.
        let mut warnings = Diagnostics::new();
        let plate = read_plate(&models, Options::default(), Ok, &[], &[], &mut warnings).unwrap();
        assert!(plate.objects.support_volumes[0].is_empty());
        assert_eq!(warnings.codes(), ["model.support_parts_not_applied"]);

        // Arranged with another model, they move with their object.
        let other = slicer_formats::write_3mf(&Mesh::cuboid(10.0, 10.0, 10.0)).unwrap();
        let both = [
            models[0],
            Model {
                bytes: &other,
                name: None,
            },
        ];
        let plate = read_plate(&both, options, Ok, &[], &caller, &mut Diagnostics::new()).unwrap();
        assert_eq!(plate.placement, Placement::AsGiven);
        let corner = plate.objects.meshes[0].bounds().unwrap().0;
        assert_ne!(corner, [80.0, 100.0, 0.0]);
        for (volume, offset) in plate.objects.support_volumes[0].iter().zip([
            [5.0, 5.0, 5.0],
            [5.0, 5.0, 15.0],
            [2.0, 2.0, 2.0],
        ]) {
            let inside = volume.mesh.bounds().unwrap().0;
            assert_eq!([0, 1, 2].map(|a| inside[a] - corner[a]), offset);
        }
        assert!(plate.objects.support_volumes[1].is_empty());

        // Too many of them fail.
        let many = vec![vec![SupportVolume::enforcer(given); MAX_SUPPORT_VOLUMES]];
        let error =
            read_plate(&models, options, Ok, &[], &many, &mut Diagnostics::new()).unwrap_err();
        assert_eq!(error.code, "settings.too_many_support_volumes");
    }

    #[test]
    fn a_project_of_the_app_is_read_alone() {
        use crate::project::{
            CommonSettings, Project, ProjectItem, ProjectModel, ProjectSettings, write_project,
        };
        let project = Project {
            info: Default::default(),
            settings: ProjectSettings {
                files: Vec::new(),
                common: CommonSettings::from_settings(&Settings::default()),
                edits: std::collections::BTreeMap::new(),
                overrides: "wall_loops = 5".into(),
            },
            models: vec![ProjectModel {
                name: "cube".into(),
                mesh: Mesh::cuboid(10.0, 10.0, 10.0),
            }],
            plates: vec![
                Vec::new(),
                vec![ProjectItem {
                    model: 0,
                    placement: crate::project::Placement {
                        center: [50.0, 60.0],
                        rotation_deg: 0.0,
                        scale: 1.0,
                    },
                    overrides: std::collections::BTreeMap::new(),
                    extruder: None,
                    parts: Vec::new(),
                    ranges: Vec::new(),
                    layer_profile: None,
                    volumes: Vec::new(),
                }],
            ],
            plate_properties: Vec::new(),
        };
        let bytes = write_project(&project, Vec::new()).unwrap();
        let model = Model {
            bytes: &bytes,
            name: None,
        };
        let read = |models: &[Model], plate| {
            read_plate(
                models,
                Options {
                    plate,
                    ..Options::default()
                },
                Ok,
                &[],
                &[],
                &mut Diagnostics::new(),
            )
        };
        // The first plate is empty; the cube is on the second.
        let plate = read(&[model], Some(2)).unwrap();
        assert_eq!(plate.settings.wall_loops, 5);
        assert_eq!(plate.placement, Placement::AsGiven);
        let (lo, hi) = plate.objects.meshes[0].bounds().unwrap();
        assert_eq!([(lo[0] + hi[0]) / 2.0, (lo[1] + hi[1]) / 2.0], [50.0, 60.0]);
        let code = |result: Result<Plate, Diagnostic>| result.unwrap_err().code;
        assert_eq!(code(read(&[model], None)), "project.empty_plate");
        assert_eq!(code(read(&[model], Some(3))), "model.unknown_plate");
        let cube = slicer_formats::write_stl_binary(&Mesh::cuboid(5.0, 5.0, 5.0));
        let other = Model {
            bytes: &cube,
            name: None,
        };
        assert_eq!(code(read(&[other, model], None)), "project.with_models");
    }
}
