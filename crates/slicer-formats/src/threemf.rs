//! 3MF reader and writer for the core specification (geometry only).
//!
//! Reads meshes, components, build items and their transforms. Of the
//! production extension it follows component references into other model
//! parts of the same package. The materials of the triangles (base
//! materials of the core specification and colour groups of the materials
//! extension, through the `pid`, `pindex` and `p1` attributes) choose their
//! extruders: every material in use gets one, in the order the triangles
//! first use them, or the one whose filament colour is nearest (see
//! [`parse_3mf`]). Colour gradients across a triangle and PNG textures of
//! the materials extension give each triangle the colour at its centre,
//! which also picks the nearest extruder. Everything else (composite
//! materials, slices, vendor data) is ignored, with one exception: project
//! files of Bambu Studio list which objects lie on which build plate, and
//! the reader can pick one plate; they also name the extruder of each
//! object and of each of its parts, which the mesh keeps for their
//! triangles, and of each modifier ([`PlateObject::modifier_extruders`]).
//!
//! Seam and support painting is read and written in this slicer's own
//! form, attributes of the `<triangle>` in the namespace [`PAINT_NS`]:
//! `seam="enforce"` (the seam goes there) or `seam="block"` (it must not),
//! and `support="enforce"` or `support="block"` alike. Declared like any
//! 3MF extension (`xmlns:s="urn:spaghetti-slicer:paint:2026"`, then
//! `<triangle v1=".." v2=".." v3=".." s:seam="enforce"/>`), but never
//! required, so other readers skip it.
//!
//! The painting of Orca Slicer, Bambu Studio and PrusaSlicer is read too:
//! `paint_seam`, `paint_supports` and `paint_color` (PrusaSlicer:
//! `custom_seam`, `custom_supports` and `mmu_segmentation`), each a code
//! that splits the triangle into smaller ones with a state each
//! ([`decode_painting`]). A triangle painted only in part is split as its
//! code says, and its neighbours with it so that the mesh stays closed. Of
//! its seam, support and colour codes only one splits it, the colour before
//! the support; the others take the state that covers most of the triangle,
//! reported as `model.paint_approximated`. Painting that cannot be read is
//! reported as `model.paint_ignored`.

use crate::paint_split::{self, Codes};
use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::io::{Cursor, Read, Write};

use quick_xml::events::{BytesStart, Event};
use quick_xml::name::{Namespace, ResolveResult};
use quick_xml::reader::NsReader;
use slicer_core::{Diagnostic, Diagnostics, Mesh, SeamPaint};

pub(crate) const CORE_NS: &str = "http://schemas.microsoft.com/3dmanufacturing/core/2015/02";
const PRODUCTION_NS: &str = "http://schemas.microsoft.com/3dmanufacturing/production/2015/06";
/// Namespace of the materials and properties extension, whose colour
/// groups are read.
const MATERIAL_NS: &str = "http://schemas.microsoft.com/3dmanufacturing/material/2015/02";
/// Namespace of this slicer's own triangle painting (see [`parse_3mf`]):
/// the attribute `seam` of a `<triangle>`, `enforce` or `block`.
pub const PAINT_NS: &str = "urn:spaghetti-slicer:paint:2026";
pub(crate) const MODEL_RELATIONSHIP: &str =
    "http://schemas.microsoft.com/3dmanufacturing/2013/01/3dmodel";
pub(crate) const DEFAULT_MODEL_PART: &str = "3D/3dmodel.model";

/// Largest model part that is unpacked, as a guard against archive bombs.
const MAX_PART_BYTES: u64 = 1 << 30;
/// Largest number of triangles a file may expand to through components.
const MAX_TRIANGLES: usize = 50_000_000;
/// Deepest allowed nesting of components.
const MAX_DEPTH: usize = 32;
/// Most materials that get an extruder of their own; the triangles of
/// further materials print with extruder 0 (`model.too_many_materials`).
/// Materials beyond the printer's `extruder_count` fall back to extruder 0
/// when slicing (`slicing.missing_extruder`).
pub const MAX_MATERIALS: usize = 64;
/// Longest material name kept for messages, in characters.
const MAX_MATERIAL_NAME: usize = 64;
/// Largest texture image that is unpacked, in bytes.
const MAX_TEXTURE_BYTES: u64 = 64 << 20;
/// Most pixels of a texture that is decoded (4096 × 4096); larger ones are
/// reported as `model.texture_unreadable`.
const MAX_TEXTURE_PIXELS: u64 = 1 << 24;
/// Marks an entry of [`Mesh::extruders`] as a colour of the model whose
/// extruder is chosen once the whole model is read (see
/// [`Materials::resolve`]); the rest of the value is the colour's index.
/// Extruders a project names stay below it.
const PENDING: u32 = 1 << 31;
/// Marks the extruder of a triangle painted with a colour while the
/// extruders of objects and parts are given, so that they leave it.
const PAINTED: u32 = 1 << 30;

/// Gives the triangles from `first` on `extruder`, except those painted
/// with a colour.
fn give_extruder(mesh: &mut Mesh, first: usize, extruder: u32) {
    match mesh.extruders.get_mut(first..) {
        Some(tail) if tail.iter().any(|&e| e & PAINTED != 0 && e < PENDING) => {
            for e in tail
                .iter_mut()
                .filter(|e| **e & PAINTED == 0 || **e >= PENDING)
            {
                *e = extruder;
            }
        }
        _ => mesh.set_extruder(first, extruder),
    }
}

/// Turns the marks of painted colours into their extruders.
fn finish_paint(mesh: &mut Mesh) {
    for e in mesh.extruders.iter_mut().filter(|e| **e < PENDING) {
        *e &= !PAINTED;
    }
}
/// A triangle property attribute (`pid`, `p1`, `p2`, `p3`) that is not
/// given.
const NONE: u32 = u32::MAX;

/// Why a 3MF file could not be read or written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ThreeMfError {
    /// The file is not a readable ZIP archive.
    Archive(String),
    /// The package has no 3D model part, or a referenced part is missing.
    MissingPart {
        /// Name of the part inside the package.
        part: String,
    },
    /// A model part is not well-formed XML.
    Xml {
        /// Name of the part inside the package.
        part: String,
        /// Description from the XML parser.
        message: String,
    },
    /// A required attribute is missing or cannot be parsed.
    InvalidAttribute {
        /// Name of the part inside the package.
        part: String,
        /// Element carrying the attribute.
        element: &'static str,
        /// Name of the attribute.
        attribute: &'static str,
    },
    /// The model uses a unit this reader does not know.
    UnsupportedUnit {
        /// The unit as written in the file.
        unit: String,
    },
    /// A triangle refers to a vertex that does not exist.
    InvalidIndex {
        /// Identifier of the object containing the triangle.
        object: u32,
    },
    /// A build item or component refers to an object that does not exist.
    UnknownObject {
        /// Identifier that could not be resolved.
        object: u32,
    },
    /// Components are nested too deeply, most likely in a cycle.
    ComponentCycle,
    /// A coordinate is NaN or infinite.
    NonFiniteCoordinate,
    /// The file contains no printable triangles.
    NoTriangles,
    /// A model part or the expanded model exceeds the size limits.
    TooLarge,
    /// The requested build plate does not exist in the file.
    UnknownPlate {
        /// The plate that was asked for.
        plate: u32,
        /// The plates the file has; empty if it has no plate information.
        available: Vec<u32>,
    },
}

impl fmt::Display for ThreeMfError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Archive(message) => write!(f, "not a valid 3MF package: {message}"),
            Self::MissingPart { part } => write!(f, "3MF package has no part '{part}'"),
            Self::Xml { part, message } => write!(f, "'{part}' is not valid XML: {message}"),
            Self::InvalidAttribute {
                part,
                element,
                attribute,
            } => write!(
                f,
                "'{part}': <{element}> has a missing or invalid '{attribute}' attribute"
            ),
            Self::UnsupportedUnit { unit } => write!(f, "unsupported unit '{unit}'"),
            Self::InvalidIndex { object } => write!(
                f,
                "object {object} has a triangle that refers to a missing vertex"
            ),
            Self::UnknownObject { object } => {
                write!(f, "reference to object {object}, which does not exist")
            }
            Self::ComponentCycle => write!(f, "components are nested too deeply or in a cycle"),
            Self::NonFiniteCoordinate => write!(f, "file contains NaN or infinite coordinates"),
            Self::NoTriangles => write!(f, "file contains no printable triangles"),
            Self::TooLarge => write!(f, "model exceeds the size limits of the 3MF reader"),
            Self::UnknownPlate { plate, available } if available.is_empty() => write!(
                f,
                "plate {plate} was requested, but the file has no build plates to choose from"
            ),
            Self::UnknownPlate { plate, available } => {
                let list: Vec<String> = available.iter().map(u32::to_string).collect();
                write!(
                    f,
                    "the file has no plate {plate}; it has {}",
                    list.join(", ")
                )
            }
        }
    }
}

impl std::error::Error for ThreeMfError {}

impl slicer_core::Diagnose for ThreeMfError {
    fn code(&self) -> &'static str {
        match self {
            Self::Archive(_) => "model.archive",
            Self::MissingPart { .. } => "model.missing_part",
            Self::Xml { .. } => "model.xml",
            Self::InvalidAttribute { .. } => "model.invalid_attribute",
            Self::UnsupportedUnit { .. } => "model.unsupported_unit",
            Self::InvalidIndex { .. } => "model.invalid_index",
            Self::UnknownObject { .. } => "model.unknown_object",
            Self::ComponentCycle => "model.component_cycle",
            Self::NonFiniteCoordinate => "model.non_finite",
            Self::NoTriangles => "model.no_triangles",
            Self::TooLarge => "model.too_large",
            Self::UnknownPlate { .. } => "model.unknown_plate",
        }
    }

    fn context(&self) -> Vec<(&'static str, String)> {
        match self {
            Self::MissingPart { part } | Self::Xml { part, .. } => vec![("part", part.clone())],
            Self::InvalidAttribute {
                part,
                element,
                attribute,
            } => vec![
                ("part", part.clone()),
                ("element", (*element).to_string()),
                ("attribute", (*attribute).to_string()),
            ],
            Self::UnsupportedUnit { unit } => vec![("unit", unit.clone())],
            Self::UnknownPlate { plate, .. } => vec![("plate", plate.to_string())],
            Self::InvalidIndex { object } | Self::UnknownObject { object } => {
                vec![("object", object.to_string())]
            }
            _ => Vec::new(),
        }
    }
}

/// An affine transform in 3MF order: three rows of the linear part, then the
/// translation. Points are row vectors, so `p' = p · M`.
pub(crate) type Transform = [f64; 12];

pub(crate) const IDENTITY: Transform = [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0];

fn apply(m: &Transform, p: [f64; 3]) -> [f64; 3] {
    [
        p[0] * m[0] + p[1] * m[3] + p[2] * m[6] + m[9],
        p[0] * m[1] + p[1] * m[4] + p[2] * m[7] + m[10],
        p[0] * m[2] + p[1] * m[5] + p[2] * m[8] + m[11],
    ]
}

/// The transform that applies `first` and then `second`.
fn then(first: &Transform, second: &Transform) -> Transform {
    let mut out = [0.0; 12];
    for row in 0..4 {
        for col in 0..3 {
            let mut sum = 0.0;
            for k in 0..3 {
                sum += first[row * 3 + k] * second[k * 3 + col];
            }
            if row == 3 {
                sum += second[9 + col];
            }
            out[row * 3 + col] = sum;
        }
    }
    out
}

fn determinant(m: &Transform) -> f64 {
    m[0] * (m[4] * m[8] - m[5] * m[7]) - m[1] * (m[3] * m[8] - m[5] * m[6])
        + m[2] * (m[3] * m[7] - m[4] * m[6])
}

/// A reference to an object, from a build item or a component.
#[derive(Clone)]
pub(crate) struct Reference {
    /// Model part holding the object; `None` means the referring part.
    pub(crate) path: Option<String>,
    pub(crate) object: u32,
    pub(crate) transform: Transform,
}

/// The properties of a triangle as written: the property group (`pid`)
/// and the indices into it at its three corners (`p1`, `p2`, `p3`), each
/// [`NONE`] where the triangle does not give it.
type TriangleProperty = [u32; 4];

/// A property group and the indices into it at the three corners of a
/// triangle.
type PropertyKey = (u32, [u32; 3]);

/// `value`, or `None` for [`NONE`].
fn given(value: u32) -> Option<u32> {
    (value != NONE).then_some(value)
}

#[derive(Default)]
pub(crate) struct Object {
    /// The object's `name` attribute.
    pub(crate) name: Option<String>,
    printable: bool,
    vertices: Vec<[f64; 3]>,
    triangles: Vec<[u32; 3]>,
    /// The property of every triangle, or empty if no triangle names one.
    properties: Vec<TriangleProperty>,
    /// The seam painting of every triangle, or empty if none is painted.
    seams: Vec<SeamPaint>,
    /// The support painting of every triangle, or empty if none is
    /// painted.
    supports: Vec<SeamPaint>,
    /// The extruder (from 1) every triangle is painted for, 0 for none, or
    /// empty if none is painted.
    colours: Vec<u32>,
    /// The triangles painted only in part: index, kind of painting (see
    /// [`Painting::split`]), code and whose code it is.
    partial: Vec<(usize, usize, String, Codes)>,
    /// The object's `pid` and `pindex`: the property of triangles that
    /// name none.
    pid: Option<u32>,
    pindex: Option<u32>,
    components: Vec<Reference>,
}

/// One entry of a property group that stands for a material: a `<base>`
/// of `<basematerials>` or a `<color>` of a `<colorgroup>`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Material {
    /// The name of a base material, shortened to [`MAX_MATERIAL_NAME`].
    name: Option<String>,
    /// The colour in red, green and blue (without the alpha the file may
    /// give), if it is well-formed.
    colour: Option<[u8; 3]>,
}

impl Material {
    /// How messages name the material: its name, its colour as `#RRGGBB`,
    /// both or neither.
    fn describe(&self) -> String {
        let colour = self
            .colour
            .map(|[r, g, b]| format!("#{r:02X}{g:02X}{b:02X}"));
        match (&self.name, colour) {
            (Some(name), Some(colour)) if !name.is_empty() => format!("{name} ({colour})"),
            (Some(name), None) if !name.is_empty() => name.clone(),
            (_, Some(colour)) => colour,
            _ => "unnamed".to_string(),
        }
    }
}

/// A property group that stands for materials: `<basematerials>` or
/// `<m:colorgroup>`.
#[derive(Debug, Clone, Default)]
struct MaterialGroup {
    /// Whether it is a colour group, whose colours blend across a
    /// triangle with different ones at its corners; base materials do not
    /// (the first corner's counts).
    blends: bool,
    entries: Vec<Material>,
}

/// How a texture continues beyond the coordinates 0 to 1 along one axis
/// (`tilestyleu`, `tilestylev` of `<m:texture2d>`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum Tile {
    /// Repeated (the default).
    #[default]
    Wrap,
    /// Repeated, every other time mirrored.
    Mirror,
    /// The colour of the nearest edge pixel; `none` acts the same for a
    /// texture that is the only property of a triangle.
    Clamp,
}

impl Tile {
    fn parse(text: Option<&str>) -> Self {
        match text.map(str::trim) {
            Some("mirror") => Self::Mirror,
            Some("clamp" | "none") => Self::Clamp,
            _ => Self::Wrap,
        }
    }

    /// The coordinate `t` brought into 0 to 1.
    fn apply(self, t: f64) -> f64 {
        match self {
            Self::Wrap => t - t.floor(),
            Self::Mirror => {
                let t = t.rem_euclid(2.0);
                if t > 1.0 { 2.0 - t } else { t }
            }
            Self::Clamp => t.clamp(0.0, 1.0),
        }
    }
}

/// A texture image (`<m:texture2d>`): the part holding it and how it
/// continues along u and v.
#[derive(Debug, Clone)]
struct Texture {
    path: String,
    tile: [Tile; 2],
}

/// Texture coordinates (`<m:texture2dgroup>`): the texture and the u and v
/// of every entry, `None` where they are not numbers.
#[derive(Debug, Clone, Default)]
struct TextureGroup {
    texture: u32,
    coordinates: Vec<Option<[f64; 2]>>,
}

/// One parsed model part, already converted to millimetres.
#[derive(Default)]
pub(crate) struct Part {
    pub(crate) objects: HashMap<u32, Object>,
    pub(crate) build: Vec<Reference>,
    /// The property groups that stand for materials, by identifier.
    materials: HashMap<u32, MaterialGroup>,
    /// The texture images, by identifier.
    textures: HashMap<u32, Texture>,
    /// The groups of texture coordinates, by identifier.
    texture_groups: HashMap<u32, TextureGroup>,
    extensions: Vec<String>,
    /// Painting of triangles that is not read, by attribute: how many
    /// triangles carry it.
    unread_paint: BTreeMap<String, usize>,
    /// How many triangles are painted with several states, of which they
    /// take the one that covers most of them.
    approximated_paint: usize,
}

/// Red, green and blue of a `#RRGGBB` or `#RRGGBBAA` colour of a 3MF file.
fn colour(text: &str) -> Option<[u8; 3]> {
    let hex = text.trim().strip_prefix('#')?;
    if !(hex.len() == 6 || hex.len() == 8) || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let channel = |at: usize| u8::from_str_radix(hex.get(at..at + 2)?, 16).ok();
    Some([channel(0)?, channel(2)?, channel(4)?])
}

/// Reads the attributes of one element into `slots`, matched by local name.
pub(crate) fn attributes<const N: usize>(
    element: &BytesStart<'_>,
    names: [&str; N],
) -> [Option<String>; N] {
    let mut slots = [const { None }; N];
    for attribute in element.attributes().flatten() {
        let local = attribute.key.local_name();
        if let Some(index) = names.iter().position(|name| *name == local.into_inner()) {
            slots[index] = attribute
                .normalized_value(quick_xml::XmlVersion::Implicit1_0)
                .ok()
                .map(std::borrow::Cow::into_owned);
        }
    }
    slots
}

fn parse_transform(text: &str, scale: f64) -> Option<Transform> {
    let mut out = [0.0; 12];
    let mut tokens = text.split_whitespace();
    for (index, slot) in out.iter_mut().enumerate() {
        let value: f64 = tokens.next()?.parse().ok()?;
        *slot = if index >= 9 { value * scale } else { value };
    }
    tokens.next().is_none().then_some(out)
}

fn unit_scale(unit: &str) -> Option<f64> {
    Some(match unit {
        "micron" => 0.001,
        "millimeter" => 1.0,
        "centimeter" => 10.0,
        "inch" => 25.4,
        "foot" => 304.8,
        "meter" => 1000.0,
        _ => return None,
    })
}

fn parse_part(name: &str, text: &str) -> Result<Part, ThreeMfError> {
    let invalid = |element: &'static str, attribute: &'static str| ThreeMfError::InvalidAttribute {
        part: name.to_string(),
        element,
        attribute,
    };
    let reference = |element: &BytesStart<'_>,
                     tag: &'static str,
                     scale: f64|
     -> Result<Reference, ThreeMfError> {
        let [object, transform, path] = attributes(element, ["objectid", "transform", "path"]);
        Ok(Reference {
            path,
            object: object
                .and_then(|v| v.trim().parse().ok())
                .ok_or_else(|| invalid(tag, "objectid"))?,
            transform: match transform {
                Some(text) => {
                    parse_transform(&text, scale).ok_or_else(|| invalid(tag, "transform"))?
                }
                None => IDENTITY,
            },
        })
    };

    let number = |value: Option<String>| value.and_then(|v| v.trim().parse::<u32>().ok());
    let mut part = Part::default();
    let mut scale = 1.0;
    let mut current: Option<(u32, Object)> = None;
    // The property group being read: `<basematerials>` or `<colorgroup>`.
    let mut group: Option<(u32, MaterialGroup)> = None;
    // The texture coordinates being read.
    let mut coordinates: Option<(u32, TextureGroup)> = None;
    let mut reader = NsReader::from_str(text);
    loop {
        let (namespace, event) = reader
            .read_resolved_event()
            .map_err(|e| ThreeMfError::Xml {
                part: name.to_string(),
                message: e.to_string(),
            })?;
        let core = matches!(namespace, ResolveResult::Bound(Namespace(CORE_NS)));
        let material = matches!(namespace, ResolveResult::Bound(Namespace(MATERIAL_NS)));
        // An empty element has no end.
        let empty = matches!(event, Event::Empty(_));
        match event {
            Event::Eof => break,
            Event::End(element) if core && element.local_name().into_inner() == "object" => {
                if let Some((id, mut object)) = current.take() {
                    split_partly_painted(&mut object);
                    part.objects.insert(id, object);
                }
            }
            Event::End(element)
                if (core && element.local_name().into_inner() == "basematerials")
                    || (material && element.local_name().into_inner() == "colorgroup") =>
            {
                if let Some((id, entries)) = group.take() {
                    part.materials.insert(id, entries);
                }
            }
            Event::Start(element) | Event::Empty(element)
                if (core && element.local_name().into_inner() == "basematerials")
                    || (material && element.local_name().into_inner() == "colorgroup") =>
            {
                let [id] = attributes(&element, ["id"]);
                let found = number(id).map(|id| {
                    let blends = element.local_name().into_inner() == "colorgroup";
                    let entries = Vec::new();
                    (id, MaterialGroup { blends, entries })
                });
                match found {
                    Some((id, read)) if empty => {
                        part.materials.insert(id, read);
                    }
                    found => group = found,
                }
            }
            Event::End(element)
                if material && element.local_name().into_inner() == "texture2dgroup" =>
            {
                if let Some((id, read)) = coordinates.take() {
                    part.texture_groups.insert(id, read);
                }
            }
            Event::Start(element) | Event::Empty(element) if material => {
                match element.local_name().into_inner() {
                    "color" => {
                        if let Some((_, read)) = &mut group {
                            let [value] = attributes(&element, ["color"]);
                            read.entries.push(Material {
                                name: None,
                                colour: value.as_deref().and_then(colour),
                            });
                        }
                    }
                    "texture2d" => {
                        let [id, path, u, v] =
                            attributes(&element, ["id", "path", "tilestyleu", "tilestylev"]);
                        if let (Some(id), Some(path)) = (number(id), path) {
                            let texture = Texture {
                                path,
                                tile: [Tile::parse(u.as_deref()), Tile::parse(v.as_deref())],
                            };
                            part.textures.insert(id, texture);
                        }
                    }
                    "texture2dgroup" => {
                        let [id, texture] = attributes(&element, ["id", "texid"]);
                        if let (Some(id), Some(texture)) = (number(id), number(texture)) {
                            let read = TextureGroup {
                                texture,
                                coordinates: Vec::new(),
                            };
                            if empty {
                                part.texture_groups.insert(id, read);
                            } else {
                                coordinates = Some((id, read));
                            }
                        }
                    }
                    "tex2coord" => {
                        if let Some((_, read)) = &mut coordinates {
                            let [u, v] = attributes(&element, ["u", "v"]);
                            let value = |text: Option<String>| {
                                text.and_then(|t| t.trim().parse::<f64>().ok())
                                    .filter(|t| t.is_finite())
                            };
                            let uv = value(u).zip(value(v)).map(|(u, v)| [u, v]);
                            read.coordinates.push(uv);
                        }
                    }
                    _ => {}
                }
            }
            Event::Start(element) | Event::Empty(element)
                if core && element.local_name().into_inner() == "base" =>
            {
                if let Some((_, read)) = &mut group {
                    let [name, value] = attributes(&element, ["name", "displaycolor"]);
                    read.entries.push(Material {
                        name: name.map(|n| n.trim().chars().take(MAX_MATERIAL_NAME).collect()),
                        colour: value.as_deref().and_then(colour),
                    });
                }
            }
            Event::Start(element) | Event::Empty(element) if core => {
                match element.local_name().into_inner() {
                    "model" => {
                        let [unit, required] = attributes(&element, ["unit", "requiredextensions"]);
                        let required = required.unwrap_or_default();
                        if let Some(unit) = unit {
                            scale =
                                unit_scale(&unit).ok_or(ThreeMfError::UnsupportedUnit { unit })?;
                        }
                        for attribute in element.attributes().flatten() {
                            // Most writers declare every extension they know;
                            // only the ones marked as required matter.
                            let prefix = attribute.key.into_inner().strip_prefix("xmlns:");
                            if prefix.is_some_and(|p| required.split_whitespace().any(|r| r == p))
                                && attribute.value != CORE_NS
                                && attribute.value != PRODUCTION_NS
                                && attribute.value != MATERIAL_NS
                            {
                                part.extensions.push(attribute.value.into_owned());
                            }
                        }
                    }
                    "object" => {
                        let [id, kind, name, pid, pindex] =
                            attributes(&element, ["id", "type", "name", "pid", "pindex"]);
                        let id = id
                            .and_then(|v| v.trim().parse().ok())
                            .ok_or_else(|| invalid("object", "id"))?;
                        let object = Object {
                            name,
                            printable: kind.is_none_or(|k| k == "model"),
                            pid: number(pid),
                            pindex: number(pindex),
                            ..Object::default()
                        };
                        // Also covers an empty `<object/>`, which has no end tag.
                        part.objects.insert(id, Object::default());
                        current = Some((id, object));
                    }
                    "vertex" => {
                        if let Some((_, object)) = &mut current {
                            let mut vertex = [0.0; 3];
                            let values = attributes(&element, ["x", "y", "z"]);
                            for ((slot, value), axis) in
                                vertex.iter_mut().zip(values).zip(["x", "y", "z"])
                            {
                                let value: f64 = value
                                    .and_then(|v| v.trim().parse().ok())
                                    .ok_or_else(|| invalid("vertex", axis))?;
                                *slot = value * scale;
                            }
                            object.vertices.push(vertex);
                        }
                    }
                    "triangle" => {
                        if let Some((_, object)) = &mut current {
                            let mut triangle = [0u32; 3];
                            let [v1, v2, v3, pid, p1, p2, p3] =
                                attributes(&element, ["v1", "v2", "v3", "pid", "p1", "p2", "p3"]);
                            for ((slot, value), corner) in triangle
                                .iter_mut()
                                .zip([v1, v2, v3])
                                .zip(["v1", "v2", "v3"])
                            {
                                *slot = value
                                    .and_then(|v| v.trim().parse().ok())
                                    .ok_or_else(|| invalid("triangle", corner))?;
                            }
                            let property =
                                [pid, p1, p2, p3].map(|value| number(value).unwrap_or(NONE));
                            if property[..2] != [NONE, NONE] || !object.properties.is_empty() {
                                object.properties.resize(object.triangles.len(), [NONE; 4]);
                                object.properties.push(property);
                            }
                            let found = paint(&reader, &element, &mut part.unread_paint);
                            part.approximated_paint += found.approximated;
                            let at = object.triangles.len();
                            if found.seam != SeamPaint::None {
                                object.seams.resize(at, SeamPaint::None);
                                object.seams.push(found.seam);
                            }
                            if found.support != SeamPaint::None {
                                object.supports.resize(at, SeamPaint::None);
                                object.supports.push(found.support);
                            }
                            if found.colour > 0 {
                                object.colours.resize(at, 0);
                                object.colours.push(found.colour);
                            }
                            if let Some((kind, code, codes)) = found.split {
                                object.partial.push((at, kind, code, codes));
                            }
                            object.triangles.push(triangle);
                        }
                    }
                    "component" => {
                        if let Some((_, object)) = &mut current {
                            object
                                .components
                                .push(reference(&element, "component", scale)?);
                        }
                    }
                    "item" => part.build.push(reference(&element, "item", scale)?),
                    _ => {}
                }
            }
            _ => {}
        }
    }
    Ok(part)
}

/// The painting of one `<triangle>`.
#[derive(Default)]
struct Painting {
    seam: SeamPaint,
    support: SeamPaint,
    /// The extruder painted, from 1; 0 for none.
    colour: u32,
    /// 1 if a code of another slicer paints the triangle with several
    /// states that are not all kept, else 0.
    approximated: usize,
    /// The code the triangle is split by and its kind: 0 seam, 1 support,
    /// 2 colour; and whose code it is.
    split: Option<(usize, String, Codes)>,
}

/// The painting of a `<triangle>`: its `seam` and `support` attributes in
/// [`PAINT_NS`], and the codes of other slicers ([`decode_painting`]);
/// this slicer's own attributes come first. Counts in `unread` the painting
/// it carries that is not read: other values of the own attributes, codes
/// that cannot be read, and other attributes that slicers paint triangles
/// with (by name: `paint_` at the start or `segmentation` in it).
fn paint(
    reader: &NsReader<&[u8]>,
    element: &BytesStart<'_>,
    unread: &mut BTreeMap<String, usize>,
) -> Painting {
    let mut found = Painting::default();
    let mut own = Painting::default();
    for attribute in element.attributes().flatten() {
        let (namespace, local) = reader.resolver().resolve_attribute(attribute.key);
        let local = local.into_inner();
        let value = attribute
            .normalized_value(quick_xml::XmlVersion::Implicit1_0)
            .unwrap_or_default();
        let value = value.trim();
        if matches!(namespace, ResolveResult::Bound(Namespace(PAINT_NS))) {
            let state = match value {
                "enforce" => SeamPaint::Enforce,
                "block" => SeamPaint::Block,
                _ => SeamPaint::None,
            };
            match local {
                "seam" if state != SeamPaint::None => own.seam = state,
                "support" if state != SeamPaint::None => own.support = state,
                _ => *unread.entry(format!("{local}=\"{value}\"")).or_default() += 1,
            }
            continue;
        }
        let kind = match local {
            "paint_seam" | "custom_seam" => 0,
            "paint_supports" | "custom_supports" => 1,
            "paint_color" | "mmu_segmentation" => 2,
            _ => {
                if local.starts_with("paint_") || local.contains("segmentation") {
                    *unread.entry(local.to_string()).or_default() += 1;
                }
                continue;
            }
        };
        let codes = if local.starts_with("paint_") {
            Codes::Orca
        } else {
            Codes::Prusa
        };
        let Some((state, mixed)) = decode_painting(value, codes) else {
            *unread.entry(local.to_string()).or_default() += 1;
            continue;
        };
        if mixed {
            // The triangle is split by one of its codes, the colour before
            // the support before the seam; the others count as a whole.
            match &found.split {
                Some((other, ..)) => {
                    found.approximated = 1;
                    if *other < kind {
                        found.split = Some((kind, value.to_owned(), codes));
                    }
                }
                None => found.split = Some((kind, value.to_owned(), codes)),
            }
        }
        match kind {
            0 => found.seam = seam_state(state),
            1 => found.support = seam_state(state),
            _ => found.colour = state,
        }
    }
    if own.seam != SeamPaint::None {
        found.seam = own.seam;
    }
    if own.support != SeamPaint::None {
        found.support = own.support;
    }
    found
}

/// What a state of a seam or support code asks for.
fn seam_state(state: u32) -> SeamPaint {
    match state {
        1 => SeamPaint::Enforce,
        2 => SeamPaint::Block,
        _ => SeamPaint::None,
    }
}

/// Splits the triangles of `object` that are painted in part, and their
/// neighbours where they would be left with a corner in the middle of an
/// edge. A code that cannot be split leaves its triangle whole.
fn split_partly_painted(object: &mut Object) {
    let partial = std::mem::take(&mut object.partial);
    let count = object.vertices.len() as u32;
    if partial.is_empty() || object.triangles.iter().flatten().any(|&v| v >= count) {
        return;
    }
    // Everything a triangle carries goes with its parts.
    let len = object.triangles.len();
    let properties = !object.properties.is_empty();
    object.properties.resize(len, [NONE; 4]);
    object.seams.resize(len, SeamPaint::None);
    object.supports.resize(len, SeamPaint::None);
    object.colours.resize(len, 0);
    let mut of: Vec<(TriangleProperty, SeamPaint, SeamPaint, u32)> = (0..len)
        .map(|i| {
            (
                object.properties[i],
                object.seams[i],
                object.supports[i],
                object.colours[i],
            )
        })
        .collect();
    let mut midpoints = paint_split::Midpoints::new();
    for (at, kind, code, codes) in partial {
        let corners = object.triangles[at];
        let split = paint_split::split(&code, codes, corners, &mut object.vertices, &mut midpoints);
        for (i, (triangle, state)) in split.into_iter().flatten().enumerate() {
            let mut own = of[at];
            match kind {
                0 => own.1 = seam_state(state),
                1 => own.2 = seam_state(state),
                _ => own.3 = state,
            }
            // The first part takes the place of the triangle.
            if i == 0 {
                object.triangles[at] = triangle;
                of[at] = own;
            } else {
                object.triangles.push(triangle);
                of.push(own);
            }
        }
    }
    paint_split::close_gaps(&mut object.triangles, &mut of, &midpoints);
    object.properties = if properties {
        of.iter().map(|o| o.0).collect()
    } else {
        Vec::new()
    };
    object.seams = of.iter().map(|o| o.1).collect();
    object.supports = of.iter().map(|o| o.2).collect();
    object.colours = of.iter().map(|o| o.3).collect();
}

/// The state that covers most of a triangle in the painting code of Orca
/// Slicer, Bambu Studio and PrusaSlicer, and whether other states cover
/// some of it; `None` for a code that cannot be read. For seams and
/// supports 1 enforces and 2 blocks, for colours a state is the extruder
/// from 1; 0 is unpainted.
///
/// The code is hexadecimal; read from its last digit to its first, each
/// digit gives four bits, lowest first. Taken four bits at a time, it
/// lists the triangle and the smaller ones it is split into, depth first:
/// the lowest two bits are the number of split sides (0 for a triangle
/// that is not split, which has one more than that many parts), for one
/// that is not split the upper two bits are its state, where 3 means the
/// state is 3 more than the next four bits. In the codes of PrusaSlicer
/// 14 in these four bits means the state is 17 more than the eight bits
/// after them; in those of the others 15 adds 15 and four more bits follow
/// ([`paint_split::leaf_state`]).
// Taken from PrusaSlicer (src/libslic3r/TriangleSelector.cpp,
// TriangleSelector::deserialize, and src/libslic3r/Model.cpp,
// FacetsAnnotation::set_triangle_from_string; AGPL-3.0), whose format Orca
// Slicer and Bambu Studio keep. The commit read was not recorded; the format
// is that of version 2.9.4, commit
// 69c8e569410efe82259e706cd09a05ea82da9359, except for the long states.
// ponytail: the parts of a split triangle count alike, while a triangle
// split on one or two sides has parts of different sizes; the state that
// covers most is then only nearly right.
fn decode_painting(code: &str, codes: Codes) -> Option<(u32, bool)> {
    let mut bits = Vec::with_capacity(code.len() * 4);
    for digit in code.chars().rev() {
        let digit = digit.to_digit(16)?;
        bits.extend((0..4).map(|i| (digit >> i) & 1));
    }
    let mut at = 0;
    let mut nibble = || -> Option<u32> {
        let four = bits.get(at..at + 4)?;
        at += 4;
        Some(four.iter().enumerate().map(|(i, b)| b << i).sum())
    };
    let mut shares: BTreeMap<u32, f64> = BTreeMap::new();
    // The parts still to read of every split triangle above, and the
    // share of each of them.
    let mut open: Vec<(u32, f64)> = Vec::new();
    let mut share = 1.0;
    loop {
        let node = nibble()?;
        let sides = node & 0b11;
        if sides > 0 {
            if open.len() >= 32 {
                return None;
            }
            open.push((sides + 1, share / f64::from(sides + 1)));
        } else {
            let state = paint_split::leaf_state(node, codes, &mut nibble)?;
            *shares.entry(state).or_default() += share;
            loop {
                match open.last_mut() {
                    None => {
                        let (&state, _) = shares
                            .iter()
                            .max_by(|a, b| a.1.total_cmp(b.1).then(b.0.cmp(a.0)))?;
                        return Some((state, shares.len() > 1));
                    }
                    Some((left, _)) if *left > 1 => {
                        *left -= 1;
                        break;
                    }
                    Some(_) => {
                        open.pop();
                    }
                }
            }
        }
        share = open.last()?.1;
    }
}

/// Finds the root model part through the package relationships.
fn root_part(rels: &str) -> Option<String> {
    let mut reader = NsReader::from_str(rels);
    loop {
        match reader.read_resolved_event().ok()?.1 {
            Event::Eof => return None,
            Event::Start(element) | Event::Empty(element)
                if element.local_name().into_inner() == "Relationship" =>
            {
                let [kind, target] = attributes(&element, ["Type", "Target"]);
                if kind.as_deref() == Some(MODEL_RELATIONSHIP) {
                    return target;
                }
            }
            _ => {}
        }
    }
}

/// An opened 3MF package and the model parts read from it so far.
pub(crate) struct Package<'a> {
    archive: zip::ZipArchive<Cursor<&'a [u8]>>,
    pub(crate) parts: HashMap<String, Part>,
}

impl<'a> Package<'a> {
    /// Opens a package and reads its root model part. Returns the package
    /// and the name of the root part.
    pub(crate) fn open(bytes: &'a [u8]) -> Result<(Self, String), ThreeMfError> {
        let archive = zip::ZipArchive::new(Cursor::new(bytes))
            .map_err(|e| ThreeMfError::Archive(e.to_string()))?;
        let mut package = Package::from_archive(archive);
        let root = match package.read("_rels/.rels")? {
            Some(rels) => root_part(&rels).ok_or_else(|| ThreeMfError::MissingPart {
                part: DEFAULT_MODEL_PART.to_string(),
            })?,
            None => DEFAULT_MODEL_PART.to_string(),
        };
        let root = root.trim_start_matches('/').to_string();
        package.load(&root)?;
        Ok((package, root))
    }

    /// A package with no model part read yet.
    pub(crate) fn from_archive(archive: zip::ZipArchive<Cursor<&'a [u8]>>) -> Self {
        Package {
            archive,
            parts: HashMap::new(),
        }
    }

    /// Reads a part as text. Part names are case-insensitive and may be
    /// written with a leading slash.
    pub(crate) fn read(&mut self, name: &str) -> Result<Option<String>, ThreeMfError> {
        self.read_limited(name, MAX_PART_BYTES)
    }

    /// Like [`Package::read`], but fails with [`ThreeMfError::TooLarge`]
    /// for a part of more than `limit` bytes.
    pub(crate) fn read_limited(
        &mut self,
        name: &str,
        limit: u64,
    ) -> Result<Option<String>, ThreeMfError> {
        let wanted = name.trim_start_matches('/').to_string();
        let Some(bytes) = self.read_bytes(name, limit)? else {
            return Ok(None);
        };
        String::from_utf8(bytes)
            .map(Some)
            .map_err(|e| ThreeMfError::Xml {
                part: wanted,
                message: e.to_string(),
            })
    }

    /// Reads a part as bytes, for parts that are not text such as meshes
    /// in an application's own folder; fails with
    /// [`ThreeMfError::TooLarge`] for a part of more than `limit` bytes.
    pub(crate) fn read_bytes(
        &mut self,
        name: &str,
        limit: u64,
    ) -> Result<Option<Vec<u8>>, ThreeMfError> {
        let wanted = name.trim_start_matches('/');
        let Some(actual) = self
            .archive
            .file_names()
            .flatten()
            .find(|candidate| candidate.eq_ignore_ascii_case(wanted))
            .map(std::borrow::Cow::into_owned)
        else {
            return Ok(None);
        };
        let file = self
            .archive
            .by_name(&actual)
            .map_err(|e| ThreeMfError::Archive(e.to_string()))?;
        let mut bytes = Vec::new();
        file.take(limit + 1)
            .read_to_end(&mut bytes)
            .map_err(|e| ThreeMfError::Archive(e.to_string()))?;
        if bytes.len() as u64 > limit {
            return Err(ThreeMfError::TooLarge);
        }
        Ok(Some(bytes))
    }

    fn load(&mut self, name: &str) -> Result<(), ThreeMfError> {
        if !self.parts.contains_key(name) {
            let text = self.read(name)?.ok_or_else(|| ThreeMfError::MissingPart {
                part: name.to_string(),
            })?;
            self.parts
                .insert(name.to_string(), parse_part(name, &text)?);
        }
        Ok(())
    }

    /// Decodes the textures that the triangles of object `object` of the
    /// model part `part` use, unless `materials` holds them already. A
    /// texture that cannot be read is noted, not an error.
    fn load_textures(&mut self, part: &str, object: u32, materials: &mut Materials) {
        let Some(holder) = self.parts.get(part) else {
            return;
        };
        let Some(object) = holder.objects.get(&object) else {
            return;
        };
        if holder.texture_groups.is_empty() {
            return;
        }
        let known = materials.images.get(part);
        let mut wanted: Vec<(u32, Option<Texture>)> = Vec::new();
        let mut last = NONE;
        let pids = (object.pid.into_iter()).chain(object.properties.iter().map(|p| p[0]));
        for pid in pids.filter(|&pid| pid != NONE) {
            if pid == last {
                continue;
            }
            last = pid;
            let Some(group) = holder.texture_groups.get(&pid) else {
                continue;
            };
            let id = group.texture;
            if known.is_none_or(|known| !known.contains_key(&id))
                && wanted.iter().all(|(w, _)| *w != id)
            {
                wanted.push((id, holder.textures.get(&id).cloned()));
            }
        }
        for (id, texture) in wanted {
            let image = match &texture {
                None => Err(format!("texture {id} does not exist")),
                Some(texture) => self.read_texture(texture),
            };
            let image = image
                .map_err(|reason| {
                    let name = texture.map_or_else(|| id.to_string(), |t| t.path);
                    materials.unreadable.push((name, reason));
                })
                .ok();
            (materials.images.entry(part.to_string()).or_default()).insert(id, image);
        }
    }

    /// Reads and decodes a texture image, PNG or JPEG by its first bytes
    /// (JPEG with the integer decoder of [`crate::jpeg`], which gives every
    /// platform the same pixels).
    fn read_texture(&mut self, texture: &Texture) -> Result<Image, String> {
        let bytes = self
            .read_bytes(&texture.path, MAX_TEXTURE_BYTES)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| "the package has no such part".to_string())?;
        if bytes.starts_with(&[0xFF, 0xD8]) {
            let (width, height, pixels) = crate::jpeg::decode(&bytes, MAX_TEXTURE_PIXELS)?;
            return Ok(Image {
                width,
                height,
                pixels,
            });
        }
        Image::decode_png(&bytes)
    }

    /// Appends the object `reference` points to, with all its components
    /// except those of the objects in `top.leave_out`, and gives the new
    /// triangles their extruders as `top` says.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn emit(
        &mut self,
        part: &str,
        reference: &Reference,
        outer: &Transform,
        depth: usize,
        skipped: &mut usize,
        mesh: &mut Mesh,
        mut top: Emit<'_>,
    ) -> Result<(), ThreeMfError> {
        if depth > MAX_DEPTH {
            return Err(ThreeMfError::ComponentCycle);
        }
        let part = match &reference.path {
            Some(path) => path.trim_start_matches('/').to_string(),
            None => part.to_string(),
        };
        self.load(&part)?;
        if let Some(materials) = top.materials.as_deref_mut() {
            self.load_textures(&part, reference.object, materials);
        }
        let transform = then(&reference.transform, outer);
        let unknown = ThreeMfError::UnknownObject {
            object: reference.object,
        };
        let holder = self.parts.get(&part).ok_or(unknown.clone())?;
        let object = holder
            .objects
            .get(&reference.object)
            .ok_or(unknown.clone())?;
        if !object.printable {
            *skipped += 1;
            return Ok(());
        }

        if mesh.triangles.len() + object.triangles.len() > MAX_TRIANGLES {
            return Err(ThreeMfError::TooLarge);
        }
        let offset = mesh.vertices.len() as u32;
        let count = object.vertices.len() as u32;
        let mirrored = determinant(&transform) < 0.0;
        for vertex in &object.vertices {
            let moved = apply(&transform, *vertex);
            if moved.iter().any(|c| !c.is_finite()) {
                return Err(ThreeMfError::NonFiniteCoordinate);
            }
            mesh.vertices.push(moved);
        }
        let first = mesh.triangles.len();
        // The last property looked up, as most triangles in a row share one.
        let mut last: Option<(PropertyKey, Option<u32>)> = None;
        // The triangles painted with a colour and the extruder, from 0.
        let mut painted: Vec<(usize, u32)> = Vec::new();
        for (index, &[a, b, c]) in object.triangles.iter().enumerate() {
            if a >= count || b >= count || c >= count {
                return Err(ThreeMfError::InvalidIndex {
                    object: reference.object,
                });
            }
            if a == b || b == c || a == c {
                continue;
            }
            // A mirroring transform turns the solid inside out.
            let (b, c) = if mirrored { (c, b) } else { (b, c) };
            mesh.triangles.push([a + offset, b + offset, c + offset]);
            if let Some(&seam) = object.seams.get(index) {
                mesh.set_seam(mesh.triangles.len() - 1, seam);
            }
            if let Some(&support) = object.supports.get(index) {
                mesh.set_support(mesh.triangles.len() - 1, support);
            }
            if let Some(&colour) = object.colours.get(index).filter(|&&c| c > 0) {
                painted.push((mesh.triangles.len() - 1, colour - 1));
            }
            let Some(materials) = top.materials.as_deref_mut() else {
                continue;
            };
            let [pid, p1, p2, p3] = object.properties.get(index).copied().unwrap_or([NONE; 4]);
            let Some(pid) = given(pid).or(object.pid) else {
                continue;
            };
            // Without `p1` the object's property covers the whole triangle;
            // `p2` and `p3` default to `p1`.
            let corners = match given(p1) {
                Some(p1) => [p1, given(p2).unwrap_or(p1), given(p3).unwrap_or(p1)],
                None => [object.pindex.unwrap_or(0); 3],
            };
            let key = (pid, corners);
            let colour = match last {
                Some((known, colour)) if known == key => colour,
                _ => {
                    let colour = materials.colour(&part, holder, key);
                    last = Some((key, colour));
                    colour
                }
            };
            match colour {
                None => materials.unknown += 1,
                Some(colour) => {
                    materials.entries[colour as usize].triangles += 1;
                    mesh.extruders.resize(mesh.triangles.len() - 1, 0);
                    mesh.extruders.push(PENDING | colour);
                }
            }
        }
        if !mesh.extruders.is_empty() || !painted.is_empty() {
            mesh.extruders.resize(mesh.triangles.len(), 0);
        }
        // Painted colours outlast the extruders of the object and its
        // parts, until [`finish_paint`].
        for (index, extruder) in painted {
            mesh.extruders[index] = PAINTED | extruder;
        }
        if let Some(extruder) = top.extruder {
            give_extruder(mesh, first, extruder);
        }

        // Components are indexed rather than borrowed, because loading the
        // parts they refer to changes the part table.
        let components = object.components.len();
        for index in 0..components {
            let component = self
                .parts
                .get(&part)
                .and_then(|p| p.objects.get(&reference.object))
                .map(|o| &o.components[index])
                .ok_or(unknown.clone())?;
            let component = Reference {
                path: component.path.clone(),
                object: component.object,
                transform: component.transform,
            };
            if top.leave_out.contains(&component.object) {
                continue;
            }
            let first = mesh.triangles.len();
            let inner = Emit {
                materials: top.materials.as_deref_mut(),
                ..Emit::default()
            };
            self.emit(
                &part,
                &component,
                &transform,
                depth + 1,
                skipped,
                mesh,
                inner,
            )?;
            let own = top.parts.iter().find(|(id, _)| *id == component.object);
            if let Some(extruder) = own.map(|(_, extruder)| *extruder).or(top.extruder) {
                give_extruder(mesh, first, extruder);
            }
        }
        Ok(())
    }
}

/// What [`Package::emit`] does with the object it appends besides placing
/// it.
#[derive(Default)]
pub(crate) struct Emit<'a> {
    /// Components of the object (by the identifier of the object they
    /// refer to) that are left out.
    pub(crate) leave_out: &'a [u32],
    /// Extruder of the object, from 0, over those of its materials.
    pub(crate) extruder: Option<u32>,
    /// Extruders of components of the object (by the identifier of the
    /// object they refer to), from 0, over the object's.
    pub(crate) parts: &'a [(u32, u32)],
    /// Gives the materials of the triangles their extruders; without it
    /// they print with extruder 0.
    pub(crate) materials: Option<&'a mut Materials>,
}

/// A decoded texture image: red, green and blue of every pixel, row by
/// row from the top.
#[derive(Debug, Clone)]
pub(crate) struct Image {
    width: usize,
    height: usize,
    pixels: Vec<[u8; 3]>,
}

impl Image {
    /// Decodes a PNG image; opacity is dropped, as for a texture that is
    /// the only property of a triangle.
    fn decode_png(bytes: &[u8]) -> Result<Self, String> {
        let limits = png::Limits {
            bytes: (MAX_TEXTURE_PIXELS * 8) as usize,
        };
        let mut decoder = png::Decoder::new_with_limits(Cursor::new(bytes), limits);
        decoder.set_transformations(png::Transformations::normalize_to_color8());
        let mut reader = decoder.read_info().map_err(|e| e.to_string())?;
        let (width, height) = reader.info().size();
        if u64::from(width) * u64::from(height) > MAX_TEXTURE_PIXELS {
            return Err(format!(
                "{width} x {height} pixels, more than {MAX_TEXTURE_PIXELS}"
            ));
        }
        let size = reader
            .output_buffer_size()
            .ok_or_else(|| "too large".to_string())?;
        let mut buffer = vec![0; size];
        let frame = reader.next_frame(&mut buffer).map_err(|e| e.to_string())?;
        let channels = match frame.color_type {
            png::ColorType::Grayscale => 1,
            png::ColorType::GrayscaleAlpha => 2,
            png::ColorType::Rgb => 3,
            png::ColorType::Rgba => 4,
            png::ColorType::Indexed => return Err("palette not expanded".to_string()),
        };
        let (width, height) = (frame.width as usize, frame.height as usize);
        let mut pixels = Vec::with_capacity(width * height);
        for row in buffer.chunks(frame.line_size.max(1)).take(height) {
            for pixel in row.chunks_exact(channels).take(width) {
                pixels.push(match pixel {
                    [r, g, b, ..] if channels >= 3 => [*r, *g, *b],
                    [grey, ..] => [*grey; 3],
                    [] => [0; 3],
                });
            }
        }
        if pixels.len() != width * height || pixels.is_empty() {
            return Err("the image data is incomplete".to_string());
        }
        Ok(Self {
            width,
            height,
            pixels,
        })
    }

    /// The pixel at texture coordinates `uv` (0, 0 the lower left corner,
    /// 1, 1 the upper right), brought into the texture as `tile` says.
    fn sample(&self, tile: [Tile; 2], uv: [f64; 2]) -> [u8; 3] {
        let [u, v] = [tile[0].apply(uv[0]), tile[1].apply(uv[1])];
        let x = ((u * self.width as f64).floor() as usize).min(self.width - 1);
        let y = (((1.0 - v) * self.height as f64).floor() as usize).min(self.height - 1);
        self.pixels[y * self.width + x]
    }
}

/// A colour of the model: a material (an entry of a property group) or the
/// colour of a gradient or a texture at the centre of a triangle.
#[derive(Debug, Clone)]
struct Colour {
    /// The material, `None` for a colour of a gradient or texture.
    material: Option<Material>,
    /// The colour in red, green and blue, if known.
    rgb: Option<[u8; 3]>,
    /// How many triangles have it.
    triangles: usize,
}

/// The colours of the triangles read so far, in the order the triangles
/// first use them, whose extruders are chosen once the whole model is read
/// (see [`Materials::resolve`]). A material is an entry of a property group,
/// so two entries of the same colour are two materials; colours of
/// gradients and textures count once per colour.
#[derive(Default)]
pub(crate) struct Materials {
    /// The index of every material in use, by model part, property group
    /// and index.
    materials: BTreeMap<String, HashMap<(u32, u32), u32>>,
    /// The index of every colour of a gradient or texture.
    blended: HashMap<[u8; 3], u32>,
    entries: Vec<Colour>,
    /// The decoded textures by model part and identifier, `None` for one
    /// that cannot be read.
    images: BTreeMap<String, HashMap<u32, Option<Image>>>,
    /// Textures that cannot be read: their path and why.
    unreadable: Vec<(String, String)>,
    /// Triangles whose property is not a colour: an entry of a group that
    /// is not read, of a texture that cannot be read, or one that does not
    /// exist.
    unknown: usize,
}

/// The extruders [`Materials::resolve`] chose for the colours of a model.
struct Resolution {
    /// The extruder of every colour, from 0.
    extruders: Vec<u32>,
    /// Whether every colour took the extruder with the nearest filament
    /// colour, rather than the materials extruders in the order of first
    /// use.
    nearest: bool,
    /// Materials beyond [`MAX_MATERIALS`], which print with extruder 0.
    beyond: usize,
    /// Whether the colours of gradients and textures had nothing to be
    /// compared with.
    unmatched: bool,
}

impl Resolution {
    /// Gives the triangles of `mesh` that wait for the extruder of their
    /// colour their extruder.
    fn apply(&self, mesh: &mut Mesh) {
        let mut pending = false;
        for extruder in &mut mesh.extruders {
            if *extruder >= PENDING {
                pending = true;
                let index = (*extruder - PENDING) as usize;
                *extruder = self.extruders.get(index).copied().unwrap_or(0);
            }
        }
        if pending && mesh.extruders.iter().all(|&e| e == 0) {
            mesh.extruders.clear();
        }
    }
}

/// Square of the distance of two colours in red, green and blue.
fn distance(a: [u8; 3], b: [u8; 3]) -> u32 {
    (0..3)
        .map(|i| (i32::from(a[i]) - i32::from(b[i])).unsigned_abs().pow(2))
        .sum()
}

/// Which of `targets` (colour and extruder) lies nearest to `colour`; the
/// first of equally near ones.
fn nearest(targets: &[([u8; 3], u32)], colour: [u8; 3]) -> Option<u32> {
    (targets.iter())
        .min_by_key(|(target, _)| distance(*target, colour))
        .map(|(_, extruder)| *extruder)
}

impl Materials {
    /// The index of the colour that the property `key.1` (the indices at
    /// the three corners) of property group `key.0` gives a triangle of
    /// the model part `holder`, named `part`; `None` if it is no colour.
    fn colour(&mut self, part: &str, holder: &Part, key: PropertyKey) -> Option<u32> {
        let (pid, corners) = key;
        if let Some(group) = holder.materials.get(&pid) {
            if !group.blends || corners.iter().all(|&c| c == corners[0]) {
                return self.material(part, group, (pid, corners[0]));
            }
            // A colour gradient, linear in sRGB across the triangle: at its
            // centre the mean of the corners.
            let mut sum = [0u32; 3];
            for corner in corners {
                let rgb = group.entries.get(corner as usize)?.colour?;
                for (total, channel) in sum.iter_mut().zip(rgb) {
                    *total += u32::from(channel);
                }
            }
            return Some(self.blended(sum.map(|total| ((total + 1) / 3) as u8)));
        }
        let group = holder.texture_groups.get(&pid)?;
        let texture = holder.textures.get(&group.texture)?;
        let image = self.images.get(part)?.get(&group.texture)?.as_ref()?;
        let mut centre = [0.0; 2];
        for corner in corners {
            let uv = (*group.coordinates.get(corner as usize)?)?;
            centre[0] += uv[0] / 3.0;
            centre[1] += uv[1] / 3.0;
        }
        let rgb = image.sample(texture.tile, centre);
        Some(self.blended(rgb))
    }

    /// The index of entry `key.1` of the material group `group`, whose
    /// identifier is `key.0`, of the model part `part`.
    fn material(&mut self, part: &str, group: &MaterialGroup, key: (u32, u32)) -> Option<u32> {
        let material = group.entries.get(key.1 as usize)?;
        if let Some(&index) = self.materials.get(part).and_then(|known| known.get(&key)) {
            return Some(index);
        }
        let index = self.push(Colour {
            material: Some(material.clone()),
            rgb: material.colour,
            triangles: 0,
        });
        (self.materials.entry(part.to_string()).or_default()).insert(key, index);
        Some(index)
    }

    /// The index of the colour `rgb` of a gradient or texture.
    fn blended(&mut self, rgb: [u8; 3]) -> u32 {
        if let Some(&index) = self.blended.get(&rgb) {
            return index;
        }
        let index = self.push(Colour {
            material: None,
            rgb: Some(rgb),
            triangles: 0,
        });
        self.blended.insert(rgb, index);
        index
    }

    fn push(&mut self, colour: Colour) -> u32 {
        self.entries.push(colour);
        self.entries.len() as u32 - 1
    }

    /// Chooses the extruder of every colour. With `filaments` (the filament
    /// colours of the extruders in their order) and more than one colour,
    /// every colour takes the extruder whose filament colour lies nearest.
    /// Otherwise the materials take extruders in the order of first use, up
    /// to [`MAX_MATERIALS`], and the colours of gradients and textures the
    /// extruder of the material whose colour lies nearest (extruder 0 if
    /// there is none).
    fn resolve(&self, filaments: &[[u8; 3]]) -> Resolution {
        let materials = self.entries.iter().filter(|c| c.material.is_some()).count();
        let blended = self.entries.len() > materials;
        let mut resolution = Resolution {
            extruders: vec![0; self.entries.len()],
            nearest: !filaments.is_empty() && (materials > 1 || blended),
            beyond: 0,
            unmatched: false,
        };
        if resolution.nearest {
            let targets: Vec<([u8; 3], u32)> = (filaments.iter().enumerate())
                .map(|(extruder, rgb)| (*rgb, extruder as u32))
                .collect();
            for (extruder, colour) in resolution.extruders.iter_mut().zip(&self.entries) {
                *extruder = colour
                    .rgb
                    .and_then(|rgb| nearest(&targets, rgb))
                    .unwrap_or(0);
            }
            return resolution;
        }
        let mut targets: Vec<([u8; 3], u32)> = Vec::new();
        let mut next = 0;
        for (extruder, colour) in resolution.extruders.iter_mut().zip(&self.entries) {
            if colour.material.is_none() {
                continue;
            }
            if next < MAX_MATERIALS as u32 {
                *extruder = next;
                targets.extend(colour.rgb.map(|rgb| (rgb, next)));
                next += 1;
            } else {
                resolution.beyond += 1;
            }
        }
        for (extruder, colour) in resolution.extruders.iter_mut().zip(&self.entries) {
            if colour.material.is_none() {
                let found = colour.rgb.and_then(|rgb| nearest(&targets, rgb));
                resolution.unmatched |= found.is_none();
                *extruder = found.unwrap_or(0);
            }
        }
        resolution
    }

    /// Says which extruder prints which material, if there are several,
    /// how the colours of gradients and textures were matched, and what
    /// was not given one.
    fn report(&self, resolution: &Resolution, diagnostics: &mut Diagnostics) {
        let materials: Vec<(&Material, u32)> = (self.entries.iter())
            .zip(&resolution.extruders)
            .filter_map(|(colour, extruder)| Some((colour.material.as_ref()?, *extruder)))
            .take(MAX_MATERIALS)
            .collect();
        if materials.len() > 1 {
            let list: Vec<String> = (materials.iter())
                .map(|(material, extruder)| {
                    if resolution.nearest {
                        format!("{} with {}", material.describe(), extruder + 1)
                    } else {
                        format!("{} {}", extruder + 1, material.describe())
                    }
                })
                .collect();
            let colours: Vec<String> = (materials.iter())
                .map(|(material, _)| match material.colour {
                    Some([r, g, b]) => format!("#{r:02X}{g:02X}{b:02X}"),
                    None => "-".to_string(),
                })
                .collect();
            let extruders: Vec<String> = (materials.iter())
                .map(|(_, extruder)| (extruder + 1).to_string())
                .collect();
            let how = if resolution.nearest {
                "each prints with the extruder whose filament colour (filament_colours) lies nearest to its own".to_string()
            } else {
                format!(
                    "they print with extruders 1 to {} in the order the model first uses them",
                    materials.len()
                )
            };
            diagnostics.push(
                Diagnostic::warning(
                    "model.materials",
                    format!(
                        "the model has {} materials; {how} ({})",
                        materials.len() + resolution.beyond,
                        list.join(", ")
                    ),
                )
                .with("materials", materials.len())
                .with("colours", colours.join(" "))
                .with("extruders", extruders.join(" ")),
            );
        }
        if resolution.beyond > 0 {
            diagnostics.push(
                Diagnostic::warning(
                    "model.too_many_materials",
                    format!(
                        "the model has {} materials; the first {MAX_MATERIALS} get extruders of their own, the other {} print with extruder 1",
                        materials.len() + resolution.beyond,
                        resolution.beyond
                    ),
                )
                .with("materials", materials.len() + resolution.beyond)
                .with("limit", MAX_MATERIALS),
            );
        }
        let blended: Vec<&Colour> = (self.entries.iter())
            .filter(|colour| colour.material.is_none())
            .collect();
        if !blended.is_empty() {
            let triangles: usize = blended.iter().map(|colour| colour.triangles).sum();
            let how = if resolution.nearest {
                "the extruder whose filament colour (filament_colours) lies nearest"
            } else if resolution.unmatched {
                "extruder 1, since neither filament_colours nor materials of the model give colours to compare with"
            } else {
                "the extruder of the material whose colour lies nearest"
            };
            diagnostics.push(
                Diagnostic::warning(
                    "model.triangle_colours",
                    format!(
                        "{triangles} triangle(s) have the colour of a gradient or texture ({} colours, taken at the centre of each triangle); each prints with {how}",
                        blended.len()
                    ),
                )
                .with("triangles", triangles)
                .with("colours", blended.len()),
            );
        }
        if !self.unreadable.is_empty() {
            let list: Vec<String> = (self.unreadable.iter())
                .map(|(path, reason)| format!("{path} ({reason})"))
                .collect();
            let paths: Vec<&str> = self.unreadable.iter().map(|(p, _)| p.as_str()).collect();
            diagnostics.push(
                Diagnostic::warning(
                    "model.texture_unreadable",
                    format!(
                        "{} texture(s) cannot be read; their triangles print as if they had no colour: {}",
                        list.len(),
                        list.join(", ")
                    ),
                )
                .with("textures", paths.join(" ")),
            );
        }
        if self.unknown > 0 {
            diagnostics.push(
                Diagnostic::warning(
                    "model.unsupported_properties",
                    format!(
                        "{} triangle(s) have a property that is not a base material, a colour or a readable texture (a composite material or a missing one); they print as if they had none",
                        self.unknown
                    ),
                )
                .with("triangles", self.unknown),
            );
        }
    }
}

/// Name of the part in which Bambu Studio lists the objects of each plate.
pub(crate) const PLATE_PART: &str = "Metadata/model_settings.config";

/// A build plate: its number and the identifiers of the objects on it.
type Plate = (u32, Vec<u32>);

/// What a project file knows about the objects of its model: the build
/// plates, the extruder of every object that names one (from 0), the
/// extruder of every part of an object that names one (by object, the
/// identifier of the part and its extruder from 0), and the parts of every
/// object that are not printed (see [`HiddenPart`]).
#[derive(Default)]
struct ProjectLayout {
    plates: Vec<Plate>,
    extruders: HashMap<u32, u32>,
    part_extruders: HashMap<u32, Vec<(u32, u32)>>,
    hidden: HashMap<u32, Vec<HiddenPart>>,
}

/// A part of an object in a project of Orca Slicer or Bambu Studio that is
/// not printed: a modifier (`subtype="modifier_part"`), a negative volume
/// (`subtype="negative_part"`) or a support blocker or enforcer (any other
/// subtype than `normal_part`). The part's `id` is the identifier of the
/// object that the component of the object refers to, as the project files
/// seen so far have it.
#[derive(Debug, Clone, Copy, PartialEq)]
struct HiddenPart {
    id: u32,
    modifier: bool,
    negative: bool,
    /// A support blocker or enforcer.
    support: Option<SupportPart>,
}

/// What a support part of a project does (`subtype="support_blocker"` or
/// `"support_enforcer"` of a `<part>` in `Metadata/model_settings.config`).
// ponytail: the subtype names follow the part types the user documentation
// of Orca Slicer and Bambu Studio names; no project file with them was seen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SupportPart {
    /// No supports for the overhangs inside it.
    Blocker,
    /// Supports for the overhangs inside it.
    Enforcer,
}

/// Notes the part `element` of `object` in `hidden` if it is not printed
/// (see [`HiddenPart`]).
fn hide_part(
    element: &BytesStart,
    object: Option<u32>,
    hidden: &mut HashMap<u32, Vec<HiddenPart>>,
) {
    let [id, subtype] = attributes(element, ["id", "subtype"]);
    let id = id.and_then(|v| v.trim().parse::<u32>().ok());
    let subtype = subtype.unwrap_or_default();
    if let (Some(object), Some(id)) = (object, id)
        && !subtype.is_empty()
        && subtype != "normal_part"
    {
        hidden.entry(object).or_default().push(HiddenPart {
            id,
            modifier: subtype == "modifier_part",
            negative: subtype == "negative_part",
            support: match subtype.as_str() {
                "support_blocker" => Some(SupportPart::Blocker),
                "support_enforcer" => Some(SupportPart::Enforcer),
                _ => None,
            },
        });
    }
}

/// A build item of a project file read on its own (see
/// [`parse_3mf_plate_parts`]).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PlateObject {
    /// Identifier of the object the item places.
    pub id: u32,
    /// The printed parts, placed as the file positions the item.
    pub mesh: Mesh,
    /// The modifier parts of the object, which are not printed, placed
    /// like the item: the identifier of every part (as
    /// `Metadata/model_settings.config` names it) with its mesh.
    pub modifiers: Vec<(u32, Mesh)>,
    /// The modifiers among [`PlateObject::modifiers`] that name an
    /// extruder of their own: the identifier of the part and the extruder,
    /// from 0. The part of the object inside such a modifier prints with
    /// it.
    pub modifier_extruders: Vec<(u32, u32)>,
    /// The negative volumes of the object (parts with
    /// `subtype="negative_part"`), which are cut out of it, placed like
    /// the item.
    pub negatives: Vec<Mesh>,
    /// The support blockers and enforcers of the object, which are not
    /// printed, placed like the item.
    pub support_parts: Vec<(SupportPart, Mesh)>,
}

/// Reads the build plates of a Bambu Studio project, with the number of each
/// plate and the identifiers of the objects on it, and the extruder of each
/// object and of each of its parts that names one, counted from 0 (the file
/// counts from 1, and 0 leaves a part to its object's). The layout was
/// worked out from project files; text that does not fit it yields no
/// plates and no extruders.
// ponytail: the extruder of a part (also of a modifier) is read like that
// of its object, as a `<metadata key="extruder">` entry of the `<part>`;
// none of the project files seen so far gives a part an extruder of its
// own (checked against the projects in `corpus/`, see the test
// `project_extruders_of_real_files` of slicer-cli).
fn project(text: &str) -> ProjectLayout {
    let mut plates: Vec<Plate> = Vec::new();
    let mut extruders = HashMap::new();
    let mut part_extruders: HashMap<u32, Vec<(u32, u32)>> = HashMap::new();
    let mut hidden: HashMap<u32, Vec<HiddenPart>> = HashMap::new();
    let (mut in_plate, mut in_instance) = (false, false);
    let (mut object, mut in_part) = (None, false);
    // The identifier of the part being read.
    let mut part = None;
    let mut reader = quick_xml::Reader::from_str(text);
    loop {
        match reader.read_event() {
            Ok(Event::Start(element)) if element.local_name().into_inner() == "object" => {
                let [id] = attributes(&element, ["id"]);
                object = id.and_then(|v| v.trim().parse::<u32>().ok());
            }
            Ok(Event::Start(element)) if element.local_name().into_inner() == "part" => {
                in_part = true;
                let [id] = attributes(&element, ["id"]);
                part = id.and_then(|v| v.trim().parse::<u32>().ok());
                hide_part(&element, object, &mut hidden);
            }
            // A part written as an empty element has no end.
            Ok(Event::Empty(element)) if element.local_name().into_inner() == "part" => {
                hide_part(&element, object, &mut hidden);
            }
            Ok(Event::Start(element) | Event::Empty(element)) => {
                match element.local_name().into_inner() {
                    "plate" => {
                        in_plate = true;
                        plates.push((0, Vec::new()));
                    }
                    "model_instance" => in_instance = true,
                    "metadata" if in_part => {
                        let [key, value] = attributes(&element, ["key", "value"]);
                        let value = value.and_then(|v| v.trim().parse::<u32>().ok());
                        if let (Some(id), Some(part), Some("extruder"), Some(number @ 1..)) =
                            (object, part, key.as_deref(), value)
                        {
                            part_extruders
                                .entry(id)
                                .or_default()
                                .push((part, (number - 1).min(PENDING - 1)));
                        }
                    }
                    "metadata" if object.is_some() => {
                        let [key, value] = attributes(&element, ["key", "value"]);
                        let value = value.and_then(|v| v.trim().parse::<u32>().ok());
                        if let (Some(id), Some("extruder"), Some(number @ 1..)) =
                            (object, key.as_deref(), value)
                        {
                            extruders.insert(id, (number - 1).min(PENDING - 1));
                        }
                    }
                    "metadata" if in_plate => {
                        let [key, value] = attributes(&element, ["key", "value"]);
                        let value = value.and_then(|v| v.trim().parse::<u32>().ok());
                        if let (Some(plate), Some(value)) = (plates.last_mut(), value) {
                            match key.as_deref() {
                                Some("plater_id") if !in_instance => plate.0 = value,
                                Some("object_id") if in_instance => plate.1.push(value),
                                _ => {}
                            }
                        }
                    }
                    _ => {}
                }
            }
            Ok(Event::End(element)) => match element.local_name().into_inner() {
                "plate" => in_plate = false,
                "model_instance" => in_instance = false,
                "object" => object = None,
                "part" => {
                    in_part = false;
                    part = None;
                }
                _ => {}
            },
            Ok(Event::Eof) | Err(_) => break,
            Ok(_) => {}
        }
    }
    ProjectLayout {
        plates,
        extruders,
        part_extruders,
        hidden,
    }
}

/// Parses a 3MF package into a single mesh in millimetres.
///
/// All build items are placed as the file positions them and returned as one
/// mesh. Extensions the reader does not understand are reported as warnings.
///
/// Every material in use (an entry of a `<basematerials>` or
/// `<m:colorgroup>`, given to an object by `pid` and `pindex` or to a
/// triangle by `pid` and `p1`) gets an extruder of its own, from 0, in the
/// order the triangles of the printed build items first use them; triangles
/// without a material keep extruder 0, and so do those of materials beyond
/// [`MAX_MATERIALS`] (`model.too_many_materials`) or with a property that
/// is no material (`model.unsupported_properties`). Several materials are
/// reported as `model.materials` with their colours. The extruder a project
/// of Bambu Studio names for an object goes over those of its materials,
/// and the one it names for a part of the object over the object's.
///
/// A triangle with different colours of a colour group at its corners (a
/// gradient, linear in sRGB) takes the mean of the three, its colour at
/// the centre; a triangle with texture coordinates (`<m:texture2dgroup>`
/// of a PNG `<m:texture2d>`) takes the pixel at the mean of its three
/// coordinates, with the texture repeated, mirrored or clamped as its
/// `tilestyleu` and `tilestylev` say. Such a colour prints with the
/// extruder of the material whose colour lies nearest (in red, green and
/// blue), or with extruder 0 without any (`model.triangle_colours`).
/// Textures that cannot be read are reported (`model.texture_unreadable`)
/// and their triangles count as without a property. PNG and baseline JPEG
/// textures are read, JPEG in integers so that every platform gets the same
/// pixels. See [`parse_3mf_plate_with_filaments`] for matching the colours
/// with the filaments instead.
pub fn parse_3mf(bytes: &[u8], diagnostics: &mut Diagnostics) -> Result<Mesh, ThreeMfError> {
    parse_3mf_plate(bytes, None, diagnostics)
}

/// Like [`parse_3mf`], but keeps only the objects on one build plate of a
/// project with several plates. Without a choice the first plate is used
/// and a warning says so.
pub fn parse_3mf_plate(
    bytes: &[u8],
    plate: Option<u32>,
    diagnostics: &mut Diagnostics,
) -> Result<Mesh, ThreeMfError> {
    parse_3mf_plate_with_filaments(bytes, plate, &[], diagnostics)
}

/// Like [`parse_3mf_plate`], with the filament colours of the extruders
/// (`filaments`, in their order). With some and more than one colour in
/// the model (two materials, or a gradient or texture), every coloured
/// triangle prints with the extruder whose filament colour lies nearest to
/// its colour (in red, green and blue; the first of equally near ones),
/// and materials no longer take extruders in the order of first use. A
/// model with a single material keeps extruder 0 for it, since exporters
/// give bodies a display colour that says nothing about the filament.
pub fn parse_3mf_plate_with_filaments(
    bytes: &[u8],
    plate: Option<u32>,
    filaments: &[[u8; 3]],
    diagnostics: &mut Diagnostics,
) -> Result<Mesh, ThreeMfError> {
    let mut objects = read_plate(bytes, plate, false, filaments, diagnostics)?;
    Ok(objects.pop().map(|object| object.mesh).unwrap_or_default())
}

/// Like [`parse_3mf_plate`], but every build item becomes a mesh of its
/// own, placed as the file positions it, together with the identifier of
/// the object it places. Several items may place the same object.
pub fn parse_3mf_plate_objects(
    bytes: &[u8],
    plate: Option<u32>,
    diagnostics: &mut Diagnostics,
) -> Result<Vec<(u32, Mesh)>, ThreeMfError> {
    let objects = read_plate(bytes, plate, true, &[], diagnostics)?;
    Ok(objects.into_iter().map(|o| (o.id, o.mesh)).collect())
}

/// Like [`parse_3mf_plate_objects`], with the modifier parts, the
/// negative volumes and the support blockers and enforcers of every object
/// of a project of Orca Slicer or Bambu Studio as meshes of their own.
/// Parts of a project that are not printed (modifiers, negative volumes,
/// support blockers and enforcers; see the `subtype` of the `<part>`
/// elements in `Metadata/model_settings.config`) are left out of the
/// printed meshes by every reader; the readers that give no parts report
/// negative volumes (`model.parts_ignored`, see [`has_negative_parts`]),
/// modifiers (`model.modifiers_not_printed`) and support blockers and
/// enforcers (`model.support_parts_not_applied`).
pub fn parse_3mf_plate_parts(
    bytes: &[u8],
    plate: Option<u32>,
    diagnostics: &mut Diagnostics,
) -> Result<Vec<PlateObject>, ThreeMfError> {
    read_plate(bytes, plate, true, &[], diagnostics)
}

/// Like [`parse_3mf_plate_parts`], matching the colours of the triangles
/// with the filament colours `filaments` as
/// [`parse_3mf_plate_with_filaments`] does.
pub fn parse_3mf_plate_parts_with_filaments(
    bytes: &[u8],
    plate: Option<u32>,
    filaments: &[[u8; 3]],
    diagnostics: &mut Diagnostics,
) -> Result<Vec<PlateObject>, ThreeMfError> {
    read_plate(bytes, plate, true, filaments, diagnostics)
}

/// Whether some modifier of an object of a project of Orca Slicer or Bambu
/// Studio names an extruder of its own (see
/// [`PlateObject::modifier_extruders`]), which only
/// [`parse_3mf_plate_parts`] gives; reads only the project's part list.
/// False for anything else, also for broken files.
pub fn has_modifier_extruders(bytes: &[u8]) -> bool {
    let Ok(archive) = zip::ZipArchive::new(Cursor::new(bytes)) else {
        return false;
    };
    let mut package = Package::from_archive(archive);
    let Ok(Some(text)) = package.read(PLATE_PART) else {
        return false;
    };
    let layout = project(&text);
    layout.hidden.iter().any(|(object, parts)| {
        let named = layout.part_extruders.get(object);
        (parts.iter().filter(|part| part.modifier))
            .any(|part| named.is_some_and(|n| n.iter().any(|(id, _)| *id == part.id)))
    })
}

/// Whether some object of a project of Orca Slicer or Bambu Studio has a
/// negative volume (a part with `subtype="negative_part"`), which only
/// [`parse_3mf_plate_parts`] gives; reads only the project's part list,
/// not the model. False for anything else, also for broken files.
pub fn has_negative_parts(bytes: &[u8]) -> bool {
    let Ok(archive) = zip::ZipArchive::new(Cursor::new(bytes)) else {
        return false;
    };
    let mut package = Package::from_archive(archive);
    let Ok(Some(text)) = package.read(PLATE_PART) else {
        return false;
    };
    project(&text)
        .hidden
        .values()
        .flatten()
        .any(|part| part.negative)
}

/// Reads the build items of one plate: all into a single mesh (with the
/// identifier 0), or with `split` each into its own with its modifiers and
/// negative volumes.
fn read_plate(
    bytes: &[u8],
    plate: Option<u32>,
    split: bool,
    filaments: &[[u8; 3]],
    diagnostics: &mut Diagnostics,
) -> Result<Vec<PlateObject>, ThreeMfError> {
    let (mut package, root) = Package::open(bytes)?;

    let ProjectLayout {
        plates,
        extruders,
        part_extruders,
        hidden,
    } = package
        .read(PLATE_PART)?
        .map(|text| project(&text))
        .unwrap_or_default();
    // A file with a single plate is read as a whole, so nothing is lost if
    // its plate list is incomplete.
    let chosen = match plate {
        Some(number) => match plates.iter().find(|(id, _)| *id == number) {
            Some(found) => Some(found),
            None if number == 1 && plates.is_empty() => None,
            None => {
                return Err(ThreeMfError::UnknownPlate {
                    plate: number,
                    available: plates.iter().map(|(id, _)| *id).collect(),
                });
            }
        },
        None if plates.len() > 1 => {
            diagnostics.push(
                Diagnostic::warning(
                    "model.multiple_plates",
                    format!(
                        "the file has {} build plates; only plate {} is sliced, choose another with the plate option",
                        plates.len(),
                        plates[0].0
                    ),
                )
                .with("plates", plates.len())
                .with("plate", plates[0].0),
            );
            plates.first()
        }
        None => None,
    };

    let mut mesh = Mesh::default();
    let mut objects = Vec::new();
    let mut materials = Materials::default();
    let mut total = 0;
    let mut skipped = 0;
    // Negative volumes left out, and modifiers, support blockers and
    // enforcers left out without being read.
    let (mut ignored, mut unprinted, mut unapplied) = (0, 0, 0);
    let items = package.parts.get(&root).map_or(0, |part| part.build.len());
    for index in 0..items {
        let Some(item) = package.parts.get(&root).map(|part| &part.build[index]) else {
            break;
        };
        if chosen.is_some_and(|(_, objects)| !objects.contains(&item.object)) {
            continue;
        }
        let item = Reference {
            path: item.path.clone(),
            object: item.object,
            transform: item.transform,
        };
        let parts = hidden.get(&item.object).map_or(&[][..], Vec::as_slice);
        let leave_out: Vec<u32> = parts.iter().map(|part| part.id).collect();
        let top = Emit {
            leave_out: &leave_out,
            extruder: extruders.get(&item.object).copied(),
            parts: part_extruders
                .get(&item.object)
                .map_or(&[][..], Vec::as_slice),
            materials: Some(&mut materials),
        };
        package.emit(&root, &item, &IDENTITY, 0, &mut skipped, &mut mesh, top)?;
        finish_paint(&mut mesh);
        // The parts left out: modifiers, negative volumes, support blockers
        // and enforcers as meshes of their own, placed like the item, the
        // others only counted.
        let (mut modifiers, mut negatives) = (Vec::new(), Vec::new());
        let mut modifier_extruders = Vec::new();
        let mut support_parts = Vec::new();
        if !parts.is_empty() {
            let holder = item.path.as_deref().map_or(root.clone(), |path| {
                path.trim_start_matches('/').to_string()
            });
            let components: Vec<Reference> = package
                .parts
                .get(&holder)
                .and_then(|p| p.objects.get(&item.object))
                .map(|object| object.components.clone())
                .unwrap_or_default();
            let placed = then(&item.transform, &IDENTITY);
            for component in &components {
                let Some(part) = parts.iter().find(|part| part.id == component.object) else {
                    continue;
                };
                if let Some(kind) = part.support {
                    if split {
                        let mut volume = Mesh::default();
                        package.emit(
                            &holder,
                            component,
                            &placed,
                            1,
                            &mut skipped,
                            &mut volume,
                            Emit::default(),
                        )?;
                        finish_paint(&mut volume);
                        total += volume.triangles.len();
                        if total > MAX_TRIANGLES {
                            return Err(ThreeMfError::TooLarge);
                        }
                        if !volume.triangles.is_empty() {
                            support_parts.push((kind, volume));
                        }
                    } else {
                        unapplied += 1;
                    }
                } else if !part.modifier && !(part.negative && split) {
                    ignored += 1;
                } else if split {
                    let mut volume = Mesh::default();
                    package.emit(
                        &holder,
                        component,
                        &placed,
                        1,
                        &mut skipped,
                        &mut volume,
                        Emit::default(),
                    )?;
                    finish_paint(&mut volume);
                    total += volume.triangles.len();
                    if total > MAX_TRIANGLES {
                        return Err(ThreeMfError::TooLarge);
                    }
                    if !volume.triangles.is_empty() {
                        if part.modifier {
                            let named = part_extruders
                                .get(&item.object)
                                .and_then(|named| named.iter().find(|(id, _)| *id == part.id));
                            modifier_extruders.extend(named.copied());
                            modifiers.push((part.id, volume));
                        } else {
                            negatives.push(volume);
                        }
                    }
                } else {
                    unprinted += 1;
                }
            }
        }
        if split && !mesh.triangles.is_empty() {
            total += mesh.triangles.len();
            if total > MAX_TRIANGLES {
                return Err(ThreeMfError::TooLarge);
            }
            objects.push(PlateObject {
                id: item.object,
                mesh: std::mem::take(&mut mesh),
                modifiers,
                modifier_extruders,
                support_parts,
                negatives,
            });
        }
    }
    if !split && !mesh.triangles.is_empty() {
        objects.push(PlateObject {
            id: 0,
            mesh,
            ..PlateObject::default()
        });
    }
    if objects.is_empty() {
        return Err(ThreeMfError::NoTriangles);
    }
    // The colours of the triangles get their extruders now that all of
    // them are known.
    let resolution = materials.resolve(filaments);
    for object in &mut objects {
        resolution.apply(&mut object.mesh);
    }
    materials.report(&resolution, diagnostics);

    let mut extensions: Vec<&str> = package
        .parts
        .values()
        .flat_map(|part| part.extensions.iter().map(String::as_str))
        .collect();
    extensions.sort_unstable();
    extensions.dedup();
    if !extensions.is_empty() {
        diagnostics.push(
            Diagnostic::warning(
                "model.unsupported_extension",
                format!(
                    "the file requires {} 3MF extension(s) that are not supported and ignored: {}",
                    extensions.len(),
                    extensions.join(", ")
                ),
            )
            .with("extensions", extensions.join(" ")),
        );
    }
    let approximated: usize = package.parts.values().map(|p| p.approximated_paint).sum();
    if approximated > 0 {
        diagnostics.push(
            Diagnostic::warning(
                "model.paint_approximated",
                format!(
                    "{approximated} triangle(s) are painted in part in several ways; all but one take the painting that covers most of them"
                ),
            )
            .with("triangles", approximated),
        );
    }
    let mut unread: BTreeMap<&str, usize> = BTreeMap::new();
    for part in package.parts.values() {
        for (name, count) in &part.unread_paint {
            *unread.entry(name.as_str()).or_default() += count;
        }
    }
    if !unread.is_empty() {
        let names: Vec<String> = unread
            .iter()
            .map(|(name, count)| format!("{name} on {count} triangle(s)"))
            .collect();
        let list: Vec<&str> = unread.keys().copied().collect();
        diagnostics.push(
            Diagnostic::warning(
                "model.paint_ignored",
                format!(
                    "the model has painting that is not read and has no effect: {}",
                    names.join(", ")
                ),
            )
            .with("attributes", list.join(" "))
            .with("triangles", unread.values().sum::<usize>()),
        );
    }
    if ignored > 0 {
        diagnostics.push(
            Diagnostic::warning(
                "model.parts_ignored",
                format!(
                    "{ignored} negative part(s) of the project are not printed and have no effect"
                ),
            )
            .with("parts", ignored),
        );
    }
    if unprinted > 0 {
        diagnostics.push(
            Diagnostic::warning(
                "model.modifiers_not_printed",
                format!(
                    "{unprinted} modifier part(s) of the project are not printed; their settings count only with the project's settings"
                ),
            )
            .with("parts", unprinted),
        );
    }
    if unapplied > 0 {
        diagnostics.push(
            Diagnostic::warning(
                "model.support_parts_not_applied",
                format!(
                    "{unapplied} support blocker(s) or enforcer(s) of the project are not printed; they count only with the project's settings"
                ),
            )
            .with("parts", unapplied),
        );
    }
    if skipped > 0 {
        diagnostics.push(
            Diagnostic::warning(
                "model.skipped_objects",
                format!("{skipped} object(s) that are not of type 'model' were skipped"),
            )
            .with("objects", skipped),
        );
    }
    Ok(objects)
}

/// Returns whether the data starts like a ZIP archive, as every 3MF does.
pub fn looks_like_3mf(bytes: &[u8]) -> bool {
    bytes.starts_with(b"PK\x03\x04")
}

/// Serializes a mesh as a 3MF package with a single object.
pub fn write_3mf(mesh: &Mesh) -> Result<Vec<u8>, ThreeMfError> {
    let mut model = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    model.push_str(&format!(
        "<model unit=\"millimeter\" xml:lang=\"en-US\" xmlns=\"{CORE_NS}\" xmlns:s=\"{PAINT_NS}\">\n <resources>\n  <object id=\"1\" type=\"model\">\n"
    ));
    push_mesh(&mut model, mesh);
    model.push_str(
        "  </object>\n </resources>\n <build>\n  <item objectid=\"1\"/>\n </build>\n</model>\n",
    );
    let content_types = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\">\n <Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/>\n <Default Extension=\"model\" ContentType=\"application/vnd.ms-package.3dmanufacturing-3dmodel+xml\"/>\n</Types>\n";
    let rels = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">\n <Relationship Target=\"/{DEFAULT_MODEL_PART}\" Id=\"rel0\" Type=\"{MODEL_RELATIONSHIP}\"/>\n</Relationships>\n"
    );
    write_package(&[
        ("[Content_Types].xml", content_types),
        ("_rels/.rels", &rels),
        (DEFAULT_MODEL_PART, &model),
    ])
}

/// Appends the `<mesh>` element of an object to model XML.
pub(crate) fn push_mesh(model: &mut String, mesh: &Mesh) {
    model.push_str("   <mesh>\n    <vertices>\n");
    for [x, y, z] in &mesh.vertices {
        model.push_str(&format!("     <vertex x=\"{x}\" y=\"{y}\" z=\"{z}\"/>\n"));
    }
    model.push_str("    </vertices>\n    <triangles>\n");
    let word = |paint: SeamPaint| match paint {
        SeamPaint::None => "",
        SeamPaint::Enforce => "enforce",
        SeamPaint::Block => "block",
    };
    for (index, [a, b, c]) in mesh.triangles.iter().enumerate() {
        let mut painting = String::new();
        for (name, paint) in [("seam", mesh.seam(index)), ("support", mesh.support(index))] {
            if paint != SeamPaint::None {
                painting.push_str(&format!(" s:{name}=\"{}\"", word(paint)));
            }
        }
        model.push_str(&format!(
            "     <triangle v1=\"{a}\" v2=\"{b}\" v3=\"{c}\"{painting}/>\n"
        ));
    }
    model.push_str("    </triangles>\n   </mesh>\n");
}

/// Packs named parts into a ZIP archive.
pub fn write_package(parts: &[(&str, &str)]) -> Result<Vec<u8>, ThreeMfError> {
    let parts: Vec<(&str, &[u8])> = parts
        .iter()
        .map(|&(name, content)| (name, content.as_bytes()))
        .collect();
    write_binary_package(&parts)
}

/// Packs named parts with any content into a ZIP archive. PNG images,
/// compressed already, are stored as they are; everything else is
/// compressed.
pub fn write_binary_package(parts: &[(&str, &[u8])]) -> Result<Vec<u8>, ThreeMfError> {
    let archive = |e: zip::result::ZipError| ThreeMfError::Archive(e.to_string());
    let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for (name, content) in parts {
        let method = if name.ends_with(".png") {
            zip::CompressionMethod::Stored
        } else {
            zip::CompressionMethod::Deflated
        };
        let options = zip::write::SimpleFileOptions::default().compression_method(method);
        writer.start_file(*name, options).map_err(archive)?;
        writer
            .write_all(content)
            .map_err(|e| ThreeMfError::Archive(e.to_string()))?;
    }
    Ok(writer.finish().map_err(archive)?.into_inner())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    const TYPES: &str =
        "<Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\"/>";

    /// A tetrahedron with unit legs, as the content of an `<object>`.
    const TETRAHEDRON: &str = "<mesh><vertices><vertex x=\"0\" y=\"0\" z=\"0\"/><vertex x=\"1\" y=\"0\" z=\"0\"/><vertex x=\"0\" y=\"1\" z=\"0\"/><vertex x=\"0\" y=\"0\" z=\"1\"/></vertices><triangles><triangle v1=\"0\" v2=\"2\" v3=\"1\"/><triangle v1=\"0\" v2=\"1\" v3=\"3\"/><triangle v1=\"1\" v2=\"2\" v3=\"3\"/><triangle v1=\"2\" v2=\"0\" v3=\"3\"/></triangles></mesh>";

    fn model(attributes: &str, body: &str) -> String {
        format!("<?xml version=\"1.0\"?><model xmlns=\"{CORE_NS}\" {attributes}>{body}</model>")
    }

    fn package(parts: &[(&str, &str)]) -> Vec<u8> {
        let mut all = vec![("[Content_Types].xml", TYPES)];
        all.extend_from_slice(parts);
        write_package(&all).unwrap()
    }

    fn parse(parts: &[(&str, &str)]) -> Result<(Mesh, Diagnostics), ThreeMfError> {
        let mut diagnostics = Diagnostics::new();
        parse_3mf(&package(parts), &mut diagnostics).map(|mesh| (mesh, diagnostics))
    }

    #[test]
    fn fuzz_seeds_are_valid_models() {
        let seed = include_str!("../../../fuzz/seeds/threemf_model/tetrahedron.model");
        let (mesh, _) = parse(&[("3D/3dmodel.model", seed)]).unwrap();
        assert_eq!(mesh.triangles.len(), 4);
        let seed = include_str!("../../../fuzz/seeds/threemf_model/materials.model");
        let (mesh, diagnostics) = parse(&[("3D/3dmodel.model", seed)]).unwrap();
        assert_eq!(extruders(&mesh), [0, 1, 2, 0]);
        assert_eq!(
            diagnostics.codes(),
            ["model.materials", "model.unsupported_properties"]
        );
    }

    #[test]
    fn roundtrip() {
        let mesh = Mesh::cuboid(20.0, 10.0, 5.0);
        let bytes = write_3mf(&mesh).unwrap();
        assert!(looks_like_3mf(&bytes));
        let mut diagnostics = Diagnostics::new();
        let parsed = parse_3mf(&bytes, &mut diagnostics).unwrap();
        assert_eq!(parsed, mesh);
        assert!(diagnostics.is_empty());
        assert_eq!(write_3mf(&mesh).unwrap(), bytes);
    }

    #[test]
    fn units_items_and_transforms() {
        // Two items of the same object: one as is, one moved by 5 cm in x.
        let text = model(
            "unit=\"centimeter\"",
            &format!(
                "<resources><object id=\"7\">{TETRAHEDRON}</object></resources><build><item objectid=\"7\"/><item objectid=\"7\" transform=\"1 0 0 0 1 0 0 0 1 5 0 0\"/></build>"
            ),
        );
        let (mesh, diagnostics) = parse(&[("3D/3dmodel.model", &text)]).unwrap();
        assert!(diagnostics.is_empty());
        assert_eq!(mesh.triangles.len(), 8);
        assert_eq!(mesh.open_edge_count(), 0);
        let (lo, hi) = mesh.bounds().unwrap();
        assert_eq!(lo, [0.0, 0.0, 0.0]);
        assert_eq!(hi, [60.0, 10.0, 10.0]);
        // Each tetrahedron has 10 mm legs: 1000 / 6 mm³.
        assert!((mesh.signed_volume() - 2000.0 / 6.0).abs() < 1e-9);
    }

    #[test]
    fn nested_components_compose_transforms() {
        // Object 2 holds object 1 scaled by two; the item rotates it by a
        // quarter turn around z and lifts it by 3 mm.
        let text = model(
            "",
            &format!(
                "<resources><object id=\"1\">{TETRAHEDRON}</object><object id=\"2\"><components><component objectid=\"1\" transform=\"2 0 0 0 2 0 0 0 2 1 0 0\"/></components></object></resources><build><item objectid=\"2\" transform=\"0 1 0 -1 0 0 0 0 1 0 0 3\"/></build>"
            ),
        );
        let (mesh, _) = parse(&[("3D/3dmodel.model", &text)]).unwrap();
        let (lo, hi) = mesh.bounds().unwrap();
        // Before the item transform the part spans x 1..3, y 0..2, z 0..2.
        assert_eq!(lo, [-2.0, 1.0, 3.0]);
        assert_eq!(hi, [0.0, 3.0, 5.0]);
        assert!((mesh.signed_volume() - 8.0 / 6.0).abs() < 1e-9);
    }

    #[test]
    fn mirrored_objects_stay_outward_facing() {
        let text = model(
            "",
            &format!(
                "<resources><object id=\"1\">{TETRAHEDRON}</object></resources><build><item objectid=\"1\" transform=\"-1 0 0 0 1 0 0 0 1 0 0 0\"/></build>"
            ),
        );
        let (mesh, _) = parse(&[("3D/3dmodel.model", &text)]).unwrap();
        assert!(mesh.signed_volume() > 0.0);
    }

    #[test]
    fn components_in_other_parts_and_root_from_relationships() {
        let rels = format!(
            "<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\"><Relationship Target=\"/Main/root.model\" Id=\"r\" Type=\"{MODEL_RELATIONSHIP}\"/></Relationships>"
        );
        let root = model(
            &format!("xmlns:p=\"{PRODUCTION_NS}\""),
            "<resources><object id=\"1\"><components><component p:path=\"/3D/Objects/part.model\" objectid=\"4\"/></components></object></resources><build><item objectid=\"1\"/></build>",
        );
        let child = model(
            "unit=\"inch\"",
            &format!("<resources><object id=\"4\">{TETRAHEDRON}</object></resources>"),
        );
        let (mesh, diagnostics) = parse(&[
            ("_rels/.rels", &rels),
            ("Main/root.model", &root),
            ("3D/Objects/part.model", &child),
        ])
        .unwrap();
        assert!(diagnostics.is_empty());
        assert_eq!(mesh.bounds().unwrap().1, [25.4, 25.4, 25.4]);
    }

    #[test]
    fn damaged_files_never_panic() {
        let root = model(
            &format!(
                "unit=\"inch\" xmlns:p=\"{PRODUCTION_NS}\" xmlns:m=\"{MATERIAL_NS}\" requiredextensions=\"p\""
            ),
            &format!(
                "<resources><basematerials id=\"8\"><base name=\"a\" displaycolor=\"#FF0000\"/><base name=\"b\" displaycolor=\"#00FF00\"/></basematerials><m:colorgroup id=\"9\"><m:color color=\"#0000FF\"/></m:colorgroup><object id=\"1\" pid=\"8\" pindex=\"1\">{}</object><object id=\"2\"><components><component objectid=\"1\" transform=\"1 0 0 0 1 0 0 0 -1 5 0 0\"/><component p:path=\"/3D/other.model\" objectid=\"7\"/></components></object></resources><build><item objectid=\"1\"/><item objectid=\"2\" transform=\"0 1 0 -1 0 0 0 0 1 300 0 0\"/></build>",
                tetrahedron_with(["", "p1=\"0\"", "pid=\"9\" p1=\"0\"", "pid=\"7\" p1=\"0\""])
            ),
        );
        let other = model(
            "",
            &format!("<resources><object id=\"7\">{TETRAHEDRON}</object></resources>"),
        );
        let config = "<config><plate><metadata key=\"plater_id\" value=\"1\"/><model_instance><metadata key=\"object_id\" value=\"1\"/></model_instance></plate><plate><metadata key=\"plater_id\" value=\"2\"/><model_instance><metadata key=\"object_id\" value=\"2\"/></model_instance></plate><object id=\"2\"><metadata key=\"extruder\" value=\"2\"/><part id=\"7\"><metadata key=\"extruder\" value=\"3\"/></part></object></config>";
        let parts = [root.as_str(), other.as_str(), config];
        let names = ["3D/3dmodel.model", "3D/other.model", PLATE_PART];
        let whole = package(&[
            (names[0], parts[0]),
            (names[1], parts[1]),
            (names[2], parts[2]),
        ]);

        let mut state = 0x9e37_79b9_7f4a_7c15;
        let mut accepted = 0;
        for round in 0..3000 {
            // Damage one part and pack it again, or damage the archive.
            let bytes = if round % 4 == 3 {
                crate::mutate(&whole, &mut state)
            } else {
                let target = round % 4;
                let damaged = crate::mutate(parts[target].as_bytes(), &mut state);
                let damaged = String::from_utf8_lossy(&damaged);
                let mut all = [
                    (names[0], parts[0]),
                    (names[1], parts[1]),
                    (names[2], parts[2]),
                ];
                all[target].1 = &damaged;
                package(&all)
            };
            let plate = [None, Some(1), Some(2)][round % 3];
            if let Ok(mesh) = parse_3mf_plate(&bytes, plate, &mut Diagnostics::new()) {
                accepted += 1;
                let count = mesh.vertices.len() as u32;
                assert!(mesh.triangles.iter().flatten().all(|&v| v < count));
                assert!(mesh.vertices.iter().flatten().all(|c| c.is_finite()));
                let extruders = mesh.extruders.len();
                assert!(extruders == 0 || extruders == mesh.triangles.len());
            }
        }
        assert!(accepted > 0);
    }

    #[test]
    fn one_plate_of_a_project_can_be_chosen() {
        let text = model(
            "",
            &format!(
                "<resources><object id=\"1\">{TETRAHEDRON}</object><object id=\"2\">{TETRAHEDRON}</object></resources><build><item objectid=\"1\"/><item objectid=\"2\" transform=\"1 0 0 0 1 0 0 0 1 300 0 0\"/></build>"
            ),
        );
        let plate = |id: u32, object: u32| {
            format!(
                "<plate><metadata key=\"plater_id\" value=\"{id}\"/><metadata key=\"locked\" value=\"false\"/><model_instance><metadata key=\"object_id\" value=\"{object}\"/><metadata key=\"instance_id\" value=\"0\"/></model_instance></plate>"
            )
        };
        let config = format!(
            "<config><object id=\"1\"/>{}{}</config>",
            plate(1, 1),
            plate(2, 2)
        );
        let bytes = package(&[("3D/3dmodel.model", &text), (PLATE_PART, &config)]);
        let read = |plate| {
            let mut diagnostics = Diagnostics::new();
            parse_3mf_plate(&bytes, plate, &mut diagnostics).map(|mesh| {
                let (min, max) = mesh.bounds().unwrap();
                (mesh.triangles.len(), min[0], max[0], diagnostics.codes())
            })
        };
        assert_eq!(read(None), Ok((4, 0.0, 1.0, vec!["model.multiple_plates"])));
        assert_eq!(read(Some(1)), Ok((4, 0.0, 1.0, vec![])));
        assert_eq!(read(Some(2)), Ok((4, 300.0, 301.0, vec![])));
        assert_eq!(
            read(Some(3)),
            Err(ThreeMfError::UnknownPlate {
                plate: 3,
                available: vec![1, 2]
            })
        );

        // Without plate information everything is one plate.
        let plain = package(&[("3D/3dmodel.model", &text)]);
        let mut diagnostics = Diagnostics::new();
        let whole = parse_3mf_plate(&plain, Some(1), &mut diagnostics).unwrap();
        assert_eq!(whole.triangles.len(), 8);
        assert!(parse_3mf_plate(&plain, Some(2), &mut diagnostics).is_err());
        assert!(diagnostics.is_empty());
    }

    #[test]
    fn parts_of_a_project_that_are_not_printed_are_left_out() {
        // Object 10 has a body (object 1), a modifier (object 2, shifted by
        // 5 mm in X) and a negative part (object 3); the item moves it by
        // 20 mm in Y. Object 11 is a plain tetrahedron.
        let text = model(
            "",
            &format!(
                "<resources><object id=\"1\">{TETRAHEDRON}</object><object id=\"2\">{TETRAHEDRON}</object><object id=\"3\">{TETRAHEDRON}</object><object id=\"10\"><components><component objectid=\"1\"/><component objectid=\"2\" transform=\"1 0 0 0 1 0 0 0 1 5 0 0\"/><component objectid=\"3\"/></components></object><object id=\"11\">{TETRAHEDRON}</object></resources><build><item objectid=\"10\" transform=\"1 0 0 0 1 0 0 0 1 0 20 0\"/><item objectid=\"11\"/></build>"
            ),
        );
        let config = concat!(
            "<config><object id=\"10\"><metadata key=\"name\" value=\"Body\"/>",
            "<part id=\"1\" subtype=\"normal_part\"><metadata key=\"name\" value=\"a\"/></part>",
            "<part id=\"2\" subtype=\"modifier_part\"><metadata key=\"sparse_infill_density\" value=\"100%\"/></part>",
            "<part id=\"3\" subtype=\"negative_part\"/>",
            "</object></config>"
        );
        let bytes = package(&[("3D/3dmodel.model", &text), (PLATE_PART, config)]);
        // As one mesh: only the body and object 11 are printed.
        let mut diagnostics = Diagnostics::new();
        let mesh = parse_3mf(&bytes, &mut diagnostics).unwrap();
        assert_eq!(mesh.triangles.len(), 8);
        assert_eq!(
            diagnostics.codes(),
            ["model.parts_ignored", "model.modifiers_not_printed"]
        );
        // Split: the modifier and the negative part come with their
        // object, placed like it.
        assert!(has_negative_parts(&bytes));
        assert!(!has_negative_parts(b"not a package"));
        let mut diagnostics = Diagnostics::new();
        let objects = parse_3mf_plate_parts(&bytes, None, &mut diagnostics).unwrap();
        assert!(diagnostics.is_empty());
        assert_eq!(objects.len(), 2);
        assert_eq!(objects[0].id, 10);
        assert_eq!(objects[0].mesh.triangles.len(), 4);
        assert_eq!(objects[0].mesh.bounds().unwrap().0, [0.0, 20.0, 0.0]);
        let [(part, volume)] = objects[0].modifiers.as_slice() else {
            panic!("one modifier expected");
        };
        assert_eq!(*part, 2);
        assert_eq!(volume.bounds().unwrap().0, [5.0, 20.0, 0.0]);
        let [negative] = objects[0].negatives.as_slice() else {
            panic!("one negative part expected");
        };
        assert_eq!(negative.bounds().unwrap().0, [0.0, 20.0, 0.0]);
        assert!(objects[1].modifiers.is_empty() && objects[1].negatives.is_empty());
        let plain = parse_3mf_plate_objects(&bytes, None, &mut Diagnostics::new()).unwrap();
        assert_eq!(plain.len(), 2);
        assert_eq!(plain[0].1, objects[0].mesh);
    }

    #[test]
    fn support_blockers_and_enforcers_come_with_their_object() {
        // Object 10 has a body (object 1), a blocker (object 2, shifted by
        // 5 mm in X) and an enforcer (object 3); the item moves it by 20 mm
        // in Y.
        let text = model(
            "",
            &format!(
                "<resources><object id=\"1\">{TETRAHEDRON}</object><object id=\"2\">{TETRAHEDRON}</object><object id=\"3\">{TETRAHEDRON}</object><object id=\"10\"><components><component objectid=\"1\"/><component objectid=\"2\" transform=\"1 0 0 0 1 0 0 0 1 5 0 0\"/><component objectid=\"3\"/></components></object></resources><build><item objectid=\"10\" transform=\"1 0 0 0 1 0 0 0 1 0 20 0\"/></build>"
            ),
        );
        let config = concat!(
            "<config><object id=\"10\"><metadata key=\"name\" value=\"Body\"/>",
            "<part id=\"1\" subtype=\"normal_part\"/>",
            "<part id=\"2\" subtype=\"support_blocker\"/>",
            "<part id=\"3\" subtype=\"support_enforcer\"/>",
            "</object></config>"
        );
        let bytes = package(&[("3D/3dmodel.model", &text), (PLATE_PART, config)]);
        // As one mesh they are not printed, and say so.
        let mut diagnostics = Diagnostics::new();
        let mesh = parse_3mf(&bytes, &mut diagnostics).unwrap();
        assert_eq!(mesh.triangles.len(), 4);
        assert_eq!(diagnostics.codes(), ["model.support_parts_not_applied"]);
        // Split: they come with their object, placed like it.
        let mut diagnostics = Diagnostics::new();
        let objects = parse_3mf_plate_parts(&bytes, None, &mut diagnostics).unwrap();
        assert!(diagnostics.is_empty(), "{:?}", diagnostics.codes());
        let [object] = objects.as_slice() else {
            panic!("one object expected");
        };
        assert_eq!(object.mesh.triangles.len(), 4);
        assert!(object.modifiers.is_empty());
        let [(blocker, a), (enforcer, b)] = object.support_parts.as_slice() else {
            panic!("two support parts expected");
        };
        assert_eq!(
            (*blocker, *enforcer),
            (SupportPart::Blocker, SupportPart::Enforcer)
        );
        assert_eq!(a.bounds().unwrap().0, [5.0, 20.0, 0.0]);
        assert_eq!(b.bounds().unwrap().0, [0.0, 20.0, 0.0]);
    }

    #[test]
    fn objects_keep_the_extruder_the_project_names() {
        let text = model(
            "",
            &format!(
                "<resources><object id=\"1\">{TETRAHEDRON}</object><object id=\"2\">{TETRAHEDRON}</object><object id=\"3\">{TETRAHEDRON}</object></resources><build><item objectid=\"1\"/><item objectid=\"2\" transform=\"1 0 0 0 1 0 0 0 1 5 0 0\"/><item objectid=\"3\" transform=\"1 0 0 0 1 0 0 0 1 10 0 0\"/></build>"
            ),
        );
        // Object 1 says extruder 2, its part says 3 (but object 1 has no
        // components the part could be), object 2 says nothing, object 3
        // says 1.
        let config = "<config><object id=\"1\"><metadata key=\"name\" value=\"a\"/><metadata key=\"extruder\" value=\"2\"/><part id=\"1\"><metadata key=\"extruder\" value=\"3\"/></part></object><object id=\"3\"><metadata key=\"extruder\" value=\"1\"/></object></config>";
        let mut diagnostics = Diagnostics::new();
        let bytes = package(&[("3D/3dmodel.model", &text), (PLATE_PART, config)]);
        let mesh = parse_3mf(&bytes, &mut diagnostics).unwrap();
        let per_object: Vec<u32> = (0..3).map(|object| mesh.extruder(4 * object)).collect();
        assert_eq!(per_object, [1, 0, 0]);
        assert_eq!(mesh.extruders.len(), 12);
        assert_eq!(mesh.used_extruders(), [0, 1]);
        assert!(diagnostics.is_empty());

        // Split into objects, the same triangles in the same places.
        let objects = parse_3mf_plate_objects(&bytes, None, &mut diagnostics).unwrap();
        let ids: Vec<u32> = objects.iter().map(|(id, _)| *id).collect();
        assert_eq!(ids, [1, 2, 3]);
        let mut merged = Mesh::default();
        for (_, object) in &objects {
            assert_eq!(object.triangles.len(), 4);
            merged.merge(object);
        }
        assert_eq!(merged.vertices, mesh.vertices);
        assert_eq!(merged.triangles, mesh.triangles);
        assert_eq!(objects[0].1.used_extruders(), [1]);
        assert_eq!(objects[1].1.used_extruders(), [0]);
    }

    /// Extruders of the triangles of a mesh.
    fn extruders(mesh: &Mesh) -> Vec<u32> {
        (0..mesh.triangles.len())
            .map(|t| mesh.extruder(t))
            .collect()
    }

    #[test]
    fn parts_of_a_project_keep_their_own_extruders() {
        // Object 10 has three parts (objects 1 to 3) and a modifier
        // (object 4).
        let text = model(
            "",
            &format!(
                "<resources><object id=\"1\">{TETRAHEDRON}</object><object id=\"2\">{TETRAHEDRON}</object><object id=\"3\">{TETRAHEDRON}</object><object id=\"4\">{TETRAHEDRON}</object><object id=\"10\"><components><component objectid=\"1\"/><component objectid=\"2\" transform=\"1 0 0 0 1 0 0 0 1 5 0 0\"/><component objectid=\"3\" transform=\"1 0 0 0 1 0 0 0 1 10 0 0\"/><component objectid=\"4\"/></components></object></resources><build><item objectid=\"10\"/></build>"
            ),
        );
        let config = |object: &str| {
            format!(
                "<config><object id=\"10\"><metadata key=\"name\" value=\"Body\"/>{object}<part id=\"1\" subtype=\"normal_part\"><metadata key=\"name\" value=\"a\"/></part><part id=\"2\" subtype=\"normal_part\"><metadata key=\"extruder\" value=\"2\"/></part><part id=\"3\" subtype=\"normal_part\"><metadata key=\"extruder\" value=\"0\"/></part><part id=\"4\" subtype=\"modifier_part\"><metadata key=\"extruder\" value=\"4\"/></part></object></config>"
            )
        };
        let read = |object: &str| {
            let bytes = package(&[("3D/3dmodel.model", &text), (PLATE_PART, &config(object))]);
            let mut diagnostics = Diagnostics::new();
            let mesh = parse_3mf(&bytes, &mut diagnostics).unwrap();
            let objects = parse_3mf_plate_parts(&bytes, None, &mut diagnostics).unwrap();
            assert_eq!(objects.len(), 1);
            assert_eq!(objects[0].mesh, mesh);
            assert_eq!(objects[0].modifiers.len(), 1);
            // The modifier names extruder 4.
            assert_eq!(objects[0].modifier_extruders, [(4, 3)]);
            assert!(has_modifier_extruders(&bytes));
            mesh
        };
        // Part 2 prints with extruder 2; the others, part 3 with 0 too,
        // with their object's: the first by default, or the one it names.
        let mesh = read("");
        assert_eq!(mesh.triangles.len(), 12);
        assert_eq!(extruders(&mesh), [[0; 4], [1; 4], [0; 4]].concat());
        assert_eq!(mesh.used_extruders(), [0, 1]);
        let mesh = read("<metadata key=\"extruder\" value=\"3\"/>");
        assert_eq!(extruders(&mesh), [[2; 4], [1; 4], [2; 4]].concat());
    }

    /// A tetrahedron as in [`TETRAHEDRON`] whose triangles carry
    /// `properties`, written into each `<triangle>` element.
    fn tetrahedron_with(properties: [&str; 4]) -> String {
        let corners = [[0, 2, 1], [0, 1, 3], [1, 2, 3], [2, 0, 3]];
        let triangles: String = corners
            .iter()
            .zip(properties)
            .map(|([a, b, c], p)| format!("<triangle v1=\"{a}\" v2=\"{b}\" v3=\"{c}\" {p}/>"))
            .collect();
        format!(
            "<mesh><vertices><vertex x=\"0\" y=\"0\" z=\"0\"/><vertex x=\"1\" y=\"0\" z=\"0\"/><vertex x=\"0\" y=\"1\" z=\"0\"/><vertex x=\"0\" y=\"0\" z=\"1\"/></vertices><triangles>{triangles}</triangles></mesh>"
        )
    }

    #[test]
    fn materials_choose_extruders_in_the_order_of_first_use() {
        // Object 1 is green by default; its second triangle is red, its
        // third blue. Object 2 takes the second colour of a colour group,
        // object 3 the first, which no triangle uses before.
        let text = model(
            &format!("xmlns:m=\"{MATERIAL_NS}\" requiredextensions=\"m\""),
            &format!(
                "<resources><basematerials id=\"5\"><base name=\"Red PLA\" displaycolor=\"#FF0000\"/><base name=\"Green PLA\" displaycolor=\"#00ff00FF\"/><base name=\"Blue PLA\" displaycolor=\"blue\"/></basematerials><m:colorgroup id=\"6\"><m:color color=\"#FFFFFF\"/><m:color color=\"#000000\"/></m:colorgroup><object id=\"1\" pid=\"5\" pindex=\"1\">{}</object><object id=\"2\" pid=\"6\" pindex=\"1\">{TETRAHEDRON}</object><object id=\"3\" pid=\"6\" pindex=\"0\">{TETRAHEDRON}</object></resources><build><item objectid=\"1\"/><item objectid=\"2\" transform=\"1 0 0 0 1 0 0 0 1 5 0 0\"/><item objectid=\"3\" transform=\"1 0 0 0 1 0 0 0 1 10 0 0\"/></build>",
                tetrahedron_with([
                    "",
                    "pid=\"5\" p1=\"0\" p2=\"1\" p3=\"1\"",
                    "p1=\"2\"",
                    "pid=\"5\" p1=\"1\""
                ])
            ),
        );
        let (mesh, diagnostics) = parse(&[("3D/3dmodel.model", &text)]).unwrap();
        assert_eq!(extruders(&mesh), [0, 1, 2, 0, 3, 3, 3, 3, 4, 4, 4, 4]);
        // The material extension is understood, so not reported.
        assert_eq!(diagnostics.codes(), ["model.materials"]);
        let report = &diagnostics.as_slice()[0];
        assert_eq!(report.context["materials"], "5");
        assert_eq!(
            report.context["colours"],
            "#00FF00 #FF0000 - #000000 #FFFFFF"
        );
        assert!(
            report
                .message
                .contains("1 Green PLA (#00FF00), 2 Red PLA (#FF0000), 3 Blue PLA, 4 #000000")
        );

        // Split, the objects keep the extruders of the whole.
        let objects = parse_3mf_plate_objects(
            &package(&[("3D/3dmodel.model", &text)]),
            None,
            &mut Diagnostics::new(),
        )
        .unwrap();
        let split: Vec<Vec<u32>> = objects.iter().map(|(_, mesh)| extruders(mesh)).collect();
        assert_eq!(split, [vec![0, 1, 2, 0], vec![3; 4], vec![4; 4]]);
    }

    #[test]
    fn one_material_or_none_changes_nothing() {
        // As some CAD programs write it: one colour for the whole object.
        let text = model(
            &format!("xmlns:m=\"{MATERIAL_NS}\""),
            &format!(
                "<resources><m:colorgroup id=\"2\"><m:color color=\"#F5F5F6FF\"/><m:color color=\"#F5F5F6FF\"/></m:colorgroup><m:colorgroup id=\"3\"/><object id=\"1\" pid=\"2\" pindex=\"1\">{TETRAHEDRON}</object></resources><build><item objectid=\"1\"/></build>"
            ),
        );
        let plain = model(
            "",
            &format!(
                "<resources><object id=\"1\">{TETRAHEDRON}</object></resources><build><item objectid=\"1\"/></build>"
            ),
        );
        let (mesh, diagnostics) = parse(&[("3D/3dmodel.model", &text)]).unwrap();
        let (without, _) = parse(&[("3D/3dmodel.model", &plain)]).unwrap();
        assert_eq!(mesh, without);
        assert!(mesh.extruders.is_empty());
        assert!(diagnostics.is_empty(), "{:?}", diagnostics.codes());
    }

    #[test]
    fn too_many_materials_fall_back_to_extruder_0() {
        // 66 objects, each with a colour of its own.
        let count = MAX_MATERIALS + 2;
        let colours: String = (0..count)
            .map(|i| format!("<m:color color=\"#{i:06X}\"/>"))
            .collect();
        let objects: String = (0..count)
            .map(|i| {
                format!(
                    "<object id=\"{}\" pid=\"1\" pindex=\"{i}\">{TETRAHEDRON}</object>",
                    i + 2
                )
            })
            .collect();
        let items: String = (0..count)
            .map(|i| {
                format!(
                    "<item objectid=\"{}\" transform=\"1 0 0 0 1 0 0 0 1 {} 0 0\"/>",
                    i + 2,
                    2 * i
                )
            })
            .collect();
        // The second triangle of every object names a group that does not
        // exist.
        let objects = objects.replacen(
            "<triangle v1=\"0\" v2=\"1\" v3=\"3\"/>",
            "<triangle v1=\"0\" v2=\"1\" v3=\"3\" pid=\"99\" p1=\"0\"/>",
            count,
        );
        let text = model(
            &format!("xmlns:m=\"{MATERIAL_NS}\""),
            &format!(
                "<resources><m:colorgroup id=\"1\">{colours}</m:colorgroup>{objects}</resources><build>{items}</build>"
            ),
        );
        let (mesh, diagnostics) = parse(&[("3D/3dmodel.model", &text)]).unwrap();
        let per_object: Vec<u32> = (0..count).map(|o| mesh.extruder(4 * o)).collect();
        let expected: Vec<u32> = (0..MAX_MATERIALS as u32).chain([0, 0]).collect();
        assert_eq!(per_object, expected);
        assert_eq!(mesh.extruder(1), 0);
        assert_eq!(
            diagnostics.codes(),
            [
                "model.materials",
                "model.too_many_materials",
                "model.unsupported_properties"
            ]
        );
        assert_eq!(diagnostics.as_slice()[1].context["materials"], "66");
        assert_eq!(
            diagnostics.as_slice()[2].context["triangles"],
            count.to_string()
        );
    }

    /// Parses `parts` (names with content in bytes) with the filament
    /// colours `filaments`.
    fn parse_with(parts: &[(&str, &[u8])], filaments: &[[u8; 3]]) -> (Mesh, Diagnostics) {
        let mut all: Vec<(&str, &[u8])> = vec![("[Content_Types].xml", TYPES.as_bytes())];
        all.extend_from_slice(parts);
        let bytes = write_binary_package(&all).unwrap();
        let mut diagnostics = Diagnostics::new();
        let mesh =
            parse_3mf_plate_with_filaments(&bytes, None, filaments, &mut diagnostics).unwrap();
        (mesh, diagnostics)
    }

    #[test]
    fn gradients_take_the_colour_at_the_centre_of_the_triangle() {
        // Red and blue, then two gradients: the first two thirds red at its
        // centre (#AA0055), the second two thirds blue (#5500AA).
        let text = model(
            &format!("xmlns:m=\"{MATERIAL_NS}\""),
            &format!(
                "<resources><m:colorgroup id=\"2\"><m:color color=\"#FF0000\"/><m:color color=\"#0000FF\"/></m:colorgroup><object id=\"1\" pid=\"2\" pindex=\"0\">{}</object></resources><build><item objectid=\"1\"/></build>",
                tetrahedron_with([
                    "",
                    "p1=\"1\"",
                    "p1=\"0\" p2=\"0\" p3=\"1\"",
                    "pid=\"2\" p1=\"1\" p2=\"0\" p3=\"1\""
                ])
            ),
        );
        let part = [("3D/3dmodel.model", text.as_bytes())];
        // Without filament colours the gradients take the nearest material.
        let (mesh, diagnostics) = parse_with(&part, &[]);
        assert_eq!(extruders(&mesh), [0, 1, 0, 1]);
        assert_eq!(
            diagnostics.codes(),
            ["model.materials", "model.triangle_colours"]
        );
        let report = &diagnostics.as_slice()[1];
        assert_eq!(report.context["triangles"], "2");
        assert_eq!(report.context["colours"], "2");
        assert!(
            report
                .message
                .contains("material whose colour lies nearest")
        );
        // With them every triangle takes the nearest filament: purple is
        // nearer to both gradients than red or blue.
        let filaments = [[0, 0, 255], [255, 0, 0], [128, 0, 128]];
        let (mesh, diagnostics) = parse_with(&part, &filaments);
        assert_eq!(extruders(&mesh), [1, 0, 2, 2]);
        let report = &diagnostics.as_slice()[0];
        assert_eq!(report.context["extruders"], "2 1");
        assert!(
            report.message.contains("#FF0000 with 2"),
            "{}",
            report.message
        );

        // Only gradients and no filament colours: nothing to compare with.
        let only = text.replace(
            "<triangle v1=\"0\" v2=\"2\" v3=\"1\" />",
            "<triangle v1=\"0\" v2=\"2\" v3=\"1\" p1=\"0\" p2=\"1\"/>",
        );
        let only = only.replace(
            "<triangle v1=\"0\" v2=\"1\" v3=\"3\" p1=\"1\"/>",
            "<triangle v1=\"0\" v2=\"1\" v3=\"3\" p1=\"1\" p3=\"0\"/>",
        );
        let (mesh, diagnostics) = parse_with(&[("3D/3dmodel.model", only.as_bytes())], &[]);
        assert!(mesh.extruders.is_empty());
        assert_eq!(diagnostics.codes(), ["model.triangle_colours"]);
        assert!(
            diagnostics.as_slice()[0]
                .message
                .contains("extruder 1, since")
        );
    }

    /// A model with a 2 × 2 texture (red and green on top, blue and white
    /// below) on the four triangles of a tetrahedron, repeated or clamped
    /// along u as `tile` says, as `<m:texture2d>` of type `kind`.
    fn textured(tile: &str, kind: &str) -> String {
        model(
            &format!("xmlns:m=\"{MATERIAL_NS}\""),
            &format!(
                "<resources><m:texture2d id=\"5\" path=\"/3D/Textures/t.png\" contenttype=\"{kind}\" tilestyleu=\"{tile}\"/><m:texture2dgroup id=\"6\" texid=\"5\"><m:tex2coord u=\"0.25\" v=\"0.25\"/><m:tex2coord u=\"0.75\" v=\"0.75\"/><m:tex2coord u=\"0.25\" v=\"0.75\"/><m:tex2coord u=\"1.25\" v=\"0.25\"/><m:tex2coord u=\"x\" v=\"0\"/></m:texture2dgroup><object id=\"1\" pid=\"6\" pindex=\"0\">{}</object></resources><build><item objectid=\"1\"/></build>",
                tetrahedron_with(["", "p1=\"1\"", "p1=\"0\" p2=\"1\" p3=\"2\"", "p1=\"3\""])
            ),
        )
    }

    /// The texture of [`textured`] as PNG.
    fn texture() -> Vec<u8> {
        let pixels = [
            255, 0, 0, 255, 0, 255, 0, 255, //
            0, 0, 255, 255, 255, 255, 255, 128,
        ];
        slicer_core::png::encode(2, 2, slicer_core::png::ColorType::Rgba, &pixels).unwrap()
    }

    #[test]
    fn textures_give_the_colour_at_the_centre_of_the_triangle() {
        let png = texture();
        let filaments = [[255, 0, 0], [0, 255, 0], [0, 0, 255], [250, 250, 250]];
        let read = |tile: &str| {
            let text = textured(tile, "image/png");
            let parts = [
                ("3D/3dmodel.model", text.as_bytes()),
                ("3D/Textures/t.png", png.as_slice()),
            ];
            parse_with(&parts, &filaments)
        };
        // Lower left blue, upper right green, the centre of the third
        // triangle (u 0.42, v 0.58) in the upper left red, and u 1.25
        // repeated is blue again, clamped the white edge.
        let (mesh, diagnostics) = read("wrap");
        assert_eq!(extruders(&mesh), [2, 1, 0, 2]);
        assert_eq!(diagnostics.codes(), ["model.triangle_colours"]);
        assert_eq!(diagnostics.as_slice()[0].context["colours"], "3");
        let (mesh, _) = read("clamp");
        assert_eq!(extruders(&mesh), [2, 1, 0, 3]);
        let (mesh, _) = read("mirror");
        assert_eq!(extruders(&mesh), [2, 1, 0, 3]);

        // A JPEG texture with the same colours in 8 x 8 blocks.
        let text = textured("wrap", "image/jpeg");
        let parts = [
            ("3D/3dmodel.model", text.as_bytes()),
            (
                "3D/Textures/t.png",
                include_bytes!("testdata/quadrants.jpg").as_slice(),
            ),
        ];
        let (mesh, diagnostics) = parse_with(&parts, &filaments);
        assert_eq!(extruders(&mesh), [2, 1, 0, 2]);
        assert_eq!(diagnostics.codes(), ["model.triangle_colours"]);

        // A coordinate that is not a number is no colour.
        let text = textured("wrap", "image/png").replace("p1=\"3\"", "p1=\"4\"");
        let parts = [
            ("3D/3dmodel.model", text.as_bytes()),
            ("3D/Textures/t.png", png.as_slice()),
        ];
        let (mesh, diagnostics) = parse_with(&parts, &filaments);
        assert_eq!(extruders(&mesh), [2, 1, 0, 0]);
        assert_eq!(
            diagnostics.codes(),
            ["model.triangle_colours", "model.unsupported_properties"]
        );
    }

    #[test]
    fn textures_that_cannot_be_read_are_reported() {
        let png = texture();
        let jpeg = textured("wrap", "image/jpeg");
        let text = textured("wrap", "image/png");
        let cases: [(&str, &[u8]); 4] = [
            (&jpeg, include_bytes!("testdata/progressive.jpg")),
            (&text, b"not a png"),
            (&text, &png[..png.len() / 2]),
            (
                &text.replace("/3D/Textures/t.png", "/3D/Textures/gone.png"),
                &png,
            ),
        ];
        for (model, image) in cases {
            let parts = [
                ("3D/3dmodel.model", model.as_bytes()),
                ("3D/Textures/t.png", image),
            ];
            let (mesh, diagnostics) = parse_with(&parts, &[[255, 0, 0], [0, 0, 255]]);
            assert!(mesh.extruders.is_empty());
            assert_eq!(
                diagnostics.codes(),
                ["model.texture_unreadable", "model.unsupported_properties"]
            );
            assert_eq!(diagnostics.as_slice()[1].context["triangles"], "4");
        }

        // Broken images never panic.
        let mut state = 0x2545_f491_4f6c_dd1d;
        for _ in 0..300 {
            let image = crate::mutate(&png, &mut state);
            let parts = [
                ("3D/3dmodel.model", text.as_bytes()),
                ("3D/Textures/t.png", image.as_slice()),
            ];
            let (mesh, _) = parse_with(&parts, &[[255, 0, 0]]);
            assert_eq!(mesh.triangles.len(), 4);
        }
    }

    #[test]
    fn materials_take_the_nearest_filament_colour() {
        let text = model(
            "",
            &format!(
                "<resources><basematerials id=\"1\"><base name=\"White\" displaycolor=\"#FFFFFF\"/><base name=\"Black\" displaycolor=\"#101010\"/></basematerials><object id=\"2\" pid=\"1\" pindex=\"0\">{TETRAHEDRON}</object><object id=\"3\" pid=\"1\" pindex=\"1\">{TETRAHEDRON}</object></resources><build><item objectid=\"2\"/><item objectid=\"3\" transform=\"1 0 0 0 1 0 0 0 1 5 0 0\"/></build>"
            ),
        );
        let part = [("3D/3dmodel.model", text.as_bytes())];
        let (mesh, diagnostics) = parse_with(&part, &[]);
        assert_eq!(mesh.used_extruders(), [0, 1]);
        assert_eq!(mesh.extruder(0), 0);
        assert_eq!(
            diagnostics.as_slice()[0].context["colours"],
            "#FFFFFF #101010"
        );
        // Black and white filaments: the materials swap.
        let (mesh, diagnostics) = parse_with(&part, &[[0, 0, 0], [240, 240, 240], [255, 0, 0]]);
        assert_eq!(mesh.extruder(0), 1);
        assert_eq!(mesh.extruder(4), 0);
        assert_eq!(diagnostics.as_slice()[0].context["extruders"], "2 1");
        // A single material keeps extruder 0 whatever the filaments.
        let single = text.replace("pindex=\"1\"", "pindex=\"0\"");
        let (mesh, diagnostics) = parse_with(
            &[("3D/3dmodel.model", single.as_bytes())],
            &[[0, 0, 0], [255, 255, 255]],
        );
        assert!(mesh.extruders.is_empty());
        assert!(diagnostics.is_empty());
    }

    #[test]
    fn extensions_and_other_object_types_are_reported() {
        let text = model(
            "xmlns:v=\"http://example.com/vendor\" xmlns:m=\"http://example.com/materials\" xmlns:x=\"http://example.com/declared-only\" requiredextensions=\"m v\"",
            &format!(
                "<metadata name=\"Title\">x</metadata><resources><v:thing v:x=\"1\"><v:vertex x=\"9\"/></v:thing><object id=\"1\" v:colour=\"red\">{TETRAHEDRON}</object><object id=\"2\" type=\"support\">{TETRAHEDRON}</object></resources><build><item objectid=\"1\"/><item objectid=\"2\"/></build>"
            ),
        );
        let (mesh, diagnostics) = parse(&[("3D/3dmodel.model", &text)]).unwrap();
        assert_eq!(mesh.triangles.len(), 4);
        assert_eq!(
            diagnostics.codes(),
            ["model.unsupported_extension", "model.skipped_objects"]
        );
        assert_eq!(
            diagnostics.as_slice()[0].context["extensions"],
            "http://example.com/materials http://example.com/vendor"
        );
    }

    #[test]
    fn painting_codes_of_other_slicers_are_decoded() {
        assert_eq!(decode_painting("4", Codes::Orca), Some((1, false)));
        assert_eq!(decode_painting("8", Codes::Orca), Some((2, false)));
        // State 3 and up: 3 more than the next four bits.
        assert_eq!(decode_painting("1C", Codes::Orca), Some((4, false)));
        // Split on all three sides into four: three parts enforce, one
        // blocks.
        assert_eq!(decode_painting("84443", Codes::Orca), Some((1, true)));
        // The first quarter split again into three enforcing and one
        // blocking part, the other quarters block.
        assert_eq!(decode_painting("888844433", Codes::Orca), Some((2, true)));
        for broken in ["", "G", "3", "843"] {
            assert_eq!(decode_painting(broken, Codes::Orca), None, "{broken}");
        }
    }

    #[test]
    fn long_painting_codes_of_prusaslicer_are_decoded() {
        let prusa = |code| decode_painting(code, Codes::Prusa);
        // The last state in six bits, then those in fourteen.
        for (code, state) in [
            ("DC", 16),
            ("00EC", 17),
            ("01EC", 18),
            ("0FEC", 32),
            ("10EC", 33),
            ("EEEC", 255),
        ] {
            assert_eq!(prusa(code), Some((state, false)), "{code}");
        }
        // One of four parts, with parts after it still read rightly.
        assert_eq!(prusa("401EC443"), Some((1, true)));
        // Cut off, or above the states there are.
        for broken in ["EC", "1EC", "EFEC", "FFEC"] {
            assert_eq!(prusa(broken), None, "{broken}");
        }
    }

    #[test]
    fn long_painting_codes_of_orca_slicer_are_decoded() {
        let orca = |code: &str| decode_painting(code, Codes::Orca);
        // The codes of `CONST_FILAMENTS` in src/libslic3r/Model.cpp of both
        // slicers, from state 16 to their last, 32.
        let codes = [
            "DC", "EC", "0FC", "1FC", "2FC", "3FC", "4FC", "5FC", "6FC", "7FC", "8FC", "9FC",
            "AFC", "BFC", "CFC", "DFC", "EFC",
        ];
        for (code, state) in codes.into_iter().zip(16..) {
            assert_eq!(orca(code), Some((state, false)), "{code}");
        }
        // Bambu Studio goes on the same way after that.
        assert_eq!(orca("0FFC"), Some((33, false)));
        // One of four parts, with parts after it still read rightly.
        assert_eq!(orca("41FC443"), Some((1, true)));
        // Cut off, or above the states there are.
        let long = format!("0{}C", "F".repeat(17));
        for broken in ["FC", "FFC", &long] {
            assert_eq!(orca(broken), None, "{broken}");
        }
    }

    #[test]
    fn painting_with_many_filaments_follows_the_slicer_that_wrote_it() {
        let body = tetrahedron_with([
            "slic3rpe:mmu_segmentation=\"01EC\"",
            "slic3rpe:mmu_segmentation=\"DC\"",
            "paint_color=\"1FC\"",
            "slic3rpe:mmu_segmentation=\"401EC443\"",
        ]);
        let text = model(
            "xmlns:slic3rpe=\"http://schemas.slic3r.org/3mf/2017/06\"",
            &format!(
                "<resources><object id=\"1\">{body}</object></resources><build><item objectid=\"1\"/></build>"
            ),
        );
        let (mesh, diagnostics) = parse(&[("3D/3dmodel.model", &text)]).unwrap();
        assert!(diagnostics.is_empty(), "{:?}", diagnostics.codes());
        // Extruders count from 0. The last triangle is split into four,
        // its three neighbours in two each.
        let count = |extruder| mesh.extruders.iter().filter(|&&e| e == extruder).count();
        assert_eq!(mesh.triangles.len(), 10);
        assert_eq!([count(17), count(15), count(18), count(0)], [3, 2, 2, 3]);
    }

    #[test]
    fn painting_of_other_slicers_is_read() {
        let body = tetrahedron_with([
            "paint_supports=\"4\"",
            "paint_color=\"8\"",
            "slic3rpe:custom_seam=\"8\"",
            "paint_supports=\"84443\" paint_fuzzy_skin=\"4\"",
        ]);
        let text = model(
            "xmlns:slic3rpe=\"http://schemas.slic3r.org/3mf/2017/06\"",
            &format!(
                "<resources><object id=\"1\">{body}</object></resources><build><item objectid=\"1\"/></build>"
            ),
        );
        let (mesh, diagnostics) = parse(&[("3D/3dmodel.model", &text)]).unwrap();
        // The last triangle is split into four, one of them blocked, and
        // its three neighbours in two each.
        assert_eq!(mesh.triangles.len(), 10);
        let all = 0..mesh.triangles.len();
        let count = |f: &dyn Fn(usize) -> bool| all.clone().filter(|&i| f(i)).count();
        assert_eq!(count(&|i| mesh.support(i) == SeamPaint::Block), 1);
        // Three parts of it, and both halves of the first triangle.
        assert_eq!(count(&|i| mesh.support(i) == SeamPaint::Enforce), 5);
        assert_eq!(count(&|i| mesh.seam(i) == SeamPaint::Block), 2);
        assert_eq!(count(&|i| mesh.extruders[i] == 1), 2);
        // Still closed: every edge has its two triangles.
        let mut edges = BTreeMap::new();
        for t in &mesh.triangles {
            for (a, b) in [(t[0], t[1]), (t[1], t[2]), (t[2], t[0])] {
                *edges.entry((a.min(b), a.max(b))).or_insert(0) += 1;
            }
        }
        assert!(edges.values().all(|&n| n == 2), "{edges:?}");
        assert_eq!(diagnostics.codes(), ["model.paint_ignored"]);
        assert_eq!(
            diagnostics.as_slice()[0].context["attributes"],
            "paint_fuzzy_skin"
        );

        // Written and read again, seams and supports stay.
        let mut cube = Mesh::cuboid(10.0, 10.0, 10.0);
        cube.set_seam(2, SeamPaint::Enforce);
        cube.set_support(5, SeamPaint::Block);
        let mut warnings = Diagnostics::new();
        let back = parse_3mf(&write_3mf(&cube).unwrap(), &mut warnings).unwrap();
        assert!(warnings.is_empty(), "{:?}", warnings.codes());
        assert_eq!(back.seams, cube.seams);
        assert_eq!(back.supports, cube.supports);
    }

    #[test]
    fn seam_painting_is_read_in_its_own_namespace() {
        let body = tetrahedron_with([
            "s:seam=\"enforce\"",
            "",
            "s:seam=\"block\" paint_seam=\"8\"",
            "s:seam=\"maybe\" paint_color=\"4\"",
        ]);
        let text = model(
            &format!("xmlns:s=\"{PAINT_NS}\""),
            &format!(
                "<resources><object id=\"1\">{body}</object></resources><build><item objectid=\"1\"/></build>"
            ),
        );
        let (mesh, diagnostics) = parse(&[("3D/3dmodel.model", &text)]).unwrap();
        let seams: Vec<SeamPaint> = (0..4).map(|i| mesh.seam(i)).collect();
        assert_eq!(
            seams,
            [
                SeamPaint::Enforce,
                SeamPaint::None,
                SeamPaint::Block,
                SeamPaint::None
            ]
        );
        // Unknown values are reported; the colour of another slicer is
        // read.
        assert_eq!(diagnostics.codes(), ["model.paint_ignored"]);
        let context = &diagnostics.as_slice()[0].context;
        assert_eq!(context["attributes"], "seam=\"maybe\"");
        assert_eq!(context["triangles"], "1");

        // `seam` in another namespace, or none, is not painting.
        let plain = model(
            "xmlns:v=\"http://example.com/vendor\"",
            &format!(
                "<resources><object id=\"1\">{}</object></resources><build><item objectid=\"1\"/></build>",
                tetrahedron_with(["v:seam=\"enforce\"", "seam=\"block\"", "", ""])
            ),
        );
        let (mesh, diagnostics) = parse(&[("3D/3dmodel.model", &plain)]).unwrap();
        assert!(mesh.seams.is_empty());
        assert!(diagnostics.is_empty());
    }

    #[test]
    fn broken_files_give_errors() {
        let mut diagnostics = Diagnostics::new();
        assert!(matches!(
            parse_3mf(b"PK\x03\x04 not really", &mut diagnostics),
            Err(ThreeMfError::Archive(_))
        ));
        assert!(matches!(
            parse(&[("other.txt", "x")]),
            Err(ThreeMfError::MissingPart { .. })
        ));
        assert!(matches!(
            parse(&[("3D/3dmodel.model", "<model><oops></model>")]),
            Err(ThreeMfError::Xml { .. })
        ));

        let with = |attributes: &str, body: &str| {
            parse(&[("3D/3dmodel.model", &model(attributes, body))]).map(|_| ())
        };
        assert_eq!(
            with("unit=\"furlong\"", ""),
            Err(ThreeMfError::UnsupportedUnit {
                unit: "furlong".to_string()
            })
        );
        assert_eq!(
            with("", "<resources/><build/>"),
            Err(ThreeMfError::NoTriangles)
        );
        assert_eq!(
            with("", "<build><item objectid=\"3\"/></build>"),
            Err(ThreeMfError::UnknownObject { object: 3 })
        );
        assert_eq!(
            with(
                "",
                "<resources><object id=\"1\"><mesh><vertices><vertex x=\"0\" y=\"0\" z=\"0\"/></vertices><triangles><triangle v1=\"0\" v2=\"1\" v3=\"2\"/></triangles></mesh></object></resources><build><item objectid=\"1\"/></build>"
            ),
            Err(ThreeMfError::InvalidIndex { object: 1 })
        );
        assert!(matches!(
            with(
                "",
                "<resources><object id=\"1\"><mesh><vertices><vertex x=\"0\" y=\"zero\" z=\"0\"/></vertices></mesh></object></resources>"
            ),
            Err(ThreeMfError::InvalidAttribute {
                element: "vertex",
                attribute: "y",
                ..
            })
        ));
        assert!(matches!(
            with(
                "",
                "<resources/><build><item objectid=\"1\" transform=\"1 0 0\"/></build>"
            ),
            Err(ThreeMfError::InvalidAttribute {
                element: "item",
                attribute: "transform",
                ..
            })
        ));
        assert_eq!(
            with(
                "",
                &format!(
                    "<resources><object id=\"1\">{TETRAHEDRON}<components><component objectid=\"1\"/></components></object></resources><build><item objectid=\"1\"/></build>"
                )
            ),
            Err(ThreeMfError::ComponentCycle)
        );
        assert_eq!(
            with(
                "",
                &format!(
                    "<resources><object id=\"1\">{TETRAHEDRON}</object></resources><build><item objectid=\"1\" transform=\"1e308 0 0 0 1e308 0 0 0 1 1e308 0 0\"/></build>"
                )
            ),
            Err(ThreeMfError::NonFiniteCoordinate)
        );
    }
}
