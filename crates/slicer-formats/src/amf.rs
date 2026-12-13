//! Reading AMF files (Additive Manufacturing File Format, ISO/ASTM 52915),
//! plain or zipped: every object's vertices and the triangles of its
//! volumes, in the unit the file names, placed as its constellation says.
//! Volumes of different materials print with different extruders, in the
//! order the materials first appear. Curved triangles (`<edge>`), colours
//! and metadata are left out.

use std::io::{Cursor, Read};

use quick_xml::events::Event;
use slicer_core::{Diagnostic, Mesh};

use crate::project::MAX_FILE_BYTES;
use crate::threemf::attributes;

/// Whether `bytes` are an AMF document (an XML document with an `<amf>`
/// root near its start).
pub(crate) fn looks_like_amf(bytes: &[u8]) -> bool {
    crate::xml_root(bytes).as_deref() == Some("amf")
}

/// The AMF document inside `bytes` if they are a ZIP archive holding one
/// `.amf` file and no 3MF model.
pub(crate) fn zipped_amf(bytes: &[u8]) -> Option<Result<Vec<u8>, Diagnostic>> {
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes)).ok()?;
    let names: Vec<String> = (archive.file_names().flatten())
        .map(|name| name.into_owned())
        .collect();
    if names
        .iter()
        .any(|name| name.to_ascii_lowercase().starts_with("3d/"))
    {
        return None;
    }
    let name = names
        .iter()
        .find(|name| name.to_ascii_lowercase().ends_with(".amf"))?;
    let mut entry = archive.by_name(name).ok()?;
    let mut document = Vec::new();
    Some(
        match (&mut entry)
            .take(MAX_FILE_BYTES + 1)
            .read_to_end(&mut document)
        {
            Ok(_) if document.len() as u64 > MAX_FILE_BYTES => Err(Diagnostic::error(
                "model.too_large",
                "the AMF document in the archive is too large",
            )),
            Ok(_) => Ok(document),
            Err(e) => Err(Diagnostic::error(
                "model.archive",
                format!("the AMF archive cannot be read: {e}"),
            )),
        },
    )
}

/// Millimetres per unit of an AMF file.
fn unit_scale(unit: &str) -> Option<f64> {
    Some(match unit.trim().to_ascii_lowercase().as_str() {
        "" | "millimeter" | "millimetre" => 1.0,
        "inch" => 25.4,
        "feet" | "foot" => 304.8,
        "meter" | "metre" => 1000.0,
        "micron" | "micrometer" | "micrometre" => 0.001,
        _ => return None,
    })
}

/// One object of the file.
#[derive(Default)]
struct Object {
    id: String,
    vertices: Vec<[f64; 3]>,
    /// Triangles with the material of their volume.
    triangles: Vec<([u32; 3], Option<String>)>,
}

/// Where a constellation puts an object: its offset and its turns about
/// x, y and z in degrees.
struct Instance {
    object: String,
    delta: [f64; 3],
    turn: [f64; 3],
}

fn xml_error(message: impl std::fmt::Display) -> Diagnostic {
    Diagnostic::error(
        "model.xml",
        format!("the AMF document is not valid XML: {message}"),
    )
    .with("part", "amf")
}

/// Reads an AMF document, or a ZIP archive holding one.
///
/// # Errors
///
/// `model.xml` for broken XML, `model.unsupported_unit` for an unknown
/// unit, `model.invalid_vertex` for a coordinate that is not a number,
/// `model.non_finite` for one that is not finite, `model.invalid_index`
/// for a triangle naming a vertex its object does not have,
/// `model.unknown_object` for an instance of an object that does not
/// exist, `model.no_triangles` for a file without triangles, and the
/// errors of reading the archive.
pub fn parse_amf(bytes: &[u8]) -> Result<Mesh, Diagnostic> {
    let unzipped;
    let bytes = match zipped_amf(bytes) {
        Some(document) => {
            unzipped = document?;
            &unzipped[..]
        }
        None => bytes,
    };
    let text = String::from_utf8_lossy(bytes);
    let mut reader = quick_xml::Reader::from_str(&text);
    let mut scale = 1.0;
    let mut objects: Vec<Object> = Vec::new();
    let mut instances: Vec<Instance> = Vec::new();
    let mut material: Option<String> = None;
    // The element whose text is being read and the text so far.
    let mut field: Option<String> = None;
    let mut value = String::new();
    let mut vertex = [None; 3];
    let mut triangle = [None; 3];
    let mut instance: Option<Instance> = None;
    loop {
        let event = reader.read_event().map_err(xml_error)?;
        // An empty element ends where it starts.
        let empty = matches!(event, Event::Empty(_));
        match event {
            Event::Start(element) | Event::Empty(element) => {
                let name = element.local_name().into_inner().to_string();
                match name.as_str() {
                    "amf" => {
                        let [unit] = attributes(&element, ["unit"]);
                        let unit = unit.unwrap_or_default();
                        scale = unit_scale(&unit).ok_or_else(|| {
                            Diagnostic::error(
                                "model.unsupported_unit",
                                format!("the AMF unit \"{unit}\" is not known"),
                            )
                            .with("unit", &unit)
                        })?;
                    }
                    "object" => {
                        let [id] = attributes(&element, ["id"]);
                        objects.push(Object {
                            id: id.unwrap_or_default(),
                            ..Object::default()
                        });
                    }
                    "volume" => {
                        let [id] = attributes(&element, ["materialid"]);
                        material = id;
                    }
                    "vertex" => vertex = [None; 3],
                    "triangle" => triangle = [None; 3],
                    "instance" => {
                        let [id] = attributes(&element, ["objectid"]);
                        let placed = Instance {
                            object: id.unwrap_or_default(),
                            delta: [0.0; 3],
                            turn: [0.0; 3],
                        };
                        match empty {
                            true => instances.push(placed),
                            false => instance = Some(placed),
                        }
                    }
                    "x" | "y" | "z" | "v1" | "v2" | "v3" | "deltax" | "deltay" | "deltaz"
                    | "rx" | "ry" | "rz" => {
                        field = Some(name);
                        value.clear();
                    }
                    _ => {}
                }
            }
            Event::Text(text) => {
                if field.is_some() {
                    value.push_str(&text.xml_content(quick_xml::XmlVersion::Implicit1_0));
                }
            }
            Event::End(element) => {
                let name = element.local_name().into_inner();
                if field.as_deref() == Some(name) {
                    field = None;
                    store(
                        name,
                        value.trim(),
                        &mut vertex,
                        &mut triangle,
                        instance.as_mut(),
                    )?;
                }
                match name {
                    "vertex" => {
                        let point = vertex.map(|c| c.unwrap_or(0.0) * scale);
                        if let Some(object) = objects.last_mut() {
                            object.vertices.push(point);
                        }
                    }
                    "triangle" => {
                        let corners = triangle.map(|v| v.unwrap_or(u32::MAX));
                        if let Some(object) = objects.last_mut() {
                            object.triangles.push((corners, material.clone()));
                        }
                    }
                    "volume" => material = None,
                    "instance" => instances.extend(instance.take()),
                    _ => {}
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }
    assemble(&objects, &instances, scale)
}

/// Keeps the number of a field of a vertex, triangle or instance.
fn store(
    name: &str,
    text: &str,
    vertex: &mut [Option<f64>; 3],
    triangle: &mut [Option<u32>; 3],
    instance: Option<&mut Instance>,
) -> Result<(), Diagnostic> {
    let number = || {
        let value: f64 = text.parse().map_err(|_| {
            Diagnostic::error(
                "model.invalid_vertex",
                format!("\"{text}\" in <{name}> is not a number"),
            )
            .with("element", name)
        })?;
        if value.is_finite() {
            Ok(value)
        } else {
            Err(Diagnostic::error(
                "model.non_finite",
                "a coordinate is not finite",
            ))
        }
    };
    match name {
        "x" | "y" | "z" => vertex[(name.as_bytes()[0] - b'x') as usize] = Some(number()?),
        "v1" | "v2" | "v3" => {
            triangle[(name.as_bytes()[1] - b'1') as usize] = Some(text.parse().map_err(|_| {
                Diagnostic::error(
                    "model.invalid_index",
                    format!("\"{text}\" in <{name}> is not a vertex number"),
                )
            })?);
        }
        _ => {
            if let Some(instance) = instance {
                let axis = (name.as_bytes()[name.len() - 1] - b'x') as usize;
                match name.starts_with("delta") {
                    true => instance.delta[axis] = number()?,
                    false => instance.turn[axis] = number()?,
                }
            }
        }
    }
    Ok(())
}

/// The objects as one mesh: placed by the instances of the
/// constellations, or as they are without any.
fn assemble(objects: &[Object], instances: &[Instance], scale: f64) -> Result<Mesh, Diagnostic> {
    let identity = Instance {
        object: String::new(),
        delta: [0.0; 3],
        turn: [0.0; 3],
    };
    let placed: Vec<(&Object, &Instance)> = if instances.is_empty() {
        objects.iter().map(|object| (object, &identity)).collect()
    } else {
        (instances.iter())
            .map(|instance| {
                let object = (objects.iter())
                    .find(|object| object.id == instance.object)
                    .ok_or_else(|| {
                        Diagnostic::error(
                            "model.unknown_object",
                            format!(
                                "an instance names object {} that does not exist",
                                instance.object
                            ),
                        )
                        .with("object", &instance.object)
                    })?;
                Ok((object, instance))
            })
            .collect::<Result<_, Diagnostic>>()?
    };
    let mut materials: Vec<Option<String>> = Vec::new();
    for (object, _) in &placed {
        for (_, material) in &object.triangles {
            if !materials.contains(material) {
                materials.push(material.clone());
            }
        }
    }
    let mut mesh = Mesh::default();
    for (object, instance) in placed {
        let first = mesh.vertices.len() as u32;
        let [sx, sy, sz] = instance.turn.map(|d| d.to_radians().sin());
        let [cx, cy, cz] = instance.turn.map(|d| d.to_radians().cos());
        for &[x, y, z] in &object.vertices {
            // Turned about x, then y, then z, then moved.
            let (y, z) = (y * cx - z * sx, y * sx + z * cx);
            let (x, z) = (x * cy + z * sy, -x * sy + z * cy);
            let (x, y) = (x * cz - y * sz, x * sz + y * cz);
            let d = instance.delta.map(|d| d * scale);
            mesh.vertices.push([x + d[0], y + d[1], z + d[2]]);
        }
        let count = object.vertices.len() as u32;
        for (corners, material) in &object.triangles {
            if corners.iter().any(|&c| c >= count) {
                return Err(Diagnostic::error(
                    "model.invalid_index",
                    format!(
                        "a triangle of object {} names a vertex it does not have",
                        object.id
                    ),
                )
                .with("object", &object.id));
            }
            mesh.triangles.push(corners.map(|c| first + c));
            if materials.len() > 1 {
                let extruder = materials.iter().position(|m| m == material).unwrap_or(0);
                mesh.extruders.push(extruder as u32);
            }
        }
    }
    if mesh.triangles.is_empty() {
        return Err(Diagnostic::error(
            "model.no_triangles",
            "the AMF file has no triangles",
        ));
    }
    Ok(mesh)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use std::io::Write;

    use super::*;

    /// A unit cube in AMF, its lower and upper halves of different
    /// materials.
    fn cube(unit: &str, constellation: &str) -> String {
        let mut text = format!(
            "<?xml version=\"1.0\"?>\n<amf unit=\"{unit}\">\n<object id=\"7\"><mesh><vertices>\n"
        );
        let mesh = Mesh::cuboid(1.0, 1.0, 1.0);
        for v in &mesh.vertices {
            text.push_str(&format!(
                "<vertex><coordinates><x>{}</x><y>{}</y><z>{}</z></coordinates></vertex>\n",
                v[0], v[1], v[2]
            ));
        }
        text.push_str("</vertices>\n");
        for (half, material) in mesh.triangles.chunks(6).zip(["1", "2"]) {
            text.push_str(&format!("<volume materialid=\"{material}\">\n"));
            for t in half {
                text.push_str(&format!(
                    "<triangle><v1>{}</v1><v2>{}</v2><v3>{}</v3></triangle>\n",
                    t[0], t[1], t[2]
                ));
            }
            text.push_str("</volume>\n");
        }
        text.push_str("</mesh></object>\n");
        text.push_str(constellation);
        text.push_str("</amf>\n");
        text
    }

    #[test]
    fn units_materials_and_constellations() {
        let text = cube("inch", "");
        assert!(looks_like_amf(text.as_bytes()));
        let mesh = parse_amf(text.as_bytes()).unwrap();
        assert_eq!(mesh.open_edge_count(), 0);
        assert!((mesh.volume() - 25.4f64.powi(3)).abs() < 1e-6);
        assert!(mesh.extruders.contains(&0) && mesh.extruders.contains(&1));
        // Two instances, one moved and turned a quarter about z.
        let placed = cube(
            "millimeter",
            "<constellation id=\"1\"><instance objectid=\"7\"/><instance objectid=\"7\"><deltax>5</deltax><rz>90</rz></instance></constellation>",
        );
        let mesh = parse_amf(placed.as_bytes()).unwrap();
        assert_eq!(mesh.triangles.len(), 24);
        assert!((mesh.volume() - 2.0).abs() < 1e-9);
        let (low, high) = mesh.bounds().unwrap();
        assert!(
            (low[0]).abs() < 1e-9 && (high[0] - 5.0).abs() < 1e-9,
            "{low:?} {high:?}"
        );
        // Zipped.
        let mut zipped = Vec::new();
        {
            let mut writer = zip::ZipWriter::new(Cursor::new(&mut zipped));
            writer
                .start_file("cube.amf", zip::write::SimpleFileOptions::default())
                .unwrap();
            writer.write_all(text.as_bytes()).unwrap();
            writer.finish().unwrap();
        }
        assert!(zipped_amf(&zipped).is_some());
        assert_eq!(
            parse_amf(&zipped).unwrap(),
            parse_amf(text.as_bytes()).unwrap()
        );
    }

    #[test]
    fn broken_files_give_model_codes() {
        let cases = [
            (cube("parsec", ""), "model.unsupported_unit"),
            (
                cube("millimeter", "").replace("<v3>1</v3>", "<v3>99</v3>"),
                "model.invalid_index",
            ),
            (
                cube("millimeter", "").replacen("<x>0</x>", "<x>abc</x>", 1),
                "model.invalid_vertex",
            ),
            (
                cube(
                    "millimeter",
                    "<constellation><instance objectid=\"3\"/></constellation>",
                ),
                "model.unknown_object",
            ),
            ("<amf></amf>".to_string(), "model.no_triangles"),
            ("<amf><object></amf>".to_string(), "model.xml"),
        ];
        for (text, code) in cases {
            assert_eq!(parse_amf(text.as_bytes()).unwrap_err().code, code, "{text}");
        }
        let original = cube("millimeter", "");
        let mut state = 11;
        for _ in 0..300 {
            if let Ok(mesh) = parse_amf(&crate::mutate(original.as_bytes(), &mut state)) {
                let count = mesh.vertices.len() as u32;
                assert!(mesh.triangles.iter().flatten().all(|&v| v < count));
                assert!(mesh.vertices.iter().flatten().all(|c| c.is_finite()));
            }
        }
    }
}
