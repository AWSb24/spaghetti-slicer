//! Print settings stored in project files of Orca Slicer and Bambu Studio.
//!
//! The layout was worked out from project files that users saved:
//!
//! - `Metadata/project_settings.config` is a JSON object with every
//!   setting of the project's printer, filaments and process, by the
//!   program's own names. Per-extruder and per-filament values are lists.
//! - `Metadata/model_settings.config` is XML. Every `<object id="…">` (the
//!   identifier of the object in the 3D model) holds
//!   `<metadata key="…" value="…"/>` entries: its name, its extruder and
//!   the settings changed for this object only. Its `<part id="…"
//!   subtype="…">` elements carry their own entries: `normal_part` for a
//!   printed part, `modifier_part` for a modifier with the settings
//!   changed inside it, and (from the user documentation)
//!   `negative_part`, `support_blocker` and `support_enforcer`. The `id`
//!   of a part is the identifier of the object that the matching
//!   `<component>` of the object in the 3D model refers to. Settings of
//!   modifiers are read; those of other parts are only named.
//! - None of the project files examined so far has a modifier, so how the
//!   settings of a modifier are stored is inferred: as the
//!   `<metadata key="…" value="…"/>` entries of its part, like those of
//!   the object.
//! - Settings for a range of the height of an object ("height range
//!   modifiers") are not in any of the project files seen so far. They are
//!   read from `<range min_z="…" max_z="…">` elements inside the object
//!   (usually wrapped in `<layer_config_ranges>`), with the settings as
//!   `<metadata key="…" value="…"/>` entries or as
//!   `<option opt_key="…">value</option>` elements.
//!
//! - `Metadata/custom_gcode_per_layer.xml` is XML: per `<plate>` (numbered
//!   by `<plate_info id="…"/>`, from 1) one `<layer top_z="…" type="…"
//!   extruder="…" color="…" gcode="…"/>` for every G-code placed at a
//!   layer in the preview. Types seen in users' files: 1 for a pause
//!   (`gcode="M400 U1"`), 2 for a change to `extruder`.
//!
//! The values are returned as text; turning them into settings is up to the
//! caller (`slicer_profiles::orca`).

use std::collections::BTreeMap;

use quick_xml::events::Event;

use crate::threemf::{PLATE_PART, Package, ThreeMfError, attributes};

/// Name of the part with the settings of the whole project.
pub const PROJECT_CONFIG_PART: &str = "Metadata/project_settings.config";

/// Name of the part with the G-code placed at layers.
const LAYER_GCODE_PART: &str = "Metadata/custom_gcode_per_layer.xml";
const LAYER_PROFILE_PART: &str = "Metadata/layer_heights_profile.txt";

/// G-code placed at a layer of a plate in the preview of Orca Slicer or
/// Bambu Studio.
#[derive(Debug, Clone, PartialEq)]
pub struct LayerGcode {
    /// The plate, counted from 1.
    pub plate: u32,
    /// Height in mm of the top of the layer it comes before.
    pub top_z: f64,
    /// What it does: 0 a colour change, 1 a pause, 2 a change of extruder,
    /// others a template or custom G-code.
    pub kind: u32,
    /// The extruder it changes to, counted from 1; 0 if not given.
    pub extruder: u32,
}

impl LayerGcode {
    /// The `kind` of a colour change by hand.
    pub const COLOUR_CHANGE: u32 = 0;
    /// The `kind` of a pause.
    pub const PAUSE: u32 = 1;
    /// The `kind` of a change to another extruder.
    pub const EXTRUDER_CHANGE: u32 = 2;
}

/// Largest settings part that is read, in bytes. The parts seen in project
/// files are below 100 kB.
const MAX_CONFIG_BYTES: u64 = 16 << 20;

/// Entries of an object or part that describe it rather than set a print
/// setting.
const NOT_SETTINGS: &[&str] = &[
    "name",
    "extruder",
    "matrix",
    "source_file",
    "source_object_id",
    "source_volume_id",
    "source_offset_x",
    "source_offset_y",
    "source_offset_z",
    "source_in_inches",
    "source_in_meters",
];

/// Settings changed for a range of the height of one object.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RangeSettings {
    /// Height where the range starts, in millimetres above the bottom of
    /// the object; not a number if the file gives none.
    pub min_z: f64,
    /// Height where the range ends; not a number if the file gives none.
    pub max_z: f64,
    /// The settings by the program's own names, with their values as text,
    /// in the order of the file.
    pub values: Vec<(String, String)>,
}

/// Settings changed inside a modifier of an object (a part with
/// `subtype="modifier_part"`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ModifierSettings {
    /// Identifier of the part, as `parse_3mf_plate_parts` gives it with the
    /// mesh of the modifier.
    pub id: u32,
    /// Name of the modifier, if the project gives one.
    pub name: Option<String>,
    /// The settings by the program's own names, with their values as text,
    /// in the order of the file.
    pub values: Vec<(String, String)>,
}

/// Settings changed for one object of a project.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ObjectSettings {
    /// Identifier of the object in the 3D model, as build items name it.
    pub id: u32,
    /// Name of the object, if the project gives one.
    pub name: Option<String>,
    /// The settings by the program's own names, with their values as text,
    /// in the order of the file.
    pub values: Vec<(String, String)>,
    /// Names of settings on parts of the object other than modifiers,
    /// which are not read.
    pub part_keys: Vec<String>,
    /// The modifiers of the object that set anything, in the order of the
    /// file.
    pub modifiers: Vec<ModifierSettings>,
    /// Settings changed for ranges of its height, in the order of the file.
    pub ranges: Vec<RangeSettings>,
    /// How many support blockers and enforcers (parts with
    /// `subtype="support_blocker"` or `"support_enforcer"`) the object
    /// has; `parse_3mf_plate_parts` gives their meshes.
    pub support_parts: usize,
}

/// A build plate of a project file.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PlateInfo {
    /// Number of the plate (`plater_id`), from 1.
    pub id: u32,
    /// The name the user gave it; empty without one.
    pub name: String,
    /// Whether the plate prints in vase mode, if it says so.
    pub spiral: Option<bool>,
    /// Its own print order (`by layer`, `by object`), if it says so.
    pub print_sequence: Option<String>,
}

/// The print settings a project file stores.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ProjectSettings {
    /// The JSON text of the project's settings, if the file has them.
    pub config: Option<String>,
    /// The objects with settings of their own, in the order of the file.
    pub objects: Vec<ObjectSettings>,
    /// The G-code placed at layers, plate by plate.
    pub layer_gcode: Vec<LayerGcode>,
}

impl ProjectSettings {
    /// Whether the file stores no settings at all.
    pub fn is_empty(&self) -> bool {
        self.config.is_none() && self.objects.is_empty()
    }

    /// The settings of the object with identifier `id`, if it has any.
    pub fn object(&self, id: u32) -> Option<&ObjectSettings> {
        self.objects.iter().find(|object| object.id == id)
    }
}

/// Reads the settings stored in a project file of Orca Slicer or Bambu
/// Studio. A 3MF file without them gives empty settings.
pub fn read_project_settings(bytes: &[u8]) -> Result<ProjectSettings, ThreeMfError> {
    let archive = zip::ZipArchive::new(std::io::Cursor::new(bytes))
        .map_err(|e| ThreeMfError::Archive(e.to_string()))?;
    let mut package = Package::from_archive(archive);
    let config = package.read_limited(PROJECT_CONFIG_PART, MAX_CONFIG_BYTES)?;
    let objects = match package.read_limited(PLATE_PART, MAX_CONFIG_BYTES)? {
        Some(text) => object_settings(&text)?,
        None => Vec::new(),
    };
    let layer_gcode = match package.read_limited(LAYER_GCODE_PART, MAX_CONFIG_BYTES)? {
        Some(text) => layer_gcode(&text)?,
        None => Vec::new(),
    };
    Ok(ProjectSettings {
        config,
        objects,
        layer_gcode,
    })
}

/// The plates of a project file of Orca Slicer or Bambu Studio, in the
/// order of the file; empty for a file without plates.
pub fn read_plates(bytes: &[u8]) -> Result<Vec<PlateInfo>, ThreeMfError> {
    let archive = zip::ZipArchive::new(std::io::Cursor::new(bytes))
        .map_err(|e| ThreeMfError::Archive(e.to_string()))?;
    let mut package = Package::from_archive(archive);
    match package.read_limited(PLATE_PART, MAX_CONFIG_BYTES)? {
        Some(text) => plate_info(&text),
        None => Ok(Vec::new()),
    }
}

/// The names of the objects of a project of Orca Slicer or Bambu Studio, by
/// their identifier, also of those that set nothing of their own, which
/// [`ProjectSettings::objects`] leaves out.
pub fn read_object_names(bytes: &[u8]) -> Result<BTreeMap<u32, String>, ThreeMfError> {
    let archive = zip::ZipArchive::new(std::io::Cursor::new(bytes))
        .map_err(|e| ThreeMfError::Archive(e.to_string()))?;
    let mut package = Package::from_archive(archive);
    let mut names = BTreeMap::new();
    let Some(text) = package.read_limited(PLATE_PART, MAX_CONFIG_BYTES)? else {
        return Ok(names);
    };
    // The object being read, while outside its parts.
    let (mut object, mut in_part) = (None, false);
    let mut reader = quick_xml::Reader::from_str(&text);
    loop {
        let event = reader.read_event().map_err(|e| ThreeMfError::Xml {
            part: PLATE_PART.to_string(),
            message: e.to_string(),
        })?;
        match event {
            Event::Start(element) => match element.local_name().into_inner() {
                "object" => {
                    let [id] = attributes(&element, ["id"]);
                    object = id.and_then(|id| id.trim().parse::<u32>().ok());
                }
                "part" => in_part = true,
                _ => {}
            },
            Event::Empty(element) if element.local_name().into_inner() == "metadata" => {
                let [key, value] = attributes(&element, ["key", "value"]);
                if let (Some(id), false, Some("name"), Some(value)) =
                    (object, in_part, key.as_deref(), value)
                    && !value.is_empty()
                {
                    names.insert(id, value);
                }
            }
            Event::End(element) => match element.local_name().into_inner() {
                "object" => object = None,
                "part" => in_part = false,
                _ => {}
            },
            Event::Eof => break,
            _ => {}
        }
    }
    Ok(names)
}

/// The variable layer heights of the objects of a project of Orca Slicer or
/// Bambu Studio, by their identifier: the height of the layers at heights
/// above the foot of the object, both in millimetres. The file numbers the
/// objects from 1 in the order of the model; Orca Slicer and Bambu Studio
/// write their identifiers rising in that order, which is what counts here.
pub fn read_layer_profiles(bytes: &[u8]) -> Result<BTreeMap<u32, Vec<(f64, f64)>>, ThreeMfError> {
    let archive = zip::ZipArchive::new(std::io::Cursor::new(bytes))
        .map_err(|e| ThreeMfError::Archive(e.to_string()))?;
    let mut package = Package::from_archive(archive);
    let Some(profiles) = package.read_limited(LAYER_PROFILE_PART, MAX_CONFIG_BYTES)? else {
        return Ok(BTreeMap::new());
    };
    let Some(text) = package.read_limited(PLATE_PART, MAX_CONFIG_BYTES)? else {
        return Ok(BTreeMap::new());
    };
    let mut ids = Vec::new();
    let mut reader = quick_xml::Reader::from_str(&text);
    loop {
        let event = reader.read_event().map_err(|e| ThreeMfError::Xml {
            part: PLATE_PART.to_string(),
            message: e.to_string(),
        })?;
        match event {
            Event::Start(element) if element.local_name().into_inner() == "object" => {
                let [id] = attributes(&element, ["id"]);
                ids.extend(id.and_then(|id| id.trim().parse::<u32>().ok()));
            }
            Event::Eof => break,
            _ => {}
        }
    }
    ids.sort_unstable();
    Ok(layer_profiles(&profiles, &ids))
}

/// The lines `object_id=<number>|z;height;z;height…` of the profiles, for
/// the objects with the identifiers `ids` in their order. Of several points
/// at one height the first counts.
fn layer_profiles(text: &str, ids: &[u32]) -> BTreeMap<u32, Vec<(f64, f64)>> {
    let mut profiles = BTreeMap::new();
    for line in text.lines() {
        let Some((object, values)) = line.split_once('|') else {
            continue;
        };
        let id = (object.strip_prefix("object_id="))
            .and_then(|number| number.trim().parse::<usize>().ok())
            .and_then(|number| ids.get(number.checked_sub(1)?).copied());
        let numbers: Option<Vec<f64>> = (values.trim().split(';'))
            .map(|value| value.parse().ok().filter(|x: &f64| x.is_finite()))
            .collect();
        let (Some(id), Some(numbers)) = (id, numbers) else {
            continue;
        };
        let mut points: Vec<(f64, f64)> = Vec::new();
        for &[z, height] in numbers.as_chunks::<2>().0 {
            if points.last().is_none_or(|last| z > last.0) {
                points.push((z, height));
            }
        }
        if !points.is_empty() {
            profiles.insert(id, points);
        }
    }
    profiles
}

/// The plates of `Metadata/model_settings.config`.
fn plate_info(text: &str) -> Result<Vec<PlateInfo>, ThreeMfError> {
    let mut plates = Vec::new();
    // The plate being read, and whether its `<model_instance>` is open:
    // the metadata of an instance describes the object on the plate, not
    // the plate.
    let mut current: Option<PlateInfo> = None;
    let mut in_instance = false;
    let mut reader = quick_xml::Reader::from_str(text);
    loop {
        let event = reader.read_event().map_err(|e| ThreeMfError::Xml {
            part: PLATE_PART.to_string(),
            message: e.to_string(),
        })?;
        match event {
            Event::Start(element) => match element.local_name().into_inner() {
                "plate" => {
                    current = Some(PlateInfo::default());
                    in_instance = false;
                }
                "model_instance" if current.is_some() => in_instance = true,
                _ => {}
            },
            Event::Empty(element) if element.local_name().into_inner() == "metadata" => {
                let Some(plate) = current.as_mut().filter(|_| !in_instance) else {
                    continue;
                };
                let [key, value] = attributes(&element, ["key", "value"]);
                let (Some(key), Some(value)) = (key, value) else {
                    continue;
                };
                match key.as_str() {
                    "plater_id" => {
                        if let Ok(id) = value.trim().parse::<u32>() {
                            plate.id = id;
                        }
                    }
                    "plater_name" => plate.name = value,
                    "spiral_mode" => plate.spiral = parse_flag(&value),
                    "print_sequence" => plate.print_sequence = Some(value),
                    _ => {}
                }
            }
            Event::End(element) => match element.local_name().into_inner() {
                "plate" => {
                    // A plate without a valid number is left out.
                    if let Some(plate) = current.take().filter(|plate| plate.id != 0) {
                        plates.push(plate);
                    }
                    in_instance = false;
                }
                "model_instance" => in_instance = false,
                _ => {}
            },
            Event::Eof => break,
            _ => {}
        }
    }
    Ok(plates)
}

/// A boolean written as `true` or `false`; `None` for anything else.
fn parse_flag(text: &str) -> Option<bool> {
    match text.trim() {
        "true" | "1" => Some(true),
        "false" | "0" => Some(false),
        _ => None,
    }
}

/// The entries of `Metadata/custom_gcode_per_layer.xml`.
fn layer_gcode(text: &str) -> Result<Vec<LayerGcode>, ThreeMfError> {
    let mut found = Vec::new();
    let mut plate = 1;
    let mut reader = quick_xml::Reader::from_str(text);
    loop {
        let event = reader.read_event().map_err(|e| ThreeMfError::Xml {
            part: LAYER_GCODE_PART.to_string(),
            message: e.to_string(),
        })?;
        match event {
            Event::Start(element) | Event::Empty(element) => {
                match element.local_name().into_inner() {
                    "plate_info" => {
                        let [id] = attributes(&element, ["id"]);
                        plate = id.and_then(|id| id.parse().ok()).unwrap_or(plate);
                    }
                    "layer" => {
                        let [top_z, kind, extruder] =
                            attributes(&element, ["top_z", "type", "extruder"]);
                        let top_z = top_z.and_then(|z| z.parse::<f64>().ok());
                        let kind = kind.and_then(|k| k.parse().ok());
                        let extruder = extruder.and_then(|e| e.parse().ok()).unwrap_or(0);
                        if let (Some(top_z), Some(kind)) = (top_z.filter(|z| z.is_finite()), kind) {
                            found.push(LayerGcode {
                                plate,
                                top_z,
                                kind,
                                extruder,
                            });
                        }
                    }
                    _ => {}
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }
    Ok(found)
}

/// The objects of `Metadata/model_settings.config` that set anything.
fn object_settings(text: &str) -> Result<Vec<ObjectSettings>, ThreeMfError> {
    let mut objects = Vec::new();
    let mut current: Option<ObjectSettings> = None;
    let mut in_part = false;
    // The modifier whose part is being read.
    let mut modifier: Option<ModifierSettings> = None;
    // The height range being read, and the setting of the `<option>`
    // element being read with its text so far.
    let mut range: Option<RangeSettings> = None;
    let mut option: Option<(String, String)> = None;
    let mut reader = quick_xml::Reader::from_str(text);
    loop {
        let event = reader.read_event().map_err(|e| ThreeMfError::Xml {
            part: PLATE_PART.to_string(),
            message: e.to_string(),
        })?;
        match event {
            Event::Start(element) => match element.local_name().into_inner() {
                "object" => {
                    let [id] = attributes(&element, ["id"]);
                    current =
                        id.and_then(|id| id.trim().parse::<u32>().ok())
                            .map(|id| ObjectSettings {
                                id,
                                ..ObjectSettings::default()
                            });
                    in_part = false;
                    range = None;
                    modifier = None;
                }
                "part" => {
                    in_part = true;
                    let [id, subtype] = attributes(&element, ["id", "subtype"]);
                    count_support_part(current.as_mut(), subtype.as_deref());
                    modifier = id
                        .and_then(|id| id.trim().parse::<u32>().ok())
                        .filter(|_| subtype.as_deref() == Some("modifier_part"))
                        .map(|id| ModifierSettings {
                            id,
                            ..ModifierSettings::default()
                        });
                }
                "range" if current.is_some() && !in_part => {
                    let [min, max] = attributes(&element, ["min_z", "max_z"]);
                    let height = |text: Option<String>| {
                        text.and_then(|t| t.trim().parse::<f64>().ok())
                            .unwrap_or(f64::NAN)
                    };
                    range = Some(RangeSettings {
                        min_z: height(min),
                        max_z: height(max),
                        values: Vec::new(),
                    });
                }
                "option" if range.is_some() => {
                    let [key] = attributes(&element, ["opt_key"]);
                    option = key.map(|key| (key, String::new()));
                }
                _ => {}
            },
            Event::Text(text) => {
                if let Some((_, value)) = option.as_mut() {
                    value.push_str(&text.xml_content(quick_xml::XmlVersion::Implicit1_0));
                }
            }
            // A part written as an empty element has no settings.
            Event::Empty(element) if element.local_name().into_inner() == "part" => {
                let [subtype] = attributes(&element, ["subtype"]);
                count_support_part(current.as_mut(), subtype.as_deref());
            }
            Event::Empty(element) if element.local_name().into_inner() == "metadata" => {
                let Some(object) = current.as_mut() else {
                    continue;
                };
                let [key, value] = attributes(&element, ["key", "value"]);
                let (Some(key), Some(value)) = (key, value) else {
                    continue;
                };
                if let Some(range) = range.as_mut() {
                    if !NOT_SETTINGS.contains(&key.as_str()) {
                        range.values.push((key, value));
                    }
                } else if key == "name" && !in_part {
                    object.name = Some(value);
                } else if let Some(modifier) = modifier.as_mut().filter(|_| in_part) {
                    if key == "name" {
                        modifier.name = Some(value);
                    } else if !NOT_SETTINGS.contains(&key.as_str()) {
                        modifier.values.push((key, value));
                    }
                } else if NOT_SETTINGS.contains(&key.as_str()) {
                    // Describes the object or part.
                } else if !in_part {
                    object.values.push((key, value));
                } else if !object.part_keys.contains(&key) {
                    object.part_keys.push(key);
                }
            }
            Event::End(element) => match element.local_name().into_inner() {
                "object" => {
                    if let Some(object) = current.take()
                        && !(object.values.is_empty()
                            && object.part_keys.is_empty()
                            && object.modifiers.is_empty()
                            && object.ranges.is_empty()
                            && object.support_parts == 0)
                    {
                        objects.push(object);
                    }
                }
                "part" => {
                    in_part = false;
                    if let (Some(object), Some(modifier)) = (current.as_mut(), modifier.take())
                        && !modifier.values.is_empty()
                    {
                        object.modifiers.push(modifier);
                    }
                }
                "range" => {
                    if let (Some(object), Some(range)) = (current.as_mut(), range.take()) {
                        object.ranges.push(range);
                    }
                }
                "option" => {
                    if let (Some(range), Some((key, value))) = (range.as_mut(), option.take()) {
                        range.values.push((key, value.trim().to_string()));
                    }
                }
                _ => {}
            },
            Event::Eof => break,
            _ => {}
        }
    }
    Ok(objects)
}

/// Counts a part of `subtype` for `object` if it is a support blocker or
/// enforcer.
fn count_support_part(object: Option<&mut ObjectSettings>, subtype: Option<&str>) {
    if let (Some(object), Some("support_blocker" | "support_enforcer")) = (object, subtype) {
        object.support_parts += 1;
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use crate::write_package;

    const MODEL_SETTINGS: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<config>
  <object id="3">
    <metadata key="name" value="Body &amp; lid"/>
    <metadata key="extruder" value="1"/>
    <metadata key="sparse_infill_density" value="40%"/>
    <metadata key="brim_type" value="no_brim"/>
    <metadata face_count="12"/>
    <part id="1" subtype="normal_part">
      <metadata key="name" value="Body"/>
      <metadata key="matrix" value="1 0 0 0 0 1 0 0 0 0 1 0 0 0 0 1"/>
      <metadata key="source_in_meters" value="1"/>
      <mesh_stat face_count="12"/>
    </part>
    <part id="2" subtype="modifier_part">
      <metadata key="name" value="Modifier"/>
      <metadata key="wall_loops" value="5"/>
    </part>
    <part id="7" subtype="negative_part">
      <metadata key="name" value="Hole"/>
      <metadata key="extruder" value="1"/>
    </part>
  </object>
  <object id="4">
    <metadata key="name" value="Plain"/>
    <metadata key="extruder" value="2"/>
  </object>
  <object id="5">
    <metadata key="name" value="Ranged"/>
    <layer_config_ranges>
      <range min_z="10" max_z="20.5">
        <metadata key="extruder" value="1"/>
        <metadata key="sparse_infill_density" value="100%"/>
        <metadata key="layer_height" value="0.1"/>
      </range>
      <range min_z="25" max_z="30">
        <option opt_key="wall_loops">4</option>
      </range>
      <range max_z="40"/>
    </layer_config_ranges>
  </object>
  <object id="6">
    <metadata key="extruder" value="2"/>
  </object>
  <plate>
    <metadata key="plater_id" value="1"/>
    <model_instance>
      <metadata key="object_id" value="3"/>
    </model_instance>
  </plate>
</config>
"#;

    #[test]
    fn layer_profiles_go_to_the_objects_by_their_order() {
        let text = "object_id=2|0;0.2;0.2;0.2;0.2;0.1;5;0.3\nobject_id=7|0;0.2\n";
        let profiles = layer_profiles(text, &[4, 9]);
        assert_eq!(profiles.len(), 1);
        assert_eq!(profiles[&9], [(0.0, 0.2), (0.2, 0.2), (5.0, 0.3)]);
    }

    #[test]
    fn project_and_object_settings_are_read() {
        let bytes = write_package(&[
            (PROJECT_CONFIG_PART, "{ \"layer_height\": \"0.16\" }"),
            (PLATE_PART, MODEL_SETTINGS),
        ])
        .unwrap();
        let read = read_project_settings(&bytes).unwrap();
        assert_eq!(
            read.config.as_deref(),
            Some("{ \"layer_height\": \"0.16\" }")
        );
        // Objects 4 and 6 set nothing and are left out.
        assert_eq!(read.objects.len(), 2);
        assert_eq!(
            read.objects[..1],
            [ObjectSettings {
                id: 3,
                name: Some("Body & lid".into()),
                values: vec![
                    ("sparse_infill_density".into(), "40%".into()),
                    ("brim_type".into(), "no_brim".into()),
                ],
                part_keys: Vec::new(),
                modifiers: vec![ModifierSettings {
                    id: 2,
                    name: Some("Modifier".into()),
                    values: vec![("wall_loops".into(), "5".into())],
                }],
                ranges: Vec::new(),
                support_parts: 0,
            }]
        );
        assert_eq!(read.object(3).map(|o| o.values.len()), Some(2));
        assert!(read.object(4).is_none());
        // Object 5 sets nothing but has height ranges; the empty range is
        // left out.
        let ranged = read.object(5).unwrap();
        assert!(ranged.values.is_empty());
        assert_eq!(
            ranged.ranges,
            [
                RangeSettings {
                    min_z: 10.0,
                    max_z: 20.5,
                    values: vec![
                        ("sparse_infill_density".into(), "100%".into()),
                        ("layer_height".into(), "0.1".into()),
                    ],
                },
                RangeSettings {
                    min_z: 25.0,
                    max_z: 30.0,
                    values: vec![("wall_loops".into(), "4".into())],
                },
            ]
        );
    }

    #[test]
    fn objects_with_support_blockers_or_enforcers_are_kept() {
        // Object 1 sets nothing but has a blocker and an enforcer, one of
        // them written as an empty element; object 2 has a negative part.
        let text = concat!(
            "<config><object id=\"1\"><metadata key=\"name\" value=\"a\"/>",
            "<part id=\"2\" subtype=\"support_blocker\"><metadata key=\"name\" value=\"b\"/></part>",
            "<part id=\"3\" subtype=\"support_enforcer\"/>",
            "</object><object id=\"4\"><part id=\"5\" subtype=\"negative_part\"/></object></config>"
        );
        let bytes = write_package(&[(PLATE_PART, text)]).unwrap();
        let read = read_project_settings(&bytes).unwrap();
        assert_eq!(read.objects.len(), 1);
        assert_eq!(read.objects[0].id, 1);
        assert_eq!(read.objects[0].support_parts, 2);
        assert!(read.objects[0].values.is_empty());
    }

    #[test]
    fn files_without_settings_give_none() {
        let bytes = crate::write_3mf(&slicer_core::Mesh::cuboid(1.0, 1.0, 1.0)).unwrap();
        let read = read_project_settings(&bytes).unwrap();
        assert!(read.is_empty());
    }

    #[test]
    fn broken_files_give_errors() {
        assert!(matches!(
            read_project_settings(b"not a zip"),
            Err(ThreeMfError::Archive(_))
        ));
        let bytes = write_package(&[(PLATE_PART, "<config><object id=\"1\"></config>")]).unwrap();
        assert!(matches!(
            read_project_settings(&bytes),
            Err(ThreeMfError::Xml { .. })
        ));
        // Damaged packages fail or read, but never panic.
        let original = write_package(&[
            (PROJECT_CONFIG_PART, "{ \"layer_height\": \"0.16\" }"),
            (PLATE_PART, MODEL_SETTINGS),
        ])
        .unwrap();
        let mut state = 0x2545_f491_4f6c_dd1d;
        for _ in 0..300 {
            let _ = read_project_settings(&crate::mutate(&original, &mut state));
        }
    }

    #[test]
    fn plates_are_read_with_their_settings() {
        let text = r#"<?xml version="1.0" encoding="UTF-8"?>
<config>
  <object id="2">
    <metadata key="name" value="Body"/>
    <metadata key="plater_id" value="9"/>
  </object>
  <plate>
    <metadata key="plater_id" value="3"/>
    <metadata key="plater_name" value="Jewel &amp; Co"/>
    <metadata key="print_sequence" value="by object"/>
    <metadata key="spiral_mode" value="true"/>
    <model_instance>
      <metadata key="object_id" value="2"/>
      <metadata key="instance_id" value="0"/>
      <metadata key="plater_name" value="Not the plate"/>
    </model_instance>
  </plate>
  <plate>
    <metadata key="plater_id" value="1"/>
    <metadata key="spiral_mode" value="false"/>
  </plate>
  <plate>
    <metadata key="plater_name" value="No number"/>
  </plate>
  <plate>
    <metadata key="plater_id" value="x"/>
  </plate>
</config>
"#;
        let bytes = write_package(&[(PLATE_PART, text)]).unwrap();
        let plates = read_plates(&bytes).unwrap();
        // The plates without a valid number are left out.
        assert_eq!(
            plates,
            [
                PlateInfo {
                    id: 3,
                    name: "Jewel & Co".into(),
                    spiral: Some(true),
                    print_sequence: Some("by object".into()),
                },
                PlateInfo {
                    id: 1,
                    name: String::new(),
                    spiral: Some(false),
                    print_sequence: None,
                },
            ]
        );
        // A file without the part has no plates.
        let plain = crate::write_3mf(&slicer_core::Mesh::cuboid(1.0, 1.0, 1.0)).unwrap();
        assert!(read_plates(&plain).unwrap().is_empty());
        assert!(matches!(
            read_plates(b"not a zip"),
            Err(ThreeMfError::Archive(_))
        ));
    }

    #[test]
    fn layer_gcode_is_read_per_plate() {
        let text = r##"<?xml version="1.0" encoding="utf-8"?>
<custom_gcodes_per_layer>
<plate>
<plate_info id="1"/>
<layer top_z="1" type="1" extruder="1" color="" extra="" gcode="M400 U1"/>
<mode value="SingleExtruder"/>
</plate>
<plate>
<plate_info id="2"/>
<layer top_z="0.30000001192092896" type="2" extruder="2" color="#161616" extra="" gcode="tool_change"/>
<layer top_z="nan" type="1"/>
</plate>
</custom_gcodes_per_layer>"##;
        let found = layer_gcode(text).unwrap();
        assert_eq!(found.len(), 2);
        assert_eq!(
            (found[0].plate, found[0].top_z, found[0].kind),
            (1, 1.0, LayerGcode::PAUSE)
        );
        assert_eq!(
            (found[1].plate, found[1].kind, found[1].extruder),
            (2, 2, 2)
        );
        assert!((found[1].top_z - 0.3).abs() < 1e-6);
    }
}
