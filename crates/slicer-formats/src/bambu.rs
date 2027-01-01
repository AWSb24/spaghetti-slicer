//! Sliced project file for Bambu Lab printers (`.gcode.3mf`).
//!
//! The container was worked out from files written by Bambu Studio: a 3MF
//! package that carries the G-code of a plate, its MD5 checksum and a few
//! small description files. Which of these the printer needs is not known.
//! The picture of the plate is `Metadata/plate_1.png` (with a small one,
//! `Metadata/plate_1_small.png`), referenced as in the project files a
//! user saved: as the package thumbnail of the 3MF/OPC format, as the
//! covers of the Bambu Lab relationship types and in
//! `model_settings.config`. Printer, nozzle, plate and filaments are named
//! in `Metadata/project_settings.config` and `Metadata/plate_1.json`, which
//! the printer shows and checks before a print; without them an X1 Carbon showed an unknown plate and nozzle,
//! warned that the nozzle does not match and offered no mapping of the
//! filaments to the AMS. A file with the same tool change written by this
//! writer did not change colour on an X1 Carbon while Bambu Studio's did;
//! the G-code commands matched, so the G-code now sits in a header and an
//! executable block as in Bambu Studio's files, and the settings name the
//! one extruder with several filaments as Bambu Studio does.
//!
//! With only those settings an X1 Carbon still offered no choice of AMS
//! slots. It did with all settings of a Bambu Studio export in the file, so
//! for that printer all of them are written (`bambu_x1c_settings.json`).
//! Apart from what names the print they are Bambu Studio's values, not those
//! this print was sliced with; the printer runs the G-code.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use slicer_printers::Printer;

use crate::threemf::{ThreeMfError, write_binary_package};

/// Size in pixels of [`PrintInfo::thumbnail`], as in the files a user saved.
pub const PLATE_THUMBNAIL_SIZE: u32 = 512;
/// Size in pixels of [`PrintInfo::thumbnail_small`].
pub const PLATE_THUMBNAIL_SMALL_SIZE: u32 = 128;

/// The version of Bambu Studio whose description files these follow,
/// in its own form, for the `X-BBL-Client-Version` of `slice_info.config`.
/// The printers read from it what a file can do; an empty one leaves out
/// the choice of AMS spools on the printer.
// ponytail: the version of Bambu Studio's source the attributes were
// taken from (src/libslic3r/Format/bbs_3mf.cpp, tag v02.09.02.62, commit
// 23a33758933e712c6041e1f8f135f7d6b50004aa, AGPL-3.0); newer printer
// firmware may expect more, which only a print on the printer shows.
const BAMBU_STUDIO_VERSION: &str = "02.09.02.62";

/// What the description files say about a print.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PrintInfo {
    /// Estimated print time in seconds.
    pub seconds: f64,
    /// Filament used, in grams.
    pub weight_g: f64,
    /// Filament used, in metres.
    pub filament_m: f64,
    /// Number of layers.
    pub layers: usize,
    /// Nozzle diameter in millimetres.
    pub nozzle_diameter: f64,
    /// Picture of the plate as PNG, [`PLATE_THUMBNAIL_SIZE`] pixels square;
    /// empty for none.
    pub thumbnail: Vec<u8>,
    /// Smaller picture of the plate as PNG,
    /// [`PLATE_THUMBNAIL_SMALL_SIZE`] pixels square; empty for none.
    pub thumbnail_small: Vec<u8>,
    /// The filaments the print uses; empty for one white PLA filament with
    /// all of [`PrintInfo::filament_m`] and [`PrintInfo::weight_g`].
    pub filaments: Vec<Filament>,
    /// Which filaments the layers use, as runs of layers
    /// ([`layer_filament_ranges`]); empty for the first filament on every
    /// layer.
    pub layer_filaments: Vec<LayerFilaments>,
    /// The printer the print is sliced for.
    pub machine: Machine,
}

/// The printer a print is sliced for, as the description files name it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Machine {
    /// Maker and model, such as `Bambu Lab X1 Carbon`; empty for none.
    pub model: String,
    /// Material of the nozzle as these files name it, such as
    /// `hardened_steel`; empty for none.
    pub nozzle_type: String,
    /// Build plate as these files name it, such as `textured_plate`; empty
    /// for none.
    pub bed_type: String,
    /// What the slots of the AMS hold, the first one first, as far as it is
    /// known. The printer shows the slots a print does not use from these.
    pub slots: Vec<Slot>,
}

/// The filament in a slot of the AMS.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Slot {
    /// Kind, such as `PLA`.
    pub kind: String,
    /// Colour as `#RRGGBB`.
    pub colour: String,
}

impl Machine {
    /// The Bambu Lab printer preset of the model with a nozzle of
    /// `diameter` millimetres; `None` for other printers.
    fn preset(&self, diameter: f64) -> Option<Printer> {
        let entry = slicer_printers::find(&self.model, diameter)
            // A nozzle Bambu Studio has no preset for.
            .or_else(|| slicer_printers::find(&self.model, 0.4))?;
        (entry.0 == "BBL").then(|| slicer_printers::printer(&entry.1))?
    }

    /// The extruder the filaments print with, counted from 1: the main one
    /// of a printer with two nozzles.
    // ponytail: all on one nozzle; binding filaments to nozzles needs the
    // writer to know about them.
    fn main_extruder(&self, diameter: f64) -> String {
        (self.preset(diameter))
            .filter(|preset| {
                matches!(preset.config.get("nozzle_diameter"), Some(Value::Array(v)) if v.len() > 1)
            })
            .and_then(|preset| preset.text("master_extruder_id").map(str::to_owned))
            .unwrap_or_else(|| "1".to_owned())
    }

    /// The name of the plate in the settings file, such as `Textured PEI
    /// Plate`; `None` for no or an unknown plate.
    fn plate_name(&self) -> Option<&'static str> {
        Some(match self.bed_type.as_str() {
            "cool_plate" => "Cool Plate",
            "eng_plate" => "Engineering Plate",
            "hot_plate" => "High Temp Plate",
            "textured_plate" => "Textured PEI Plate",
            _ => return None,
        })
    }
}

/// The identifier of the generic filament of a kind, by which the printer
/// matches a filament to a spool in the AMS; `None` for kinds not known
/// here.
fn filament_id(kind: &str) -> Option<&'static str> {
    Some(match kind {
        "PLA" => "GFL99",
        "PETG" => "GFG99",
        _ => return None,
    })
}

/// `text` as the content of a JSON string.
fn json_text(text: &str) -> String {
    let mut out = String::new();
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if u32::from(c) < 0x20 => out.push_str(&format!("\\u{:04x}", u32::from(c))),
            c => out.push(c),
        }
    }
    out
}

/// A JSON list of strings.
fn json_list<S: AsRef<str>>(items: &[S]) -> String {
    let items: Vec<String> = items
        .iter()
        .map(|item| format!("\"{}\"", json_text(item.as_ref())))
        .collect();
    format!("[{}]", items.join(", "))
}

/// A run of layers that use the same filaments, one
/// `<layer_filament_list>` of `Metadata/slice_info.config`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LayerFilaments {
    /// The filaments, counted from 0 (extruder `T0` is 0), ascending.
    pub filaments: Vec<u32>,
    /// The first layer of the run, counted from 0.
    pub first: usize,
    /// The last layer of the run, counted from 0.
    pub last: usize,
}

/// Runs of layers with the same filaments, from the filaments of every
/// layer (`layers[i]` those of layer `i`, ascending). A layer that uses
/// none belongs to the run before it (the first run for layers at the
/// start), so the runs cover every layer without gaps.
pub fn layer_filament_ranges(layers: &[Vec<u32>]) -> Vec<LayerFilaments> {
    let mut runs: Vec<LayerFilaments> = Vec::new();
    for (index, used) in layers.iter().enumerate() {
        match runs.last_mut() {
            Some(run) if used.is_empty() || *used == run.filaments => run.last = index,
            _ if used.is_empty() => {}
            _ => runs.push(LayerFilaments {
                filaments: used.clone(),
                first: index,
                last: index,
            }),
        }
    }
    if let Some(run) = runs.first_mut() {
        run.first = 0;
    }
    runs
}

/// One filament of a print, as the description files list it.
#[derive(Debug, Clone, PartialEq)]
pub struct Filament {
    /// Number of the filament, counted from 1 (extruder `T0` is 1).
    pub id: u32,
    /// Kind, such as `PLA`. Must not need escaping in XML: letters, digits,
    /// spaces and `+-_.` only (as `filament_type` allows).
    pub kind: String,
    /// Colour as `#RRGGBB`.
    pub colour: String,
    /// Filament used, in metres.
    pub used_m: f64,
    /// Filament used, in grams.
    pub used_g: f64,
}

impl PrintInfo {
    /// [`PrintInfo::filaments`], or the one white PLA filament it stands
    /// for when empty.
    fn filament_list(&self) -> Vec<Filament> {
        if !self.filaments.is_empty() {
            return self.filaments.clone();
        }
        vec![Filament {
            id: 1,
            kind: "PLA".to_owned(),
            colour: "#FFFFFF".to_owned(),
            used_m: self.filament_m,
            used_g: self.weight_g,
        }]
    }
}

/// Sine-derived constants of MD5 (RFC 1321).
const MD5_K: [u32; 64] = [
    0xd76aa478, 0xe8c7b756, 0x242070db, 0xc1bdceee, 0xf57c0faf, 0x4787c62a, 0xa8304613, 0xfd469501,
    0x698098d8, 0x8b44f7af, 0xffff5bb1, 0x895cd7be, 0x6b901122, 0xfd987193, 0xa679438e, 0x49b40821,
    0xf61e2562, 0xc040b340, 0x265e5a51, 0xe9b6c7aa, 0xd62f105d, 0x02441453, 0xd8a1e681, 0xe7d3fbc8,
    0x21e1cde6, 0xc33707d6, 0xf4d50d87, 0x455a14ed, 0xa9e3e905, 0xfcefa3f8, 0x676f02d9, 0x8d2a4c8a,
    0xfffa3942, 0x8771f681, 0x6d9d6122, 0xfde5380c, 0xa4beea44, 0x4bdecfa9, 0xf6bb4b60, 0xbebfbc70,
    0x289b7ec6, 0xeaa127fa, 0xd4ef3085, 0x04881d05, 0xd9d4d039, 0xe6db99e5, 0x1fa27cf8, 0xc4ac5665,
    0xf4292244, 0x432aff97, 0xab9423a7, 0xfc93a039, 0x655b59c3, 0x8f0ccc92, 0xffeff47d, 0x85845dd1,
    0x6fa87e4f, 0xfe2ce6e0, 0xa3014314, 0x4e0811a1, 0xf7537e82, 0xbd3af235, 0x2ad7d2bb, 0xeb86d391,
];
/// Rotation amounts of the four rounds of MD5.
const MD5_S: [[u32; 4]; 4] = [
    [7, 12, 17, 22],
    [5, 9, 14, 20],
    [4, 11, 16, 23],
    [6, 10, 15, 21],
];

/// MD5 checksum as upper-case hexadecimal text, as the container stores it.
/// Written out here to avoid a dependency for a checksum that is not used
/// for security.
fn md5_hex(data: &[u8]) -> String {
    let mut state: [u32; 4] = [0x6745_2301, 0xefcd_ab89, 0x98ba_dcfe, 0x1032_5476];
    let mut message = data.to_vec();
    message.push(0x80);
    while message.len() % 64 != 56 {
        message.push(0);
    }
    message.extend((data.len() as u64).wrapping_mul(8).to_le_bytes());
    for block in message.as_chunks::<64>().0 {
        let mut words = [0u32; 16];
        for (word, bytes) in words.iter_mut().zip(block.as_chunks::<4>().0) {
            *word = u32::from_le_bytes(*bytes);
        }
        let [mut a, mut b, mut c, mut d] = state;
        for i in 0..64 {
            let (mix, index) = match i / 16 {
                0 => ((b & c) | (!b & d), i),
                1 => ((d & b) | (!d & c), (5 * i + 1) % 16),
                2 => (b ^ c ^ d, (3 * i + 5) % 16),
                _ => (c ^ (b | !d), (7 * i) % 16),
            };
            let sum = a
                .wrapping_add(mix)
                .wrapping_add(MD5_K[i])
                .wrapping_add(words[index]);
            (a, d, c) = (d, c, b);
            b = b.wrapping_add(sum.rotate_left(MD5_S[i / 16][i % 4]));
        }
        for (total, value) in state.iter_mut().zip([a, b, c, d]) {
            *total = total.wrapping_add(value);
        }
    }
    state
        .iter()
        .flat_map(|word| word.to_le_bytes())
        .map(|byte| format!("{byte:02X}"))
        .collect()
}

/// Packs G-code into a sliced project file with one plate.
pub fn write_gcode_3mf(gcode: &str, info: &PrintInfo) -> Result<Vec<u8>, ThreeMfError> {
    const XML: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n";
    const LARGE: &str = "Metadata/plate_1.png";
    const SMALL: &str = "Metadata/plate_1_small.png";
    let content_types = format!(
        "{XML}<Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\">\n <Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/>\n <Default Extension=\"model\" ContentType=\"application/vnd.ms-package.3dmanufacturing-3dmodel+xml\"/>\n <Default Extension=\"png\" ContentType=\"image/png\"/>\n <Default Extension=\"gcode\" ContentType=\"text/x.gcode\"/>\n</Types>\n"
    );
    let mut rels = format!(
        "{XML}<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">\n <Relationship Target=\"/3D/3dmodel.model\" Id=\"rel-1\" Type=\"http://schemas.microsoft.com/3dmanufacturing/2013/01/3dmodel\"/>\n"
    );
    let mut thumbnail_file = String::new();
    if !info.thumbnail.is_empty() {
        rels.push_str(&format!(
            " <Relationship Target=\"/{LARGE}\" Id=\"rel-2\" Type=\"http://schemas.openxmlformats.org/package/2006/relationships/metadata/thumbnail\"/>\n <Relationship Target=\"/{LARGE}\" Id=\"rel-4\" Type=\"http://schemas.bambulab.com/package/2021/cover-thumbnail-middle\"/>\n"
        ));
        thumbnail_file = format!("    <metadata key=\"thumbnail_file\" value=\"{LARGE}\"/>\n");
    }
    if !info.thumbnail_small.is_empty() {
        rels.push_str(&format!(
            " <Relationship Target=\"/{SMALL}\" Id=\"rel-5\" Type=\"http://schemas.bambulab.com/package/2021/cover-thumbnail-small\"/>\n"
        ));
    }
    rels.push_str("</Relationships>\n");
    // The model part is required by the 3MF format; the geometry itself is
    // not needed to print.
    let model = format!(
        "{XML}<model unit=\"millimeter\" xml:lang=\"en-US\" xmlns=\"http://schemas.microsoft.com/3dmanufacturing/core/2015/02\">\n <metadata name=\"Application\">spaghetti-slicer-{}</metadata>\n <resources/>\n <build/>\n</model>\n",
        env!("CARGO_PKG_VERSION")
    );
    let settings_rels = format!(
        "{XML}<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">\n <Relationship Target=\"/Metadata/plate_1.gcode\" Id=\"rel-1\" Type=\"http://schemas.bambulab.com/package/2021/gcode\"/>\n</Relationships>\n"
    );
    // Every filament up to the highest one prints with the one nozzle,
    // none bound to it.
    let count = filament_columns(info)[0].len();
    let main = info.machine.main_extruder(info.nozzle_diameter);
    let filament_maps = vec![main.as_str(); count].join(" ");
    let limit_maps = vec!["0"; count].join(" ");
    let model_settings = format!(
        "{XML}<config>\n  <plate>\n    <metadata key=\"plater_id\" value=\"1\"/>\n    <metadata key=\"plater_name\" value=\"\"/>\n    <metadata key=\"locked\" value=\"false\"/>\n    <metadata key=\"filament_map_mode\" value=\"Auto For Flush\"/>\n    <metadata key=\"filament_maps\" value=\"{filament_maps}\"/>\n    <metadata key=\"filament_volume_maps\" value=\"{limit_maps}\"/>\n    <metadata key=\"gcode_file\" value=\"Metadata/plate_1.gcode\"/>\n{thumbnail_file}  </plate>\n</config>\n"
    );
    let filaments: String = info
        .filament_list()
        .iter()
        .map(|f| {
            let tray = filament_id(&f.kind)
                .map(|id| format!(" tray_info_idx=\"{id}\""))
                .unwrap_or_default();
            format!(
                "    <filament id=\"{}\"{tray} type=\"{}\" color=\"{}\" used_m=\"{:.2}\" used_g=\"{:.2}\" group_id=\"0\" nozzle_diameter=\"{:.2}\" volume_type=\"Standard\" used_for_object=\"true\" used_for_support=\"false\" directly_used=\"true\"/>\n",
                f.id, f.kind, f.colour, f.used_m, f.used_g, info.nozzle_diameter
            )
        })
        .collect();
    // One list per run of layers with the same filaments: the filaments
    // counted from 0, separated by spaces, and the first and last layer.
    // ponytail: the shape follows the one list this writer always wrote; no
    // saved `.gcode.3mf` with several filaments was at hand to compare, so
    // a run that comes back later gets a list of its own instead of a
    // second range in the same one.
    let runs = if info.layer_filaments.is_empty() {
        vec![LayerFilaments {
            filaments: vec![0],
            first: 0,
            last: info.layers.saturating_sub(1),
        }]
    } else {
        info.layer_filaments.clone()
    };
    let layer_lists: String = runs
        .iter()
        .map(|run| {
            let list: Vec<String> = run.filaments.iter().map(u32::to_string).collect();
            format!(
                "      <layer_filament_list filament_list=\"{}\" layer_ranges=\"{} {}\" />\n",
                list.join(" "),
                run.first,
                run.last
            )
        })
        .collect();
    let model_id = info
        .machine
        .preset(info.nozzle_diameter)
        .filter(|preset| !preset.model_id.is_empty())
        .map(|preset| {
            format!(
                "    <metadata key=\"printer_model_id\" value=\"{}\"/>\n",
                preset.model_id
            )
        })
        .unwrap_or_default();
    // As Bambu Studio writes them: one direct drive extruder (type 0) with a
    // standard nozzle (volume type 0), no timelapse and no pauses. Objects
    // are not listed and not labelled, so the printer cannot skip one.
    let slice_info = format!(
        "{XML}<config>\n  <header>\n    <header_item key=\"X-BBL-Client-Type\" value=\"slicer\"/>\n    <header_item key=\"X-BBL-Client-Version\" value=\"{BAMBU_STUDIO_VERSION}\"/>\n  </header>\n  <plate>\n    <metadata key=\"index\" value=\"1\"/>\n    <metadata key=\"extruder_type\" value=\"0\"/>\n    <metadata key=\"nozzle_volume_type\" value=\"0\"/>\n{model_id}    <metadata key=\"nozzle_diameters\" value=\"{}\"/>\n    <metadata key=\"timelapse_type\" value=\"0\"/>\n    <metadata key=\"prediction\" value=\"{:.0}\"/>\n    <metadata key=\"weight\" value=\"{:.2}\"/>\n    <metadata key=\"pause_count\" value=\"0\"/>\n    <metadata key=\"outside\" value=\"false\"/>\n    <metadata key=\"support_used\" value=\"false\"/>\n    <metadata key=\"label_object_enabled\" value=\"false\"/>\n    <metadata key=\"support_material_on_wipe_tower\" value=\"false\"/>\n    <metadata key=\"enable_filament_dynamic_map\" value=\"false\"/>\n    <metadata key=\"has_filament_switcher\" value=\"false\"/>\n    <metadata key=\"multi_nozzle_diameter_mode\" value=\"0\"/>\n    <metadata key=\"filament_maps\" value=\"{filament_maps}\"/>\n    <metadata key=\"limit_filament_maps\" value=\"{limit_maps}\"/>\n{filaments}    <nozzle id=\"0\" extruder_id=\"{main}\" nozzle_diameter=\"{}\" volume_type=\"Standard\"/>\n    <layer_filament_lists>\n{layer_lists}    </layer_filament_lists>\n  </plate>\n</config>\n",
        info.nozzle_diameter, info.seconds, info.weight_g, info.nozzle_diameter,
    );
    let project_settings =
        project_settings(info).map_err(|e| ThreeMfError::Archive(e.to_string()))?;
    let plate_json = plate_json(info);
    let sequence = filament_sequence(info);
    let gcode = with_blocks(gcode, info);
    let checksum = md5_hex(gcode.as_bytes());
    let mut parts: Vec<(&str, &[u8])> = vec![
        ("[Content_Types].xml", content_types.as_bytes()),
        ("_rels/.rels", rels.as_bytes()),
        ("3D/3dmodel.model", model.as_bytes()),
        ("Metadata/plate_1.gcode", gcode.as_bytes()),
        ("Metadata/plate_1.gcode.md5", checksum.as_bytes()),
        (
            "Metadata/_rels/model_settings.config.rels",
            settings_rels.as_bytes(),
        ),
        ("Metadata/model_settings.config", model_settings.as_bytes()),
        ("Metadata/slice_info.config", slice_info.as_bytes()),
        (
            "Metadata/project_settings.config",
            project_settings.as_bytes(),
        ),
        ("Metadata/plate_1.json", plate_json.as_bytes()),
        ("Metadata/filament_sequence.json", sequence.as_bytes()),
    ];
    for (name, png) in [(LARGE, &info.thumbnail), (SMALL, &info.thumbnail_small)] {
        if !png.is_empty() {
            parts.push((name, png));
        }
    }
    write_binary_package(&parts)
}

/// The G-code as Bambu Studio lays it out in the container: a header block
/// with the figures of the print, then the commands in an executable block.
/// The header says which filaments the plate uses (`; filament: 1,4`).
// ponytail: only the header lines that can be worked out from `PrintInfo`;
// Bambu Studio also writes the volumes, densities, the highest Z and a
// block with all its settings, which the printer was not seen to need.
fn with_blocks(gcode: &str, info: &PrintInfo) -> String {
    let used = info.filament_list();
    let column =
        |value: &dyn Fn(&Filament) -> String| used.iter().map(value).collect::<Vec<_>>().join(",");
    format!(
        "; HEADER_BLOCK_START\n; Spaghetti Slicer {}\n; total estimated time: {}\n; total layer number: {}\n; total filament length [mm] : {}\n; total filament weight [g] : {}\n; filament: {}\n; HEADER_BLOCK_END\n\n; EXECUTABLE_BLOCK_START\n{gcode}{}; EXECUTABLE_BLOCK_END\n",
        env!("CARGO_PKG_VERSION"),
        duration(info.seconds),
        info.layers,
        column(&|f| format!("{:.2}", f.used_m * 1000.0)),
        column(&|f| format!("{:.2}", f.used_g)),
        column(&|f| f.id.to_string()),
        if gcode.ends_with('\n') || gcode.is_empty() {
            ""
        } else {
            "\n"
        },
    )
}

/// Seconds as Bambu Studio writes a time, such as `1h 2m 3s` or `19m 49s`.
fn duration(seconds: f64) -> String {
    let total = seconds.max(0.0).round() as u64;
    let (h, m, s) = (total / 3600, total / 60 % 60, total % 60);
    match (h, m) {
        (0, 0) => format!("{s}s"),
        (0, _) => format!("{m}m {s}s"),
        _ => format!("{h}h {m}m {s}s"),
    }
}

/// The filaments by number, counted from 1 up to the highest one used:
/// kind, colour and identifier of each. A number the print does not use
/// has what [`Machine::slots`] says is in its slot, or repeats the first
/// filament.
fn filament_columns(info: &PrintInfo) -> [Vec<String>; 3] {
    let list = info.filament_list();
    let highest = list.iter().map(|f| f.id).max().unwrap_or(1);
    let mut columns = [Vec::new(), Vec::new(), Vec::new()];
    for id in 1..=highest {
        let used = list.iter().find(|f| f.id == id);
        let slot = info.machine.slots.get(id as usize - 1);
        let (kind, colour) = match (used, slot) {
            (Some(f), _) => (&f.kind, &f.colour),
            (None, Some(slot)) => (&slot.kind, &slot.colour),
            (None, None) => (&list[0].kind, &list[0].colour),
        };
        columns[0].push(kind.clone());
        columns[1].push(colour.clone());
        columns[2].push(filament_id(kind).unwrap_or_default().to_owned());
    }
    columns
}

/// The settings of an X1 Carbon as Bambu Studio exports them: those every
/// filament has one value of, and the others.
// ponytail: from one export of Bambu Studio 02.09.02.62 (0.4 mm nozzle,
// 0.20 mm Standard, Bambu PLA Basic), whose values come from
// resources/profiles/BBL (tag v02.09.02.62, commit
// 23a33758933e712c6041e1f8f135f7d6b50004aa, AGPL-3.0). Other printers
// need an export of their own; which of the keys the printer reads is not
// narrowed down.
const X1C_SETTINGS: &str = include_str!("bambu_x1c_settings.json");

/// The preset [`X1C_SETTINGS`] was saved from, which gets it as it is.
const TEMPLATE_PRESET: &str = "Bambu Lab X1 Carbon 0.4 nozzle";

/// The content of [`X1C_SETTINGS`].
#[derive(Deserialize)]
struct Template {
    per_filament: BTreeMap<String, String>,
    settings: BTreeMap<String, Value>,
}

/// All settings Bambu Studio writes into a project, for a print with `n`
/// filaments on `preset`. An X1 Carbon with a 0.4 mm nozzle gets
/// [`X1C_SETTINGS`] as they are. Every other printer gets its preset over
/// them: what no preset sets is a default of the program, the same for all.
fn full_settings(preset: &Printer, n: usize) -> Result<BTreeMap<String, Value>, serde_json::Error> {
    let template: Template = serde_json::from_str(X1C_SETTINGS)?;
    let mut settings = template.settings;
    let mut per_filament = template.per_filament;
    if preset.name != TEMPLATE_PRESET {
        for (key, value) in &preset.config {
            if let Some(filament) = per_filament.get_mut(key) {
                // Of the values for the kinds of extruder the first one.
                let first = match value {
                    Value::Array(values) => values.first(),
                    value => Some(value),
                };
                if let Some(text) = first.and_then(Value::as_str) {
                    *filament = written(key, text);
                }
                continue;
            }
            let list = settings.get(key).map_or_else(
                || slicer_printers::option_type(key).is_some_and(|t| t.ends_with('s')),
                Value::is_array,
            );
            let texts = |value: &Value| value.as_str().map(|text| written(key, text));
            let value = match value {
                Value::Array(values) if list => {
                    json!(values.iter().filter_map(texts).collect::<Vec<_>>())
                }
                Value::Array(values) => json!(values.first().and_then(texts).unwrap_or_default()),
                value if list => json!([texts(value).unwrap_or_default()]),
                value => json!(texts(value).unwrap_or_default()),
            };
            settings.insert(key.clone(), value);
        }
        settings.insert("print_settings_id".to_owned(), json!(preset.process));
        settings.insert("printer_settings_id".to_owned(), json!(preset.name));
        settings.insert("default_print_profile".to_owned(), json!(preset.process));
    }
    for (key, value) in per_filament {
        settings.insert(key, json!(vec![value; n]));
    }
    // The other settings of filaments that come one for each kind of
    // extruder: one for each filament, as the variants given say. Those the
    // device keeps about drying are of a fixed length.
    if preset.name != TEMPLATE_PRESET {
        for (key, value) in &mut settings {
            if key.starts_with("filament_")
                && !key.starts_with("filament_dev_")
                && let Value::Array(values) = value
                && let Some(first) = values.first().cloned()
            {
                *values = vec![first; n];
            }
        }
    }
    // From every filament to every other one, row by row.
    let flush: Vec<&str> = (0..n * n)
        .map(|i| if i / n == i % n { "0" } else { "280" })
        .collect();
    settings.insert("flush_volumes_matrix".to_owned(), json!(flush));
    settings.insert("flush_volumes_vector".to_owned(), json!(vec!["140"; 2 * n]));
    // One entry for the process, one per filament and one for the printer.
    for key in ["different_settings_to_system", "inherits_group"] {
        settings.insert(key.to_owned(), json!(vec![""; n + 2]));
    }
    Ok(settings)
}

/// A value as Bambu Studio writes a setting of its type into a project; the
/// presets are less strict.
fn written(key: &str, text: &str) -> String {
    let kind = slicer_printers::option_type(key).unwrap_or_default();
    match kind {
        "coPoint" => text.replace('x', ","),
        "coPercent" | "coPercents" if !text.ends_with('%') && text != "nil" => {
            format!("{}%", trimmed(text))
        }
        "coFloat" | "coFloats" => trimmed(text).to_owned(),
        _ => text.to_owned(),
    }
}

/// A number without zeros behind its decimal point, such as `1` for `1.0`.
fn trimmed(text: &str) -> &str {
    if text.contains('.') && text.parse::<f64>().is_ok() {
        text.trim_end_matches('0').trim_end_matches('.')
    } else {
        text
    }
}

/// `Metadata/project_settings.config`: the settings the printer reads, as
/// JSON in the names and form of the files a user saved, every value
/// text, those of the nozzle and the filaments as lists. For a Bambu Lab
/// printer they go over all the settings of its preset ([`full_settings`]).
fn project_settings(info: &PrintInfo) -> Result<String, serde_json::Error> {
    let [kinds, colours, ids] = filament_columns(info);
    let machine = &info.machine;
    let n = kinds.len();
    let preset = machine.preset(info.nozzle_diameter);
    let mut settings = match &preset {
        Some(preset) => full_settings(preset, n)?,
        None => BTreeMap::new(),
    };
    // A printer with two nozzles keeps what its preset says about them, and
    // all filaments are on its main one.
    let two_nozzles = preset.as_ref().is_some_and(|preset| {
        matches!(preset.config.get("nozzle_diameter"), Some(Value::Array(v)) if v.len() > 1)
    });
    let main = machine.main_extruder(info.nozzle_diameter);
    let mut set = |key: &str, value: Value| settings.insert(key.to_owned(), value);
    let d = info.nozzle_diameter.to_string();
    if !two_nozzles {
        set("nozzle_diameter", json!([d]));
    }
    if !machine.model.is_empty() {
        set("printer_model", json!(machine.model));
        set(
            "printer_settings_id",
            json!(format!("{} {d} nozzle", machine.model)),
        );
        set("printer_variant", json!(d));
    }
    if !machine.nozzle_type.is_empty() && !two_nozzles {
        set("nozzle_type", json!([machine.nozzle_type]));
    }
    if let Some(plate) = machine.plate_name() {
        set("curr_bed_type", json!(plate));
    }
    // One extruder with the filaments of the AMS, which Bambu Studio marks
    // as single extruder multi material; the map binds every filament to it.
    set("filament_map", json!(vec![&main; n]));
    set("filament_map_mode", json!("Auto For Flush"));
    set("single_extruder_multi_material", json!("1"));
    set("filament_type", json!(kinds));
    set("filament_colour", json!(colours));
    set("filament_ids", json!(ids));
    // The printer, its one extruder and the filament profiles, as Bambu
    // Studio names them.
    let suffix = (preset.as_ref()).and_then(|preset| preset.filament.split_once("@BBL "));
    let profiles: Vec<String> = kinds
        .iter()
        .map(|kind| match (filament_id(kind), suffix) {
            (Some(_), Some((_, suffix))) => format!("Generic {kind} @BBL {suffix}"),
            _ => String::new(),
        })
        .collect();
    let numbers: Vec<String> = (1..=n).map(|i| i.to_string()).collect();
    let variant = "Direct Drive Standard";
    set("filament_settings_id", json!(profiles));
    set("filament_vendor", json!(vec!["Generic"; n]));
    set("filament_self_index", json!(numbers));
    set("filament_extruder_variant", json!(vec![variant; n]));
    set("filament_nozzle_map", json!(vec!["1"; n]));
    let one_nozzle = [
        ("physical_extruder_map", "0"),
        ("extruder_type", "Direct Drive"),
        ("extruder_variant_list", variant),
        ("extruder_nozzle_count", "1"),
        ("extruder_max_nozzle_count", "1"),
        ("extruder_nozzle_diameter", &d),
        ("extruder_nozzle_volume_type", "Standard"),
        ("nozzle_volume_type", "Standard"),
        ("default_nozzle_volume_type", "Standard"),
        ("print_extruder_id", "1"),
        ("print_extruder_variant", variant),
        ("printer_extruder_id", "1"),
        ("printer_extruder_variant", variant),
    ];
    if !two_nozzles {
        for (key, value) in one_nozzle {
            set(key, json!([value]));
        }
        set("master_extruder_id", json!("1"));
    }
    set("printer_technology", json!("FFF"));
    set("from", json!("project"));
    set("name", json!("project_settings"));
    set("version", json!(BAMBU_STUDIO_VERSION));
    // As Bambu Studio writes it: four spaces, every list value on a line of
    // its own and CR LF. A line break inside a value is escaped.
    let mut out = Vec::new();
    let formatter = serde_json::ser::PrettyFormatter::with_indent(b"    ");
    settings.serialize(&mut serde_json::Serializer::with_formatter(
        &mut out, formatter,
    ))?;
    out.push(b'\n');
    Ok(String::from_utf8_lossy(&out).replace('\n', "\r\n"))
}

/// `Metadata/plate_1.json`: plate, nozzle and the filaments the plate
/// uses, with their colours and their numbers counted from 0. The printer
/// offers the AMS spools for exactly these.
fn plate_json(info: &PrintInfo) -> String {
    let used = info.filament_list();
    let colours: Vec<&str> = used.iter().map(|f| f.colour.as_str()).collect();
    let ids: Vec<String> = used.iter().map(|f| (f.id - 1).to_string()).collect();
    let first = info
        .layer_filaments
        .first()
        .and_then(|run| run.filaments.first())
        .copied()
        .unwrap_or(0);
    let bed = if info.machine.plate_name().is_some() {
        info.machine.bed_type.as_str()
    } else {
        ""
    };
    format!(
        "{{\"bed_type\": \"{bed}\", \"filament_colors\": {}, \"filament_ids\": [{}], \"first_extruder\": {first}, \"is_seq_print\": false, \"nozzle_diameter\": {}, \"version\": 2}}\n",
        json_list(&colours),
        ids.join(","),
        info.nozzle_diameter
    )
}

/// `Metadata/filament_sequence.json`: the filaments of the plate, counted
/// from 1, in the order they are first printed, all with the one nozzle.
fn filament_sequence(info: &PrintInfo) -> String {
    let mut sequence: Vec<u32> = Vec::new();
    for run in &info.layer_filaments {
        for &f in &run.filaments {
            if !sequence.contains(&(f + 1)) {
                sequence.push(f + 1);
            }
        }
    }
    for f in info.filament_list() {
        if !sequence.contains(&f.id) {
            sequence.push(f.id);
        }
    }
    let zeros = |n: usize| vec!["0"; n].join(",");
    let list: Vec<String> = sequence.iter().map(u32::to_string).collect();
    format!(
        "{{\"plate_1\":{{\"nozzle_sequence\":[{}],\"optimal_assignment\":[{}],\"sequence\":[{}]}}}}\n",
        zeros(sequence.len()),
        zeros(filament_columns(info)[0].len()),
        list.join(",")
    )
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use std::io::Read;

    use super::*;

    #[test]
    fn md5_matches_known_checksums() {
        assert_eq!(md5_hex(b""), "D41D8CD98F00B204E9800998ECF8427E");
        assert_eq!(md5_hex(b"abc"), "900150983CD24FB0D6963F7D28E17F72");
        assert_eq!(md5_hex(b"spaghetti spaghetti spaghetti spaghetti spaghetti spaghetti spaghetti spaghetti spaghetti spaghetti spaghetti spaghetti spaghetti spaghetti spaghetti spaghetti spaghetti spaghetti spaghetti spaghetti "), "72CE641BEF77BD87F56C27CDFCA973F4");
        // Lengths around the padding boundary.
        assert_eq!(md5_hex(&[b'x'; 55]), "04364420E25C512FD958A70738AA8F72");
        assert_eq!(md5_hex(&[b'x'; 56]), "668A72D5BA17F08E62DABCAFAD6DB14B");
        assert_eq!(md5_hex(&[b'x'; 63]), "7DC2CA208106A2F703567BDFF99D8981");
        assert_eq!(md5_hex(&[b'x'; 64]), "C1BB4F81D892B2D57947682AEB252456");
        assert_eq!(md5_hex(&[b'x'; 65]), "1BC932052302D074BDEC39795FE00CF6");
        assert_eq!(md5_hex(&[b'x'; 119]), "AB347A5F68C8A443CFCDDC633F12C24F");
        assert_eq!(md5_hex(&[b'x'; 120]), "FB98667F98096DE92620B64F46E1C5B5");
    }

    #[test]
    fn container_holds_the_gcode_and_its_checksum() {
        let gcode = "; test\nG28\nG1 X10 Y10 E1\n";
        let info = PrintInfo {
            seconds: 1234.4,
            weight_g: 3.456,
            filament_m: 1.2,
            layers: 100,
            nozzle_diameter: 0.4,
            ..PrintInfo::default()
        };
        let bytes = write_gcode_3mf(gcode, &info).unwrap();
        let mut archive = zip::ZipArchive::new(std::io::Cursor::new(bytes)).unwrap();
        let mut read = |name: &str| {
            let mut text = String::new();
            archive
                .by_name(name)
                .unwrap()
                .read_to_string(&mut text)
                .unwrap();
            text
        };
        let stored = read("Metadata/plate_1.gcode");
        assert!(
            stored.contains(&format!(
                "; EXECUTABLE_BLOCK_START\n{gcode}; EXECUTABLE_BLOCK_END\n"
            )),
            "{stored}"
        );
        for line in [
            "; HEADER_BLOCK_START\n",
            "; total estimated time: 20m 34s\n",
            "; total layer number: 100\n",
            "; total filament length [mm] : 1200.00\n",
            "; filament: 1\n",
        ] {
            assert!(stored.contains(line), "{line} in {stored}");
        }
        assert_eq!(
            read("Metadata/plate_1.gcode.md5"),
            md5_hex(stored.as_bytes())
        );
        let info = read("Metadata/slice_info.config");
        assert!(info.contains("key=\"prediction\" value=\"1234\""), "{info}");
        assert!(info.contains("key=\"weight\" value=\"3.46\""), "{info}");
        assert!(info.contains("layer_ranges=\"0 99\""), "{info}");
        assert!(
            info.contains("<filament id=\"1\" tray_info_idx=\"GFL99\" type=\"PLA\" color=\"#FFFFFF\" used_m=\"1.20\" used_g=\"3.46\" group_id=\"0\" nozzle_diameter=\"0.40\" volume_type=\"Standard\" used_for_object=\"true\" used_for_support=\"false\" directly_used=\"true\"/>"),
            "{info}"
        );
        assert!(read("Metadata/model_settings.config").contains("Metadata/plate_1.gcode"));
        for name in ["[Content_Types].xml", "_rels/.rels", "3D/3dmodel.model"] {
            assert!(read(name).starts_with("<?xml"), "{name}");
        }
        assert!(!read("_rels/.rels").contains("png"));
        assert!(archive.by_name("Metadata/plate_1.png").is_err());
    }

    #[test]
    fn container_lists_the_filaments_with_their_colours() {
        let filament = |id: u32, kind: &str, colour: &str, used_m: f64| Filament {
            id,
            kind: kind.to_owned(),
            colour: colour.to_owned(),
            used_m,
            used_g: used_m * 3.0,
        };
        let info = PrintInfo {
            filaments: vec![
                filament(1, "PLA", "#FF8000", 1.5),
                filament(3, "PETG", "#202020", 0.25),
            ],
            ..PrintInfo::default()
        };
        let bytes = write_gcode_3mf("G28\n", &info).unwrap();
        let mut archive = zip::ZipArchive::new(std::io::Cursor::new(bytes)).unwrap();
        let mut text = String::new();
        archive
            .by_name("Metadata/slice_info.config")
            .unwrap()
            .read_to_string(&mut text)
            .unwrap();
        let rest = "volume_type=\"Standard\" used_for_object=\"true\" used_for_support=\"false\" directly_used=\"true\"/>";
        assert!(text.contains(&format!("    <filament id=\"1\" tray_info_idx=\"GFL99\" type=\"PLA\" color=\"#FF8000\" used_m=\"1.50\" used_g=\"4.50\" group_id=\"0\" nozzle_diameter=\"0.00\" {rest}\n    <filament id=\"3\" tray_info_idx=\"GFG99\" type=\"PETG\" color=\"#202020\" used_m=\"0.25\" used_g=\"0.75\" group_id=\"0\" nozzle_diameter=\"0.00\" {rest}\n    <nozzle id=\"0\"")), "{text}");
        assert!(
            text.contains("key=\"filament_maps\" value=\"1 1 1\""),
            "{text}"
        );
        assert!(
            text.contains("key=\"X-BBL-Client-Version\" value=\"02.09.02.62\""),
            "{text}"
        );
        assert_eq!(text.matches("<filament ").count(), 2);
    }

    #[test]
    fn container_names_printer_nozzle_plate_and_filaments() {
        let filament = |id: u32, kind: &str, colour: &str| Filament {
            id,
            kind: kind.to_owned(),
            colour: colour.to_owned(),
            used_m: 1.0,
            used_g: 3.0,
        };
        let info = PrintInfo {
            nozzle_diameter: 0.4,
            filaments: vec![filament(1, "PLA", "#FF8000"), filament(4, "TPU", "#202020")],
            layer_filaments: vec![LayerFilaments {
                filaments: vec![3],
                first: 0,
                last: 9,
            }],
            machine: Machine {
                model: "Bambu Lab X1 Carbon".to_owned(),
                nozzle_type: "hardened_steel".to_owned(),
                bed_type: "textured_plate".to_owned(),
                slots: Vec::new(),
            },
            ..PrintInfo::default()
        };
        let bytes = write_gcode_3mf("G28\n", &info).unwrap();
        let mut archive = zip::ZipArchive::new(std::io::Cursor::new(bytes)).unwrap();
        let mut read = |name: &str| {
            let mut text = String::new();
            archive
                .by_name(name)
                .unwrap()
                .read_to_string(&mut text)
                .unwrap();
            text
        };
        let slice_info = read("Metadata/slice_info.config");
        assert!(
            slice_info.contains("<metadata key=\"printer_model_id\" value=\"BL-P001\"/>"),
            "{slice_info}"
        );
        // A kind without a known identifier gets none.
        assert!(
            slice_info.contains("<filament id=\"4\" type=\"TPU\""),
            "{slice_info}"
        );
        let settings: Value =
            serde_json::from_str(&read("Metadata/project_settings.config")).unwrap();
        for (key, value) in [
            ("printer_model", json!("Bambu Lab X1 Carbon")),
            ("nozzle_diameter", json!(["0.4"])),
            ("nozzle_type", json!(["hardened_steel"])),
            ("curr_bed_type", json!("Textured PEI Plate")),
            // Filaments 2 and 3 are unused and repeat the first.
            ("filament_type", json!(["PLA", "PLA", "PLA", "TPU"])),
            ("filament_ids", json!(["GFL99", "GFL99", "GFL99", ""])),
            ("filament_map", json!(["1", "1", "1", "1"])),
            ("single_extruder_multi_material", json!("1")),
            (
                "filament_settings_id",
                json!([
                    "Generic PLA @BBL X1C",
                    "Generic PLA @BBL X1C",
                    "Generic PLA @BBL X1C",
                    ""
                ]),
            ),
            ("filament_self_index", json!(["1", "2", "3", "4"])),
            (
                "printer_settings_id",
                json!("Bambu Lab X1 Carbon 0.4 nozzle"),
            ),
            ("extruder_variant_list", json!(["Direct Drive Standard"])),
            ("from", json!("project")),
        ] {
            assert_eq!(settings[key], value, "{key}");
        }

        // With what the other slots hold, those are named instead.
        let slot = |kind: &str, colour: &str| Slot {
            kind: kind.to_owned(),
            colour: colour.to_owned(),
        };
        let mut info = info;
        info.machine.slots = vec![
            slot("PLA", "#000000"),
            slot("PLA", "#808080"),
            slot("PETG", "#00FF00"),
        ];
        let [kinds, colours, ids] = filament_columns(&info);
        assert_eq!(kinds, ["PLA", "PLA", "PETG", "TPU"]);
        assert_eq!(colours[1..3], ["#808080", "#00FF00"]);
        assert_eq!(ids, ["GFL99", "GFL99", "GFG99", ""]);
        let plate = read("Metadata/plate_1.json");
        assert!(
            plate.starts_with("{\"bed_type\": \"textured_plate\""),
            "{plate}"
        );
        assert!(plate.contains("\"first_extruder\": 3"), "{plate}");
        // Only the filaments the plate uses, numbered from 0, as Bambu
        // Studio writes them.
        assert!(plate.contains("\"filament_ids\": [0,3]"), "{plate}");
        assert!(
            slice_info.contains("<nozzle id=\"0\" extruder_id=\"1\""),
            "{slice_info}"
        );
        let sequence = read("Metadata/filament_sequence.json");
        assert!(sequence.contains("\"sequence\":[4,1]"), "{sequence}");
        assert!(
            sequence.contains("\"optimal_assignment\":[0,0,0,0]"),
            "{sequence}"
        );
        assert!(plate.contains("\"nozzle_diameter\": 0.4"), "{plate}");

        // Without a printer only the nozzle and the filaments are named.
        let bare = write_gcode_3mf("G28\n", &PrintInfo::default()).unwrap();
        let mut archive = zip::ZipArchive::new(std::io::Cursor::new(bare)).unwrap();
        let mut settings = String::new();
        archive
            .by_name("Metadata/project_settings.config")
            .unwrap()
            .read_to_string(&mut settings)
            .unwrap();
        assert!(!settings.contains("printer_model"), "{settings}");
        assert!(!settings.contains("curr_bed_type"), "{settings}");
        assert_eq!(json_text("a\"b\\c\n"), "a\\\"b\\\\c\\u000a");
    }

    /// An X1 Carbon offers the AMS slots only with all of Bambu Studio's
    /// settings, and the lists have to fit the number of filaments.
    #[test]
    fn x1c_gets_all_settings_sized_for_its_filaments() {
        let template: Template = serde_json::from_str(X1C_SETTINGS).unwrap();
        for n in [1, 2, 4, 6] {
            let info = PrintInfo {
                nozzle_diameter: 0.4,
                filaments: (1..=n)
                    .map(|id| Filament {
                        id,
                        kind: "PLA".to_owned(),
                        colour: "#FF8000".to_owned(),
                        used_m: 1.0,
                        used_g: 3.0,
                    })
                    .collect(),
                machine: Machine {
                    model: "Bambu Lab X1 Carbon".to_owned(),
                    ..Machine::default()
                },
                ..PrintInfo::default()
            };
            let text = project_settings(&info).unwrap();
            assert!(text.starts_with("{\r\n    \""), "{}", &text[..40]);
            let settings: BTreeMap<String, Value> = serde_json::from_str(&text).unwrap();
            // The 637 of the export and the nozzle material.
            assert_eq!(settings.len(), 637);
            let n = n as usize;
            let length = |key: &str| settings[key].as_array().unwrap().len();
            for key in template.per_filament.keys() {
                assert_eq!(length(key), n, "{key}");
            }
            for key in ["filament_colour", "filament_map", "filament_self_index"] {
                assert_eq!(length(key), n, "{key}");
            }
            assert_eq!(length("flush_volumes_matrix"), n * n);
            assert_eq!(length("flush_volumes_vector"), 2 * n);
            assert_eq!(length("inherits_group"), n + 2);
            // Four long for other reasons.
            assert_eq!(length("printable_area"), 4);
            assert_eq!(length("machine_max_speed_x"), 4);
        }
        // A printer of another maker gets none of this.
        let other = PrintInfo {
            machine: Machine {
                model: "Voron 2.4 250".to_owned(),
                ..Machine::default()
            },
            ..PrintInfo::default()
        };
        assert!(!project_settings(&other).unwrap().contains("printable_area"));
    }

    #[test]
    fn every_bambu_printer_gets_all_settings_of_its_preset() {
        let template: Template = serde_json::from_str(X1C_SETTINGS).unwrap();
        let presets = slicer_printers::vendor("BBL");
        assert!(presets.len() >= 64, "{}", presets.len());
        for preset in presets {
            let nozzle = preset.text("nozzle_diameter").unwrap().parse().unwrap();
            let filament = |id| Filament {
                id,
                kind: "PLA".to_owned(),
                colour: "#FF8000".to_owned(),
                used_m: 1.0,
                used_g: 3.0,
            };
            let info = PrintInfo {
                nozzle_diameter: nozzle,
                filaments: (1..=3).map(filament).collect(),
                machine: Machine {
                    model: preset.model.clone(),
                    ..Machine::default()
                },
                ..PrintInfo::default()
            };
            let name = &preset.name;
            let settings: BTreeMap<String, Value> =
                serde_json::from_str(&project_settings(&info).unwrap()).unwrap();
            for key in template.settings.keys() {
                assert!(settings.contains_key(key), "{name}: {key}");
            }
            for key in template.per_filament.keys() {
                assert_eq!(settings[key].as_array().unwrap().len(), 3, "{name}: {key}");
            }
            // The X1 Carbon the settings were saved for keeps them as saved.
            if preset.name != TEMPLATE_PRESET {
                for (key, value) in &settings {
                    if key.starts_with("filament_")
                        && !key.starts_with("filament_dev_")
                        && let Some(values) = value.as_array()
                    {
                        assert_eq!(values.len(), 3, "{name}: {key}");
                    }
                }
            }
            assert_eq!(settings["printer_settings_id"], json!(name), "{name}");
            assert_eq!(settings["printer_model"], json!(preset.model), "{name}");
            assert_eq!(
                settings["printable_area"],
                json!(preset.config["printable_area"]),
                "{name}"
            );
            assert_eq!(
                settings["nozzle_diameter"].as_array().unwrap().len(),
                preset.config["nozzle_diameter"].as_array().unwrap().len(),
                "{name}"
            );
        }
    }

    #[test]
    fn layers_are_listed_with_their_filaments() {
        let runs = layer_filament_ranges(&[
            vec![],
            vec![0, 1],
            vec![0, 1],
            vec![1],
            vec![],
            vec![1],
            vec![0],
        ]);
        let run = |filaments: &[u32], first, last| LayerFilaments {
            filaments: filaments.to_vec(),
            first,
            last,
        };
        assert_eq!(runs, [run(&[0, 1], 0, 2), run(&[1], 3, 5), run(&[0], 6, 6)]);
        assert!(layer_filament_ranges(&[vec![], vec![]]).is_empty());

        let info = PrintInfo {
            layers: 7,
            layer_filaments: runs,
            ..PrintInfo::default()
        };
        let bytes = write_gcode_3mf("G28\n", &info).unwrap();
        let mut archive = zip::ZipArchive::new(std::io::Cursor::new(bytes)).unwrap();
        let mut text = String::new();
        archive
            .by_name("Metadata/slice_info.config")
            .unwrap()
            .read_to_string(&mut text)
            .unwrap();
        assert!(
            text.contains(
                "    <layer_filament_lists>\n      <layer_filament_list filament_list=\"0 1\" layer_ranges=\"0 2\" />\n      <layer_filament_list filament_list=\"1\" layer_ranges=\"3 5\" />\n      <layer_filament_list filament_list=\"0\" layer_ranges=\"6 6\" />\n    </layer_filament_lists>\n"
            ),
            "{text}"
        );
    }

    #[test]
    fn container_holds_the_pictures_of_the_plate() {
        let info = PrintInfo {
            thumbnail: b"large png".to_vec(),
            thumbnail_small: b"small png".to_vec(),
            ..PrintInfo::default()
        };
        let bytes = write_gcode_3mf("G28\n", &info).unwrap();
        let mut archive = zip::ZipArchive::new(std::io::Cursor::new(bytes)).unwrap();
        let mut read = |name: &str| {
            let mut text = String::new();
            archive
                .by_name(name)
                .unwrap()
                .read_to_string(&mut text)
                .unwrap();
            text
        };
        assert_eq!(read("Metadata/plate_1.png"), "large png");
        assert_eq!(read("Metadata/plate_1_small.png"), "small png");
        let rels = read("_rels/.rels");
        assert!(rels.contains("Target=\"/Metadata/plate_1.png\" Id=\"rel-2\" Type=\"http://schemas.openxmlformats.org/package/2006/relationships/metadata/thumbnail\""), "{rels}");
        assert!(
            rels.contains("Target=\"/Metadata/plate_1_small.png\""),
            "{rels}"
        );
        assert!(
            read("[Content_Types].xml").contains("Extension=\"png\" ContentType=\"image/png\"")
        );
        assert!(
            read("Metadata/model_settings.config")
                .contains("<metadata key=\"thumbnail_file\" value=\"Metadata/plate_1.png\"/>")
        );
    }
}
