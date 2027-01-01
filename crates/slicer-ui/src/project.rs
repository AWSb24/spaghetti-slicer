//! Saving the session as a project file and opening it again.
//!
//! The file format, a 3MF package with the part [`PROJECT_PART`], and
//! reading it into models, placements and settings live in
//! [`slicer_fdm::project`], so that the command line tool and the server
//! slice a project as the window does. Here the plates of the window become
//! a project and back, the picture of the first plate is drawn, and projects
//! of Orca Slicer and Bambu Studio are opened.

use std::collections::BTreeMap;
use std::sync::Arc;

use slicer_core::{Diagnose, Diagnostic, Diagnostics, Mesh};
use slicer_fdm::HeightRange;
use slicer_fdm::load::plate_origin;
use slicer_fdm::project as shared;
use slicer_formats::{
    PlateInfo, SupportPart, parse_3mf_plate_parts, read_layer_profiles, read_object_names,
    read_plates, read_project_settings,
};
use slicer_profiles::{
    Settings, import_orca, import_orca_values, orca_filament_values, orca_plate_values,
    orca_printer_name, orca_sequence_values,
};

use crate::plate::{Item, Model, Placement, Plate, Volume, VolumeKind, load_model};
use crate::settings::CommonSettings;

pub use slicer_fdm::project::{
    PROJECT_PART, PROJECT_VERSION, ProjectInfo, ProjectSettings, is_project,
};

/// An opened project.
#[derive(Debug, Clone)]
pub struct Project {
    /// The plates with their models; nothing is selected. At least one.
    pub plates: Vec<Plate>,
    /// The settings to use.
    pub settings: ProjectSettings,
    /// What the project says about itself; empty for a project of Orca
    /// Slicer or Bambu Studio.
    pub info: ProjectInfo,
}

/// What a file opened in the window holds.
#[derive(Debug, Clone)]
pub enum Opened {
    /// One model, for the plate shown.
    Model(Model),
    /// A project, which replaces the plates and the settings.
    Project {
        /// Its plates and settings.
        project: Project,
        /// Whether this program wrote it; `false` for a project of Orca
        /// Slicer or Bambu Studio.
        own: bool,
        /// The printer preset such a foreign project was saved for (see
        /// [`project_printer`]).
        printer: Option<String>,
    },
}

/// Reads a model or project file, told apart by what is in it. Returns the
/// warnings of the reader along with it.
pub fn open_file(name: &str, bytes: &[u8]) -> Result<(Opened, Diagnostics), Diagnostic> {
    let own = is_project(bytes);
    if !own && !is_orca_project(bytes) {
        let (model, warnings) = load_model(name, bytes)?;
        return Ok((Opened::Model(model), warnings));
    }
    let (project, warnings) = if own {
        load_project(bytes)?
    } else {
        load_orca_project(bytes)?
    };
    let printer = if own { None } else { project_printer(bytes) };
    Ok((
        Opened::Project {
            project,
            own,
            printer,
        },
        warnings,
    ))
}

/// Whether `bytes` are a project of Orca Slicer or Bambu Studio, which
/// stores print settings in the package.
pub fn is_orca_project(bytes: &[u8]) -> bool {
    slicer_formats::looks_like_3mf(bytes)
        && read_project_settings(bytes).is_ok_and(|settings| !settings.is_empty())
}

/// The printer preset a project of Orca Slicer or Bambu Studio was saved
/// for, if this program has it.
pub fn project_printer(bytes: &[u8]) -> Option<String> {
    let stored = read_project_settings(bytes).ok()?;
    let name = orca_printer_name(&stored.config?)?;
    slicer_printers::printer(&name).map(|_| name)
}

/// Writes the plates, the settings and what the project says about itself
/// as a project file. Programs that know no plates see the models of all
/// plates where they lie. `current` are
/// the settings the project is sliced with; its filament colours paint the
/// picture of the first plate.
pub fn save_project(
    plates: &[&Plate],
    settings: &ProjectSettings,
    info: &ProjectInfo,
    current: &Settings,
) -> Result<Vec<u8>, Diagnostic> {
    let mut project = shared::Project {
        settings: settings.clone(),
        info: info.clone(),
        models: Vec::new(),
        plates: Vec::new(),
        plate_properties: (plates.iter())
            .map(|plate| shared::PlateProperties {
                name: plate.name.clone(),
                settings: plate.settings.clone(),
            })
            .collect(),
    };
    // Copies share their model, and in the file their object.
    let mut models: Vec<&Arc<Model>> = Vec::new();
    for plate in plates {
        let mut items = Vec::new();
        for item in &plate.items {
            let model = match models.iter().position(|m| Arc::ptr_eq(m, &item.model)) {
                Some(index) => index,
                None => {
                    models.push(&item.model);
                    project.models.push(shared::ProjectModel {
                        name: item.model.name.clone(),
                        mesh: item.model.mesh.clone(),
                    });
                    models.len() - 1
                }
            };
            items.push(shared::ProjectItem {
                model,
                placement: item.placement,
                overrides: item.overrides.clone(),
                extruder: item.extruder,
                parts: item.parts.clone(),
                ranges: item.ranges.clone(),
                layer_profile: item.layer_profile.clone(),
                volumes: item.volumes.clone(),
            });
        }
        project.plates.push(items);
    }
    let thumbnail = project_thumbnail(
        &plates.first().map(|p| p.meshes()).unwrap_or_default(),
        current,
    );
    shared::write_project(&project, thumbnail)
}

/// Size in pixels of the picture of the first plate in a project file.
const THUMBNAIL_SIZE: u32 = 256;

/// The picture of a plate for its project file as PNG; empty for a plate
/// without models. The models carry the extruders of their triangles, so
/// `settings.filament_colours` colours them as they print.
fn project_thumbnail(meshes: &[Mesh], settings: &Settings) -> Vec<u8> {
    if meshes.is_empty() {
        return Vec::new();
    }
    let size = [THUMBNAIL_SIZE, THUMBNAIL_SIZE];
    slicer_gcode::thumbnails::render_thumbnails(
        meshes,
        slicer_fdm::Placement::AsGiven,
        &[size],
        settings,
    )
    .ok()
    .and_then(|pictures| pictures.into_iter().next())
    .map_or(Vec::new(), |picture| picture.png)
}

/// Reads a project file (see [`shared::read_project`]) into plates. The
/// warnings say what could not be taken over.
pub fn load_project(bytes: &[u8]) -> Result<(Project, Diagnostics), Diagnostic> {
    let (project, warnings) = shared::read_project(bytes)?;
    // Copies share their model again.
    let models: Vec<Option<Arc<Model>>> = project
        .models
        .into_iter()
        .map(|model| Model::from_mesh(model.name, model.mesh).ok().map(Arc::new))
        .collect();
    let mut properties = project.plate_properties.into_iter();
    let plates = project
        .plates
        .into_iter()
        .map(|items| (items, properties.next().unwrap_or_default()))
        .map(|(items, own)| Plate {
            name: own.name,
            settings: own.settings,
            items: items
                .into_iter()
                .filter_map(|item| {
                    Some(Item {
                        model: models.get(item.model)?.clone()?,
                        placement: item.placement,
                        overrides: item.overrides,
                        // The object's filament applies to the parts that
                        // name none. The saved mesh already carries the
                        // object's extruders, so rebuilding from the parts
                        // is not needed (and would move transformed parts
                        // twice).
                        extruder: item.extruder,
                        parts: item.parts,
                        volumes: item.volumes,
                        ranges: item.ranges,
                        layer_profile: item.layer_profile,
                    })
                })
                .collect(),
            ..Plate::default()
        })
        .collect();
    Ok((
        Project {
            plates,
            settings: project.settings,
            info: project.info,
        },
        warnings,
    ))
}

/// Opens a project of Orca Slicer or Bambu Studio: all plates with their
/// objects, modifiers, negative volumes, support parts, height ranges and
/// per-object settings, and the project's print settings.
///
/// The objects are taken as they lie on the plate; their original rotation
/// and scale are not kept separately. With several plates the objects are
/// moved from the grid Bambu Studio lays the plates out in onto their own
/// plate. Unknown Orca settings are left out and counted in a warning. What
/// this version cannot take over is reported in the returned warnings.
pub fn load_orca_project(bytes: &[u8]) -> Result<(Project, Diagnostics), Diagnostic> {
    let stored = read_project_settings(bytes).map_err(|e| e.diagnostic())?;
    let mut warnings = Diagnostics::new();
    let (imported, edits, skipped) = match &stored.config {
        Some(text) => {
            let mut imported = Settings::default();
            let report = import_orca(text, &mut imported).map_err(|e| {
                Diagnostic::error(
                    "project.settings_invalid",
                    format!("the project's print settings cannot be read: {e}"),
                )
            })?;
            let mut edits: BTreeMap<String, String> = report
                .taken
                .iter()
                .map(|(key, value, _)| (key.clone(), value.clone()))
                .collect();
            for (key, value) in orca_filament_values(text) {
                if imported.set(key, &value).is_ok() {
                    edits.insert(key.to_owned(), value);
                }
            }
            (imported, edits, report.skipped.len())
        }
        None => (Settings::default(), BTreeMap::new(), 0),
    };
    if skipped > 0 {
        warnings.push(
            Diagnostic::warning(
                "project.settings_skipped",
                format!(
                    "{skipped} print setting(s) of the project have no counterpart and were left out"
                ),
            )
            .with("skipped", skipped),
        );
    }
    let bed = [imported.bed_size_x, imported.bed_size_y];
    let settings = ProjectSettings {
        files: Vec::new(),
        common: CommonSettings::from_settings(&imported),
        edits,
        overrides: String::new(),
    };
    let shared = Settings::default();
    let names = read_object_names(bytes).map_err(|e| e.diagnostic())?;
    let profiles = read_layer_profiles(bytes).map_err(|e| e.diagnostic())?;
    let mut infos = read_plates(bytes).map_err(|e| e.diagnostic())?;
    infos.sort_by_key(|info| info.id);
    let count = infos.iter().map(|info| info.id).max().unwrap_or(0);
    let mut plates = Vec::new();
    let mut skipped_object_settings = 0;
    if infos.len() <= 1 {
        // One plate, or none: the objects lie where the file puts them.
        let objects =
            parse_3mf_plate_parts(bytes, None, &mut warnings).map_err(|e| e.diagnostic())?;
        let mut plate = orca_plate(
            objects,
            (&stored, &names, &profiles),
            (&shared, &imported),
            &mut warnings,
            [0.0, 0.0],
            &mut skipped_object_settings,
        )?;
        if let Some(info) = infos.first() {
            own_values(
                &mut plate,
                info,
                stored.config.as_deref(),
                &imported,
                &mut warnings,
            );
        }
        plates.push(plate);
    } else {
        for info in &infos {
            // A plate without objects stays, so the numbers stay.
            let objects = match parse_3mf_plate_parts(bytes, Some(info.id), &mut warnings) {
                Err(e) if e.diagnostic().code == "model.no_triangles" => Vec::new(),
                read => read.map_err(|e| e.diagnostic())?,
            };
            let origin = plate_origin(info.id.saturating_sub(1), count, bed);
            let mut plate = orca_plate(
                objects,
                (&stored, &names, &profiles),
                (&shared, &imported),
                &mut warnings,
                origin,
                &mut skipped_object_settings,
            )?;
            own_values(
                &mut plate,
                info,
                stored.config.as_deref(),
                &imported,
                &mut warnings,
            );
            plates.push(plate);
        }
    }
    if skipped_object_settings > 0 {
        warnings.push(
            Diagnostic::warning(
                "project.object_settings_skipped",
                format!(
                    "{skipped_object_settings} setting(s) of objects have no counterpart and were left out"
                ),
            )
            .with("skipped", skipped_object_settings),
        );
    }
    Ok((
        Project {
            plates,
            settings,
            info: ProjectInfo::default(),
        },
        warnings,
    ))
}

/// Gives `plate` what the project says about it alone: its name, where its
/// prime tower stands and whether it prints in vase mode.
fn own_values(
    plate: &mut Plate,
    info: &PlateInfo,
    config: Option<&str>,
    imported: &Settings,
    warnings: &mut Diagnostics,
) {
    plate.name = info.name.clone();
    let index = info.id.saturating_sub(1) as usize;
    plate.settings = orca_plate_values(config.unwrap_or_default(), index, imported)
        .into_iter()
        .map(|(key, value)| (key.to_owned(), value))
        .collect();
    if let Some(spiral) = info.spiral {
        plate
            .settings
            .insert("spiral_vase".to_owned(), spiral.to_string());
    }
    let sequence = info.print_sequence.as_deref();
    match orca_sequence_values(config.unwrap_or_default(), sequence) {
        Some(values) => plate.settings.extend(
            values
                .into_iter()
                .map(|(key, value)| (key.to_owned(), value)),
        ),
        None => warnings.push(
            Diagnostic::warning(
                "project.print_sequence",
                format!(
                    "plate {} prints object by object in the file, but the file does not say how much room the print head needs; it is printed layer by layer here",
                    info.id
                ),
            )
            .with("plate", info.id),
        ),
    }
}

/// What a project stores about its objects: their settings, their names and
/// their variable layer heights.
type OfObjects<'a> = (
    &'a slicer_formats::ProjectSettings,
    &'a BTreeMap<u32, String>,
    &'a BTreeMap<u32, Vec<(f64, f64)>>,
);

/// Builds a plate from the objects of one plate of an Orca project; their
/// meshes are moved by `-origin` first, from the grid Bambu Studio lays the
/// plates out in onto the plate itself.
fn orca_plate(
    objects: Vec<slicer_formats::PlateObject>,
    (stored, names, profiles): OfObjects,
    (shared, imported): (&Settings, &Settings),
    warnings: &mut Diagnostics,
    origin: [f64; 2],
    skipped_object_settings: &mut usize,
) -> Result<Plate, Diagnostic> {
    let mut plate = Plate::default();
    for mut object in objects {
        // Every mesh of the object lies in the grid; move them all onto the
        // plate before the centre and the shift are taken from them.
        if origin != [0.0, 0.0] {
            let offset = [-origin[0], -origin[1], 0.0];
            object.mesh = translated(object.mesh, offset);
            object.modifiers = object
                .modifiers
                .into_iter()
                .map(|(id, mesh)| (id, translated(mesh, offset)))
                .collect();
            object.negatives = object
                .negatives
                .into_iter()
                .map(|mesh| translated(mesh, offset))
                .collect();
            object.support_parts = object
                .support_parts
                .into_iter()
                .map(|(part, mesh)| (part, translated(mesh, offset)))
                .collect();
        }
        let Some((lo, hi)) = object.mesh.bounds() else {
            continue;
        };
        let center = [(lo[0] + hi[0]) / 2.0, (lo[1] + hi[1]) / 2.0];
        let stored_object = stored.object(object.id);
        let name = stored_object
            .and_then(|settings| settings.name.clone())
            .or_else(|| names.get(&object.id).cloned())
            .unwrap_or_else(|| format!("Object {}", object.id));
        let model = Model::from_mesh(name, object.mesh).map_err(|e| {
            Diagnostic::error(
                "project.model_invalid",
                format!("Object {}: {}", object.id, e.message),
            )
        })?;
        let mut item = Item::new(
            model,
            Placement {
                center,
                rotation_deg: 0.0,
                scale: 1.0,
            },
        );
        // The file places one mesh several times; a plate full of copies of
        // a large model fits into memory only if they share it again.
        if let Some(first) = (plate.items.iter()).find(|i| i.model.is_copy_of(&item.model)) {
            item.model = Arc::clone(&first.model);
        }
        if let Some(points) = profiles.get(&object.id) {
            item.layer_profile = slicer_fdm::project_layer_profile(
                points,
                item.model.size[2],
                &item.model.name,
                imported,
                warnings,
            );
        }
        // Meshes of parts are stored on the plate; their object's own
        // coordinates put their centre at the model's centre above the bed.
        let shift = [-center[0], -center[1], -lo[2]];
        add_orca_volumes(
            &mut item,
            object.modifiers,
            object.negatives,
            object.support_parts,
            shift,
            stored_object,
        );
        if let Some(stored_object) = stored_object {
            item.overrides = imported_values(
                &stored_object.values,
                shared,
                crate::settings_list::object_keys(),
            );
            *skipped_object_settings += stored_object
                .values
                .len()
                .saturating_sub(item.overrides.len());
            item.ranges = stored_object
                .ranges
                .iter()
                .map(|range| HeightRange {
                    from: range.min_z,
                    to: range.max_z,
                    values: imported_values(
                        &range.values,
                        shared,
                        crate::settings_list::range_keys(),
                    )
                    .into_iter()
                    .collect(),
                })
                .collect();
        }
        plate.items.push(item);
    }
    plate.clear_selection();
    plate.serial = 1;
    Ok(plate)
}

/// Adds the modifiers, negative volumes and support parts of an Orca
/// object to `item`; their meshes are moved from the plate into the
/// object's coordinates by `shift`.
fn add_orca_volumes(
    item: &mut Item,
    modifiers: Vec<(u32, Mesh)>,
    negatives: Vec<Mesh>,
    support_parts: Vec<(SupportPart, Mesh)>,
    shift: [f64; 3],
    stored: Option<&slicer_formats::ObjectSettings>,
) {
    let shared = Settings::default();
    for (id, mesh) in modifiers {
        let mut volume = Volume::new(
            format!("Modifier {id}"),
            VolumeKind::Modifier,
            translated(mesh, shift),
        );
        if let Some(values) =
            stored.and_then(|settings| settings.modifiers.iter().find(|m| m.id == id))
        {
            volume.values = imported_values(
                &values.values,
                &shared,
                crate::settings_list::volume_keys(VolumeKind::Modifier),
            )
            .into_iter()
            .collect();
        }
        item.volumes.push(volume);
    }
    for (index, mesh) in negatives.into_iter().enumerate() {
        item.volumes.push(Volume::new(
            format!("Negative volume {}", index + 1),
            VolumeKind::Negative,
            translated(mesh, shift),
        ));
    }
    for (index, (kind, mesh)) in support_parts.into_iter().enumerate() {
        let kind = match kind {
            SupportPart::Blocker => VolumeKind::SupportBlocker,
            SupportPart::Enforcer => VolumeKind::SupportEnforcer,
        };
        item.volumes.push(Volume::new(
            format!("{} {}", kind.label(), index + 1),
            kind,
            translated(mesh, shift),
        ));
    }
}

/// The Orca values among `values` that map to one of `allowed`, in this
/// version's names; values that do not apply are left out.
fn imported_values(
    values: &[(String, String)],
    base: &Settings,
    allowed: &[&str],
) -> BTreeMap<String, String> {
    let mut imported = base.clone();
    let report = import_orca_values(
        values
            .iter()
            .map(|(key, value)| (key.as_str(), value.as_str())),
        &mut imported,
    );
    report
        .taken
        .into_iter()
        .filter(|(key, ..)| allowed.contains(&key.as_str()))
        .map(|(key, value, _)| (key, value))
        .collect()
}

/// `mesh` moved by `offset`.
fn translated(mut mesh: Mesh, offset: [f64; 3]) -> Mesh {
    mesh.translate(offset);
    mesh
}

/// The file name to suggest for a project of a model called `model_name`.
pub fn project_file_name(model_name: &str) -> String {
    let lower = model_name.to_lowercase();
    let stem = [".gcode.3mf", ".3mf", ".stl", ".obj", ".amf", ".svg"]
        .iter()
        .find(|ext| lower.ends_with(*ext))
        .map_or(model_name, |ext| {
            &model_name[..model_name.len() - ext.len()]
        });
    let stem = if stem.is_empty() { "project" } else { stem };
    format!("{stem}.3mf")
}

/// `name` with `.3mf` added unless it is there already.
pub fn with_project_extension(name: &str) -> String {
    if name.to_lowercase().ends_with(".3mf") {
        name.to_owned()
    } else {
        format!("{name}.3mf")
    }
}

#[cfg(test)]
pub(crate) mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use crate::plate::{MeshTransform, Part, placed_mesh};
    use crate::settings::SettingsFile;
    use slicer_fdm::project::sub_mesh;
    use slicer_formats::{ProjectItem, ProjectObject, ProjectPackage};
    use std::path::PathBuf;

    /// A box with corners at whole millimetres, already standing as the
    /// plate keeps it.
    fn block(name: &str, size: [f64; 3]) -> Model {
        let [x, y, z] = size;
        let mesh = Mesh {
            vertices: vec![
                [0.0, 0.0, 0.0],
                [x, 0.0, 0.0],
                [x, y, 0.0],
                [0.0, y, 0.0],
                [0.0, 0.0, z],
                [x, 0.0, z],
                [x, y, z],
                [0.0, y, z],
            ],
            triangles: vec![
                [0, 2, 1],
                [0, 3, 2],
                [4, 5, 6],
                [4, 6, 7],
                [0, 1, 5],
                [0, 5, 4],
                [1, 2, 6],
                [1, 6, 5],
                [2, 3, 7],
                [2, 7, 6],
                [3, 0, 4],
                [3, 4, 7],
            ],
            extruders: Vec::new(),
            seams: Vec::new(),
            supports: Vec::new(),
        };
        Model::from_mesh(name, mesh).unwrap()
    }

    pub(crate) fn sample() -> (Plate, ProjectSettings) {
        let mut cut = block("part (top).stl", [10.0, 20.0, 6.0]);
        cut.mesh.extruders = vec![0, 0, 0, 0, 1, 1, 1, 1, 1, 1, 0, 2];
        let cut = Arc::new(cut);
        let other = Arc::new(block("Ölkanne \"klein\".stl", [4.0, 4.0, 30.0]));
        let at = |center: [f64; 2], rotation_deg: f64, scale: f64| Placement {
            center,
            rotation_deg,
            scale,
        };
        let halves = |name: &str| Part {
            name: name.into(),
            mesh: Arc::new(sub_mesh(&other.mesh, 0..6)),
            transform: MeshTransform::default(),
            extruder: None,
        };
        let mut plate = Plate {
            items: vec![
                Item {
                    model: Arc::clone(&cut),
                    placement: at([50.0, 60.0], 0.0, 1.0),
                    overrides: BTreeMap::new(),
                    extruder: None,
                    parts: Vec::new(),
                    volumes: Vec::new(),
                    ranges: Vec::new(),
                    layer_profile: None,
                },
                Item {
                    model: Arc::clone(&other),
                    placement: at([120.5, 80.25], 33.3, 1.5),
                    overrides: BTreeMap::from([("infill_density".to_owned(), "40".to_owned())]),
                    extruder: Some(1),
                    parts: vec![
                        halves("lower"),
                        Part {
                            name: "upper".into(),
                            mesh: Arc::new(sub_mesh(&other.mesh, 6..12)),
                            transform: MeshTransform::default(),
                            extruder: None,
                        },
                    ],
                    volumes: vec![
                        Volume {
                            name: "dense".into(),
                            kind: VolumeKind::Modifier,
                            mesh: Mesh::cuboid(2.0, 2.0, 2.0),
                            transform: MeshTransform {
                                offset: [0.0, 0.0, 1.0],
                                rotation_deg: [0.0, 0.0, 30.0],
                                scale: 1.25,
                            },
                            values: vec![("infill_density".to_owned(), "100".to_owned())],
                        },
                        Volume {
                            name: "hole".into(),
                            kind: VolumeKind::Negative,
                            mesh: Mesh::cuboid(1.0, 1.0, 1.0),
                            transform: MeshTransform::default(),
                            values: Vec::new(),
                        },
                        Volume {
                            name: "block".into(),
                            kind: VolumeKind::SupportBlocker,
                            mesh: Mesh::cuboid(1.0, 1.0, 1.0),
                            transform: MeshTransform::default(),
                            values: Vec::new(),
                        },
                        Volume {
                            name: "force".into(),
                            kind: VolumeKind::SupportEnforcer,
                            mesh: Mesh::cuboid(1.0, 1.0, 1.0),
                            transform: MeshTransform::default(),
                            values: Vec::new(),
                        },
                    ],
                    ranges: vec![HeightRange {
                        from: 1.0,
                        to: 5.0,
                        values: vec![("infill_density".to_owned(), "100".to_owned())],
                    }],
                    layer_profile: Some(slicer_fdm::LayerProfile {
                        points: vec![(1.0, 0.12), (6.0, 0.2)],
                    }),
                },
                Item {
                    model: cut,
                    placement: at([150.0, 150.0], -90.0, 0.1 + 0.2),
                    overrides: BTreeMap::new(),
                    extruder: None,
                    parts: Vec::new(),
                    volumes: Vec::new(),
                    ranges: Vec::new(),
                    layer_profile: None,
                },
            ],
            selected: Some(1),
            multi: vec![1],
            serial: 7,
            ..Plate::default()
        };
        // The object's filament, as the window sets it.
        plate.items[1].set_object_extruder(Some(1));
        let settings = ProjectSettings {
            files: vec![
                (
                    PathBuf::from("builtin:printers/generic-220.toml"),
                    SettingsFile {
                        name: "Generic 220".into(),
                        text: "bed_size_x = 220.0\nstart_gcode = \"\"\"\nG28 ; home \\\\ all\n\"\"\"\n"
                            .into(),
                    },
                ),
                (
                    PathBuf::from("C:\\Users\\me\\pla.toml"),
                    SettingsFile {
                        name: "pla.toml".into(),
                        text: "nozzle_temp = 210\r\n".into(),
                    },
                ),
            ],
            common: CommonSettings {
                layer_height: 0.12,
                infill_density: 35.0,
                wall_loops: 4,
                supports: true,
            },
            edits: BTreeMap::from([
                ("brim_width".to_owned(), "3".to_owned()),
                ("seam_position".to_owned(), "rear".to_owned()),
            ]),
            overrides: "skirt_loops = 2\n# note\n".into(),
        };
        (plate, settings)
    }

    /// Compares saved and loaded items; STL files store single precision
    /// and no vertex order, so volume meshes are compared as triangles.
    fn assert_items(loaded: &[Item], saved: &[Item]) {
        assert_eq!(loaded.len(), saved.len());
        for (a, b) in loaded.iter().zip(saved) {
            assert_eq!(a.model, b.model);
            assert_eq!(a.placement, b.placement);
            assert_eq!(a.overrides, b.overrides);
            assert_eq!(a.extruder, b.extruder);
            assert_eq!(a.ranges, b.ranges);
            assert_eq!(a.layer_profile, b.layer_profile);
            assert_eq!(a.part_count(), b.part_count());
            for index in 0..a.part_count() {
                assert_eq!(a.part_name(index), b.part_name(index));
                assert_eq!(a.part_extruder(index), b.part_extruder(index));
            }
            assert_eq!(a.parts.len(), b.parts.len());
            for (x, y) in a.parts.iter().zip(&b.parts) {
                assert_eq!(x.transform, y.transform);
                assert_eq!(x.mesh.to_triangle_soup(), y.mesh.to_triangle_soup());
            }
            assert_eq!(a.volumes.len(), b.volumes.len());
            for (x, y) in a.volumes.iter().zip(&b.volumes) {
                assert_eq!((&x.name, x.kind, &x.values), (&y.name, y.kind, &y.values));
                assert_eq!(x.transform, y.transform);
                assert_eq!(x.mesh.to_triangle_soup(), y.mesh.to_triangle_soup());
            }
        }
    }

    #[test]
    fn a_long_layer_profile_is_thinned_without_losing_its_shape() {
        // A straight ramp and then a step: only the corners are needed.
        let mut points: Vec<(f64, f64)> = (0..=100)
            .map(|i| (f64::from(i) * 0.1, 0.1 + f64::from(i) * 0.001))
            .collect();
        points.extend((1..=100).map(|i| (10.0 + f64::from(i) * 0.1, 0.2)));
        let kept = slicer_fdm::fewer_points(&points, 256);
        assert_eq!(kept.len(), 3, "{kept:?}");
        assert_eq!(kept.first(), points.first());
        assert_eq!(kept.last(), points.last());
    }

    #[test]
    fn a_project_opens_as_it_was_saved() {
        let (plate, settings) = sample();
        let bytes = save_project(
            &[&plate],
            &settings,
            &ProjectInfo::default(),
            &Settings::default(),
        )
        .unwrap();
        assert!(is_project(&bytes));
        let (project, warnings) = load_project(&bytes).unwrap();
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(project.settings, settings);
        assert_items(&project.plates[0].items, &plate.items);
        assert_eq!(project.plates[0].items[1].extruder, Some(1));
        assert_eq!(project.plates[0].selected, None);
        // The copies share their model again.
        let items = &project.plates[0].items;
        assert!(Arc::ptr_eq(&items[0].model, &items[2].model));
        assert!(!Arc::ptr_eq(&items[0].model, &items[1].model));
    }

    #[test]
    fn an_orca_project_opens_with_its_print_settings() {
        let mut package = ProjectPackage::default();
        package.objects.push(ProjectObject {
            name: "cube".into(),
            mesh: block("cube", [10.0, 10.0, 10.0]).mesh,
        });
        package.items.push(ProjectItem {
            object: 0,
            transform: [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 50.0, 60.0, 0.0],
        });
        package.parts.push((
            "Metadata/project_settings.config".into(),
            r##"{
                "name": "My project",
                "layer_height": "0.16",
                "sparse_infill_density": "25%",
                "enable_support": "1",
                "filament_colour": ["#FF0000"],
                "filament_type": ["PLA"]
            }"##
            .into(),
        ));
        package.parts.push((
            "Metadata/model_settings.config".into(),
            r#"<config>
                <object id="1">
                    <metadata key="name" value="Orca cube"/>
                    <metadata key="sparse_infill_density" value="40"/>
                </object>
            </config>"#
                .into(),
        ));
        let bytes = slicer_formats::write_project(&package).unwrap();
        assert!(is_orca_project(&bytes));
        assert!(!is_project(&bytes));

        let (project, warnings) = load_orca_project(&bytes).unwrap();
        assert!(
            warnings
                .as_slice()
                .iter()
                .all(|warning| warning.severity != slicer_core::Severity::Error)
        );
        let item = &project.plates[0].items[0];
        assert_eq!(item.model.name, "Orca cube");
        assert!(
            (item.placement.center[0] - 50.0).abs() < 1e-9,
            "{:?}",
            item.placement
        );
        assert!(
            (item.placement.center[1] - 60.0).abs() < 1e-9,
            "{:?}",
            item.placement
        );
        assert_eq!(
            item.overrides.get("infill_density").map(String::as_str),
            Some("40")
        );
        let edits = &project.settings.edits;
        assert_eq!(edits.get("layer_height").map(String::as_str), Some("0.16"));
        assert_eq!(edits.get("infill_density").map(String::as_str), Some("25"));
        assert_eq!(
            edits.get("filament_colours").map(String::as_str),
            Some("#FF0000")
        );
        assert_eq!(edits.get("supports").map(String::as_str), Some("true"));
        assert_eq!(project.settings.files, Vec::new());
        assert_eq!(project.settings.common.layer_height, 0.16);
        assert_eq!(project.settings.common.infill_density, 25.0);
    }

    #[test]
    fn the_plates_of_a_bambu_project_lie_in_a_grid() {
        let bed = [256.0, 256.0];
        assert_eq!(plate_origin(0, 9, bed), [0.0, 0.0]);
        assert_eq!(plate_origin(1, 9, bed), [307.2, 0.0]);
        assert_eq!(plate_origin(3, 9, bed), [0.0, -307.2]);
        assert_eq!(plate_origin(3, 5, bed), [0.0, -307.2]);
    }

    #[test]
    fn an_orca_project_opens_all_its_plates() {
        let mut package = ProjectPackage::default();
        package.objects.push(ProjectObject {
            name: "cube".into(),
            mesh: block("cube", [10.0, 10.0, 10.0]).mesh,
        });
        package.objects.push(ProjectObject {
            name: "tower".into(),
            mesh: block("tower", [10.0, 10.0, 10.0]).mesh,
        });
        // The second plate stands one bed to the right in the file.
        package.items.push(ProjectItem {
            object: 0,
            transform: [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 50.0, 60.0, 0.0],
        });
        package.items.push(ProjectItem {
            object: 1,
            transform: [
                1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 357.2, 60.0, 0.0,
            ],
        });
        package.parts.push((
            "Metadata/project_settings.config".into(),
            r##"{
                "printable_area": ["0x0", "256x0", "256x256", "0x256"],
                "layer_height": "0.16"
            }"##
            .into(),
        ));
        package.parts.push((
            "Metadata/model_settings.config".into(),
            r#"<config>
                <plate>
                    <metadata key="plater_id" value="1"/>
                    <metadata key="plater_name" value="First"/>
                    <metadata key="spiral_mode" value="1"/>
                    <model_instance>
                        <metadata key="object_id" value="1"/>
                    </model_instance>
                </plate>
                <plate>
                    <metadata key="plater_id" value="2"/>
                    <metadata key="plater_name" value="Second"/>
                    <metadata key="print_sequence" value="by object"/>
                    <model_instance>
                        <metadata key="object_id" value="2"/>
                    </model_instance>
                </plate>
                <plate>
                    <metadata key="plater_id" value="3"/>
                </plate>
                <object id="1">
                    <metadata key="name" value="Orca cube"/>
                </object>
                <object id="2">
                    <metadata key="name" value="Orca tower"/>
                </object>
            </config>"#
                .into(),
        ));
        let bytes = slicer_formats::write_project(&package).unwrap();

        let (project, warnings) = load_orca_project(&bytes).unwrap();
        assert_eq!(project.plates.len(), 3);
        assert_eq!(project.plates[0].items.len(), 1);
        assert_eq!(project.plates[1].items.len(), 1);
        // A plate without objects stays.
        assert!(project.plates[2].items.is_empty());
        assert_eq!(project.plates[0].items[0].model.name, "Orca cube");
        assert_eq!(project.plates[1].items[0].model.name, "Orca tower");
        // The second plate's object lies where it lies on its own plate.
        let center = project.plates[1].items[0].placement.center;
        assert!((center[0] - 50.0).abs() < 1e-9, "{center:?}");
        assert!((center[1] - 60.0).abs() < 1e-9, "{center:?}");
        assert_eq!(project.plates[0].name, "First");
        assert_eq!(project.plates[1].name, "Second");
        assert_eq!(
            project.plates[0]
                .settings
                .get("spiral_vase")
                .map(String::as_str),
            Some("true")
        );
        assert_eq!(project.plates[1].settings.get("spiral_vase"), None);
        assert_eq!(project.plates[0].serial, 1);
        assert_eq!(project.plates[0].selected, None);
        assert!(
            warnings
                .as_slice()
                .iter()
                .any(|warning| warning.code == "project.print_sequence"),
            "{warnings:?}"
        );
    }

    #[test]
    fn copies_in_an_orca_project_share_their_model() {
        let mut package = ProjectPackage::default();
        for (name, size) in [("cube", 10.1), ("slab", 30.0)] {
            package.objects.push(ProjectObject {
                name: name.into(),
                mesh: block(name, [size, 10.0, 10.0]).mesh,
            });
        }
        // Places that leave different rounding errors behind.
        for (object, x) in [(0, 50.1), (0, 100.0 / 3.0), (1, 150.0), (0, 77.7)] {
            package.items.push(ProjectItem {
                object,
                transform: [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, x, 60.0, 0.0],
            });
        }
        package.parts.push((
            "Metadata/project_settings.config".into(),
            r#"{ "layer_height": "0.16" }"#.into(),
        ));
        let bytes = slicer_formats::write_project(&package).unwrap();
        let (project, _) = load_orca_project(&bytes).unwrap();
        let items = &project.plates[0].items;
        assert_eq!(items.len(), 4);
        assert!(Arc::ptr_eq(&items[0].model, &items[1].model));
        assert!(Arc::ptr_eq(&items[0].model, &items[3].model));
        assert!(!Arc::ptr_eq(&items[0].model, &items[2].model));
        assert!((items[1].placement.center[0] - 100.0 / 3.0).abs() < 1e-6);

        // Painted differently, it is no copy.
        let mut painted = (*items[0].model).clone();
        assert!(painted.is_copy_of(&items[0].model));
        painted.mesh.set_extruder(3, 1);
        assert!(!painted.is_copy_of(&items[0].model));
    }

    #[test]
    fn the_picture_uses_the_filament_colours_of_the_project() {
        let (plate, settings) = sample();
        let picture = |colour: &str| {
            let slice = Settings {
                filament_colours: colour.to_owned(),
                ..Settings::default()
            };
            let bytes =
                save_project(&[&plate], &settings, &ProjectInfo::default(), &slice).unwrap();
            slicer_formats::read_file(&bytes, "Metadata/thumbnail.png")
                .unwrap()
                .unwrap()
        };
        let red = picture("#FF0000");
        let blue = picture("#0000FF");
        assert!(red.starts_with(b"\x89PNG"), "not a PNG");
        assert_ne!(red, blue, "the colours did not reach the picture");
    }

    #[test]
    fn other_programs_see_the_models_where_they_lie() {
        let (plate, settings) = sample();
        let bytes = save_project(
            &[&plate],
            &settings,
            &ProjectInfo::default(),
            &Settings::default(),
        )
        .unwrap();
        let mut warnings = Diagnostics::new();
        let read = slicer_formats::parse_3mf(&bytes, &mut warnings).unwrap();
        let mut expected = Mesh::default();
        for mesh in plate.meshes() {
            let offset = expected.vertices.len() as u32;
            expected.vertices.extend(mesh.vertices);
            expected
                .triangles
                .extend(mesh.triangles.iter().map(|t| t.map(|i| i + offset)));
        }
        assert_eq!(read.triangles, expected.triangles);
        for (a, b) in read.vertices.iter().zip(&expected.vertices) {
            for axis in 0..3 {
                assert!((a[axis] - b[axis]).abs() < 1e-9, "{a:?} {b:?}");
            }
        }
    }

    #[test]
    fn models_are_not_projects() {
        let model = block("a", [1.0, 1.0, 1.0]);
        let plain = slicer_formats::write_3mf(&model.mesh).unwrap();
        assert!(!is_project(&plain));
        assert!(!is_project(b"solid cube\nendsolid cube\n"));
        assert_eq!(
            load_project(&plain).unwrap_err().code,
            "project.not_a_project"
        );
    }

    #[test]
    fn unknown_keys_are_ignored_and_missing_ones_filled_in() {
        let model = block("a", [10.0, 10.0, 10.0]);
        let quarter = [
            0.0, 2.0, 0.0, -2.0, 0.0, 0.0, 0.0, 0.0, 2.0, 30.0, 40.0, 0.0,
        ];
        let text = "version = 9\napplication = \"spaghetti-slicer 9.0\"\nfuture = true\n\n[settings]\noverrides = \"brim_width = 2\"\nplates = 3\n\n[settings.common]\nwall_loops = 5\n\n[[settings.files]]\npath = \"x.toml\"\ntext = \"layer_height = 0.28\"\n\n[[objects]]\nextruders = [[5, 1]]\nmaterial = \"PLA\"\n";
        let package = ProjectPackage {
            objects: vec![ProjectObject {
                name: "a".into(),
                mesh: model.mesh.clone(),
            }],
            items: vec![ProjectItem {
                object: 0,
                transform: quarter,
            }],
            parts: vec![(PROJECT_PART.into(), text.into())],
            metadata: Vec::new(),
            files: Vec::new(),
            thumbnail: Vec::new(),
        };
        let bytes = slicer_formats::write_project(&package).unwrap();
        let (project, warnings) = load_project(&bytes).unwrap();
        assert_eq!(warnings.as_slice()[0].code, "project.newer_version");
        let settings = &project.settings;
        assert_eq!(settings.overrides, "brim_width = 2");
        assert_eq!(settings.files[0].1.name, "x.toml");
        // From the files, except what the project names.
        assert_eq!(settings.common.layer_height, 0.28);
        assert_eq!(settings.common.wall_loops, 5);
        assert_eq!(settings.common.supports, Settings::default().supports);
        // Five runs do not cover twelve triangles.
        let item = &project.plates[0].items[0];
        assert!(item.model.mesh.extruders.is_empty());
        // The placement comes from the transform: a quarter turn, twice
        // the size, the box centred on (30, 40).
        assert!((item.placement.rotation_deg - 90.0).abs() < 1e-9);
        assert!((item.placement.scale - 2.0).abs() < 1e-12);
        let center = item.placement.center;
        assert!((center[0] - 30.0).abs() < 1e-9 && (center[1] - 40.0).abs() < 1e-9);
        let placed = placed_mesh(&item.model, &item.placement);
        let (lo, hi) = placed.bounds().unwrap();
        assert!((lo[0] - 20.0).abs() < 1e-9 && (hi[1] - 50.0).abs() < 1e-9);
    }

    #[test]
    fn broken_project_data_is_an_error() {
        let package = ProjectPackage {
            parts: vec![(PROJECT_PART.into(), "version = [".into())],
            ..ProjectPackage::default()
        };
        let bytes = slicer_formats::write_project(&package).unwrap();
        assert_eq!(load_project(&bytes).unwrap_err().code, "project.invalid");
    }

    #[test]
    fn file_names() {
        assert_eq!(project_file_name("Cube.STL"), "Cube.3mf");
        assert_eq!(project_file_name("plate.gcode.3mf"), "plate.3mf");
        assert_eq!(project_file_name(".stl"), "project.3mf");
        assert_eq!(project_file_name("part.amf"), "part.3mf");
        assert_eq!(with_project_extension("a"), "a.3mf");
        assert_eq!(with_project_extension("a.3MF"), "a.3MF");
    }

    #[test]
    fn an_opened_project_restores_the_edits_and_starts_a_new_history() {
        let (plate, settings) = sample();
        let bytes = save_project(
            &[&plate],
            &settings,
            &ProjectInfo::default(),
            &Settings::default(),
        )
        .unwrap();
        let (project, _) = load_project(&bytes).unwrap();

        let mut editor = crate::settings_list::SettingsEditor::default();
        editor.drafts.insert("layer_height".into(), "0.".into());
        editor.replace_edits(project.settings.edits.clone());
        assert_eq!(editor.edits(), &settings.edits);
        assert!(editor.drafts.is_empty());

        let (plates, first) = crate::plates::Plates::<()>::from_plates(project.plates);
        assert_eq!(first.items.len(), 3);
        assert_eq!(plates.count(), 1);
        assert!(!plates.can_undo() && !plates.can_redo());
    }

    #[test]
    fn plates_and_object_settings_are_kept() {
        let (plate, settings) = sample();
        let mut second = Plate::default();
        second.items.push(plate.items[1].clone());
        let empty = Plate::default();
        let bytes = save_project(
            &[&plate, &empty, &second],
            &settings,
            &ProjectInfo::default(),
            &Settings::default(),
        )
        .unwrap();
        let (project, _) = load_project(&bytes).unwrap();
        // The empty plate in the middle stays.
        assert_eq!(project.plates.len(), 3);
        assert_items(&project.plates[0].items, &plate.items);
        assert!(project.plates[1].items.is_empty());
        assert_items(&project.plates[2].items, &second.items);
        assert_eq!(project.plates[2].items[0].overrides["infill_density"], "40");
        let (plates, first) = crate::plates::Plates::<()>::from_plates(project.plates);
        assert_eq!(plates.count(), 3);
        assert_eq!(plates.all(&first)[2].items.len(), 1);
    }
}
