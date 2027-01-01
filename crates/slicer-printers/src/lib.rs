//! The printers of Bambu Studio and Orca Slicer: their settings, resolved
//! with the process and filament each names as its default, and the
//! [`template`] language of their custom G-code.
//!
//! The data (`data/printers.zip`) is made by `tools/printers.py` from
//! `resources/profiles` of both programs (Copyright Bambu Lab and the
//! authors of Orca Slicer and of the profiles, AGPL-3.0); the commits are in
//! its `index.json`.

pub mod settings;
pub mod template;

use std::collections::BTreeMap;
use std::io::{Cursor, Read as _};
use std::sync::OnceLock;

use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::Value as Json;

use crate::template::{Item, Value, Variable};

const DATA: &[u8] = include_bytes!("../data/printers.zip");

/// A printer the data names, with one nozzle.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Entry(
    /// Maker, as the profiles are filed.
    pub String,
    /// Name of the printer preset, such as `Bambu Lab A1 0.4 nozzle`.
    pub String,
    /// Model, such as `Bambu Lab A1`.
    pub String,
    /// Nozzle diameter in millimetres, as text.
    pub String,
);

/// The list of printers and where the data comes from.
#[derive(Debug, Default, Deserialize)]
pub struct Index {
    /// Commit of Bambu Studio and its date.
    pub bambustudio: String,
    /// Commit of Orca Slicer and its date.
    pub orcaslicer: String,
    /// How many printers came from each program.
    pub counts: BTreeMap<String, usize>,
    /// Presets left out, with the reason.
    pub skipped: Vec<String>,
    /// Every printer.
    pub printers: Vec<Entry>,
}

#[derive(Deserialize)]
struct Vendor {
    common: BTreeMap<String, Json>,
    printers: Vec<Stored>,
}

#[derive(Deserialize)]
struct Stored {
    name: String,
    source: String,
    model: String,
    model_id: String,
    process: String,
    filament: String,
    config: BTreeMap<String, Json>,
}

/// One printer with all its settings.
#[derive(Debug, Clone, PartialEq)]
pub struct Printer {
    /// Maker, as the profiles are filed.
    pub vendor: String,
    /// Name of the printer preset.
    pub name: String,
    /// Model.
    pub model: String,
    /// The identifier the printer reports about itself; empty if the
    /// profiles give none.
    pub model_id: String,
    /// `bambustudio` or `orcaslicer`.
    pub source: String,
    /// Name of the process preset the settings come with.
    pub process: String,
    /// Name of the filament preset the settings come with.
    pub filament: String,
    /// Every setting the three presets give, as they give it: a text, or a
    /// list of texts.
    pub config: BTreeMap<String, Json>,
}

fn part<T: DeserializeOwned>(name: &str) -> Option<T> {
    let mut archive = zip::ZipArchive::new(Cursor::new(DATA)).ok()?;
    let mut text = Vec::new();
    archive.by_name(name).ok()?.read_to_end(&mut text).ok()?;
    serde_json::from_slice(&text).ok()
}

/// The list of printers.
#[must_use]
pub fn index() -> &'static Index {
    static INDEX: OnceLock<Index> = OnceLock::new();
    INDEX.get_or_init(|| part("index.json").unwrap_or_default())
}

/// The type of every setting, as `PrintConfig.cpp` declares it.
fn types() -> &'static BTreeMap<String, String> {
    static TYPES: OnceLock<BTreeMap<String, String>> = OnceLock::new();
    TYPES.get_or_init(|| part("types.json").unwrap_or_default())
}

/// The type of a setting as `PrintConfig.cpp` declares it, such as
/// `coPercent` or `coFloats`.
#[must_use]
pub fn option_type(key: &str) -> Option<&'static str> {
    types().get(key).map(String::as_str)
}

/// What Orca and Bambu Studio take for a setting no preset gives, as custom
/// G-code sees it; `None` for settings without a plain default.
#[must_use]
pub fn default_variable(key: &str) -> Option<Variable> {
    static DEFAULTS: OnceLock<BTreeMap<String, Json>> = OnceLock::new();
    let defaults = DEFAULTS.get_or_init(|| part("defaults.json").unwrap_or_default());
    Some(variable_of(key, defaults.get(key)?))
}

/// The value of a setting as custom G-code sees it.
fn variable_of(key: &str, value: &Json) -> Variable {
    let kind = types().get(key).map_or("", String::as_str);
    let list = kind.ends_with('s');
    match value {
        Json::Array(values) => {
            let mut items =
                (values.iter()).map(|value| item(kind, value.as_str().unwrap_or_default()));
            match items.next() {
                Some(first) if !list && !kind.is_empty() => Variable::Scalar(first),
                first => Variable::Vector(first.into_iter().chain(items).collect()),
            }
        }
        value => {
            let text = item(kind, value.as_str().unwrap_or_default());
            if list {
                Variable::Vector(vec![text])
            } else {
                Variable::Scalar(text)
            }
        }
    }
}

/// The names of the printer presets that hold every word of `query`, in any
/// case, in the order of [`index`].
pub fn search(query: &str) -> impl Iterator<Item = &'static str> {
    let words: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
    (index().printers.iter())
        .map(|entry| entry.1.as_str())
        .filter(move |name| {
            let name = name.to_lowercase();
            words.iter().all(|word| name.contains(word))
        })
}

/// Every printer of one maker.
#[must_use]
pub fn vendor(name: &str) -> Vec<Printer> {
    let Some(vendor) = part::<Vendor>(&format!("{name}.json")) else {
        return Vec::new();
    };
    vendor
        .printers
        .into_iter()
        .map(|stored| {
            let mut config = vendor.common.clone();
            config.extend(stored.config);
            Printer {
                vendor: name.to_owned(),
                name: stored.name,
                model: stored.model,
                model_id: stored.model_id,
                source: stored.source,
                process: stored.process,
                filament: stored.filament,
                config,
            }
        })
        .collect()
}

/// The printer of a preset name, such as `Bambu Lab A1 0.4 nozzle`.
#[must_use]
pub fn printer(name: &str) -> Option<Printer> {
    let Entry(maker, ..) = index().printers.iter().find(|entry| entry.1 == name)?;
    vendor(maker).into_iter().find(|p| p.name == name)
}

/// The preset of a model with a nozzle of `nozzle` millimetres. A model
/// with several presets for one nozzle gives the one named after model and
/// nozzle, else the first.
#[must_use]
pub fn find(model: &str, nozzle: f64) -> Option<&'static Entry> {
    let mut found = index().printers.iter().filter(|entry| {
        entry.2 == model && (entry.3.parse::<f64>()).is_ok_and(|size| (size - nozzle).abs() < 1e-9)
    });
    let usual = format!("{model} {nozzle} nozzle");
    let first = found.next()?;
    Some(if first.1 == usual {
        first
    } else {
        found.find(|entry| entry.1 == usual).unwrap_or(first)
    })
}

/// A setting's text as a value of the type `kind`.
fn item(kind: &str, text: &str) -> Item {
    let number = || text.trim().trim_end_matches('%').parse::<f64>().ok();
    let value = match kind.strip_suffix('s').unwrap_or(kind) {
        _ if text == "nil" => Value::Nil,
        "coFloat" | "coPercent" | "coFloatOrPercent" | "coFloatsOrPercent" => {
            number().map_or_else(|| Value::Str(text.to_owned()), Value::Float)
        }
        "coInt" => number().map_or_else(|| Value::Str(text.to_owned()), |x| Value::Int(x as i64)),
        "coBool" => Value::Bool(matches!(text, "1" | "true")),
        "" => (text.parse().map(Value::Int))
            .or_else(|_| text.parse().map(Value::Float))
            .unwrap_or_else(|_| Value::Str(text.to_owned())),
        _ => Value::Str(text.to_owned()),
    };
    Item {
        value,
        text: text.to_owned(),
    }
}

impl Printer {
    /// A setting as custom G-code sees it.
    #[must_use]
    pub fn variable(&self, key: &str) -> Option<Variable> {
        Some(variable_of(key, self.config.get(key)?))
    }

    /// Keeps of every setting with a value for each kind of hot end
    /// (standard, high flow) only the first one of every extruder: the one
    /// printed with, as Bambu Studio does before it fills in custom G-code.
    pub fn single_variant(&mut self) {
        let list = |key: &str| -> Vec<String> {
            match self.config.get(key) {
                Some(Json::Array(values)) => (values.iter())
                    .filter_map(|v| v.as_str().map(str::to_owned))
                    .collect(),
                _ => Vec::new(),
            }
        };
        let filament = list("filament_extruder_variant").len();
        let ids = list("printer_extruder_id");
        let first: Vec<usize> = (0..ids.len())
            .filter(|&i| !ids[..i].contains(&ids[i]))
            .collect();
        for (key, value) in &mut self.config {
            let Json::Array(values) = value else {
                continue;
            };
            // Limits are given for the normal and the silent mode, and
            // lists of points are not per extruder.
            if values.len() < 2
                || key.starts_with("machine_max_")
                || key.ends_with("_variant")
                || key.ends_with("_extruder_id")
                || option_type(key).is_some_and(|t| t.starts_with("coPoint"))
            {
                continue;
            }
            if key.starts_with("filament_") || option_type(key).is_none() {
                if values.len() == filament {
                    values.truncate(1);
                }
            } else if values.len() == ids.len() {
                *values = first.iter().map(|&i| values[i].clone()).collect();
            } else if values.len() == filament {
                values.truncate(1);
            }
        }
    }

    /// The first value of a setting as text.
    #[must_use]
    pub fn text(&self, key: &str) -> Option<&str> {
        match self.config.get(key)? {
            Json::Array(values) => values.first()?.as_str(),
            value => value.as_str(),
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use crate::template::Template;

    const GCODE_KEYS: &[&str] = &[
        "machine_start_gcode",
        "machine_end_gcode",
        "change_filament_gcode",
        "layer_change_gcode",
        "before_layer_change_gcode",
        "machine_pause_gcode",
        "time_lapse_gcode",
        "printing_by_object_gcode",
        "filament_start_gcode",
        "filament_end_gcode",
    ];

    #[test]
    fn search_takes_every_word_in_any_case() {
        let found: Vec<&str> = crate::search("x1 CARBON 0.4").collect();
        assert!(
            found.contains(&"Bambu Lab X1 Carbon 0.4 nozzle"),
            "{found:?}"
        );
        assert_eq!(crate::search("").count(), crate::index().printers.len());
        assert_eq!(crate::search("no such printer").count(), 0);
    }

    #[test]
    fn every_printer_of_the_index_is_there() {
        let index = index();
        assert_eq!(index.counts.values().sum::<usize>(), index.printers.len());
        assert!(index.printers.len() > 1000, "{}", index.printers.len());
        assert!(index.skipped.is_empty(), "{:?}", index.skipped);
        let vendors: std::collections::BTreeSet<&str> =
            index.printers.iter().map(|e| e.0.as_str()).collect();
        let loaded: usize = vendors.iter().map(|name| vendor(name).len()).sum();
        assert_eq!(loaded, index.printers.len());
        assert!(find("Bambu Lab X1 Carbon", 0.4).is_some());
        assert_eq!(printer("Bambu Lab A1 0.4 nozzle").unwrap().model_id, "N2S");
    }

    #[test]
    fn the_custom_gcode_of_every_printer_parses() {
        let vendors: std::collections::BTreeSet<&str> =
            index().printers.iter().map(|e| e.0.as_str()).collect();
        let mut wrong = Vec::new();
        for name in vendors {
            for printer in vendor(name) {
                for key in GCODE_KEYS {
                    let text = printer.text(key).unwrap_or_default();
                    if let Err(error) = Template::parse(text) {
                        wrong.push(format!("{}: {key}: {error}", printer.name));
                    }
                }
            }
        }
        assert!(
            wrong.is_empty(),
            "{} templates: {:#?}",
            wrong.len(),
            &wrong[..wrong.len().min(15)]
        );
    }
}
