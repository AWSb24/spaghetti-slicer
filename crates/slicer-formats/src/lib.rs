//! Reading and writing model and project formats: STL and 3MF read and
//! written, OBJ, AMF and SVG read.

pub mod amf;
pub mod bambu;
mod jpeg;
pub mod obj;
mod paint_split;
pub mod project;
pub mod project_settings;
pub mod stl;
pub mod svg;
pub mod threemf;

pub use amf::parse_amf;
pub use obj::{looks_like_obj, parse_obj};
pub use svg::{SVG_HEIGHT, parse_svg, parse_svg_with_height};

pub use bambu::{
    Filament, LayerFilaments, Machine, PLATE_THUMBNAIL_SIZE, PLATE_THUMBNAIL_SMALL_SIZE, PrintInfo,
    Slot, layer_filament_ranges, write_gcode_3mf,
};
pub use project::{
    MAX_FILE_BYTES, ProjectItem, ProjectObject, ProjectPackage, read_file, read_part, read_project,
    write_project,
};
pub use project_settings::{
    LayerGcode, ModifierSettings, ObjectSettings, PlateInfo, ProjectSettings, RangeSettings,
    read_layer_profiles, read_object_names, read_plates, read_project_settings,
};
pub use stl::{StlError, parse_stl, write_stl_binary};
pub use threemf::{
    PlateObject, SupportPart, ThreeMfError, has_modifier_extruders, has_negative_parts,
    looks_like_3mf, parse_3mf, parse_3mf_plate, parse_3mf_plate_objects, parse_3mf_plate_parts,
    parse_3mf_plate_parts_with_filaments, parse_3mf_plate_with_filaments, write_3mf,
    write_binary_package, write_package,
};

use slicer_core::{Diagnose, Diagnostic, Diagnostics, Mesh};

/// Parses a model file, picking the reader by the file's content: 3MF, AMF
/// (plain or zipped), SVG (extruded [`SVG_HEIGHT`] high), OBJ or STL. A
/// STEP file is refused with `model.unsupported_format`. `plate` selects
/// one build plate of a project file with several plates.
pub fn parse_model(
    bytes: &[u8],
    plate: Option<u32>,
    warnings: &mut Diagnostics,
) -> Result<Mesh, Diagnostic> {
    parse_model_with_filaments(bytes, plate, &[], warnings)
}

/// Like [`parse_model`], matching the colours of the triangles of a 3MF
/// file with the filament colours `filaments` (see
/// [`parse_3mf_plate_with_filaments`]).
pub fn parse_model_with_filaments(
    bytes: &[u8],
    plate: Option<u32>,
    filaments: &[[u8; 3]],
    warnings: &mut Diagnostics,
) -> Result<Mesh, Diagnostic> {
    if looks_like_3mf(bytes) && amf::zipped_amf(bytes).is_none() {
        return parse_3mf_plate_with_filaments(bytes, plate, filaments, warnings)
            .map_err(|e| e.diagnostic());
    }
    // Other files are one plate.
    if let Some(plate) = plate.filter(|&plate| plate != 1) {
        let available = Vec::new();
        return Err(ThreeMfError::UnknownPlate { plate, available }.diagnostic());
    }
    let head = &bytes[..bytes.len().min(64)];
    if String::from_utf8_lossy(head)
        .trim_start()
        .starts_with("ISO-10303-21")
    {
        return Err(Diagnostic::error(
            "model.unsupported_format",
            "STEP files cannot be read; export the model as STL, 3MF or OBJ from the CAD program",
        )
        .with("format", "STEP"));
    }
    if looks_like_3mf(bytes) || amf::looks_like_amf(bytes) {
        return parse_amf(bytes);
    }
    if svg::looks_like_svg(bytes) {
        return parse_svg(bytes, warnings);
    }
    if looks_like_obj(bytes) {
        return parse_obj(bytes);
    }
    parse_stl(bytes).map_err(|e| e.diagnostic())
}

/// The name of the root element of an XML document, if `bytes` start
/// like one (after a byte order mark, the declaration, comments and a
/// document type).
pub(crate) fn xml_root(bytes: &[u8]) -> Option<String> {
    let head = String::from_utf8_lossy(&bytes[..bytes.len().min(16 << 10)]);
    let mut rest = head.trim_start_matches('\u{feff}').trim_start();
    while let Some(tail) = rest.strip_prefix('<') {
        if let Some(inner) = tail.strip_prefix("!--") {
            rest = inner.split_once("-->")?.1.trim_start();
        } else if tail.starts_with('?') || tail.starts_with('!') {
            rest = tail.split_once('>')?.1.trim_start();
        } else {
            let name: String = tail
                .chars()
                .take_while(|c| c.is_alphanumeric() || matches!(c, ':' | '_' | '-'))
                .collect();
            let local = name.rsplit(':').next().unwrap_or_default();
            return Some(local.to_string());
        }
    }
    None
}

/// Damages a file in a random but reproducible way, for tests that feed
/// broken input to the readers.
// ponytail: blind mutation, no coverage feedback. It finds shallow crashes
// only; a real fuzzer (cargo-fuzz) is the next step if those matter.
#[cfg(test)]
pub(crate) fn mutate(original: &[u8], state: &mut u64) -> Vec<u8> {
    const TOKENS: [&[u8]; 10] = [
        b"-1",
        b"4294967295",
        b"1e308",
        b"nan",
        b"inf",
        b"\"",
        b"<",
        b"0",
        b" ",
        b"\xff\xff\xff\xff",
    ];
    let mut next = |below: usize| {
        // xorshift64
        *state ^= *state << 13;
        *state ^= *state >> 7;
        *state ^= *state << 17;
        (*state % below.max(1) as u64) as usize
    };
    let mut bytes = original.to_vec();
    for _ in 0..=next(3) {
        if bytes.is_empty() {
            break;
        }
        let at = next(bytes.len());
        let end = (at + 1 + next(40)).min(bytes.len());
        match next(5) {
            0 => bytes[at] = next(256) as u8,
            1 => drop(bytes.drain(at..end)),
            2 => {
                let copy = bytes[at..end].to_vec();
                bytes.splice(at..at, copy);
            }
            3 => bytes.truncate(at),
            _ => {
                let token = TOKENS[next(TOKENS.len())];
                bytes.splice(at..end.min(at + token.len()), token.iter().copied());
            }
        }
    }
    bytes
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn every_format_goes_to_its_reader() {
        let read = |bytes: &[u8]| parse_model(bytes, None, &mut Diagnostics::new());
        let cube = Mesh::cuboid(10.0, 10.0, 10.0);
        let volume = |mesh: Mesh| (mesh.volume() * 1e6).round() / 1e6;
        assert_eq!(volume(read(&write_stl_binary(&cube)).unwrap()), 1000.0);
        let mut obj = String::from("# exported\n");
        for v in &cube.vertices {
            obj.push_str(&format!("v {} {} {}\n", v[0], v[1], v[2]));
        }
        for t in &cube.triangles {
            obj.push_str(&format!("f {} {} {}\n", t[0] + 1, t[1] + 1, t[2] + 1));
        }
        assert_eq!(volume(read(obj.as_bytes()).unwrap()), 1000.0);
        let amf = "<?xml version=\"1.0\"?>\n<!-- written by hand -->\n<amf unit=\"millimeter\"><object id=\"0\"><mesh><vertices><vertex><coordinates><x>0</x><y>0</y><z>0</z></coordinates></vertex><vertex><coordinates><x>1</x><y>0</y><z>0</z></coordinates></vertex><vertex><coordinates><x>0</x><y>1</y><z>0</z></coordinates></vertex><vertex><coordinates><x>0</x><y>0</y><z>1</z></coordinates></vertex></vertices><volume><triangle><v1>0</v1><v2>2</v2><v3>1</v3></triangle><triangle><v1>0</v1><v2>1</v2><v3>3</v3></triangle><triangle><v1>1</v1><v2>2</v2><v3>3</v3></triangle><triangle><v1>0</v1><v2>3</v2><v3>2</v3></triangle></volume></mesh></object></amf>";
        assert_eq!(volume(read(amf.as_bytes()).unwrap()), 0.166667);
        let svg = "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"10mm\" height=\"5mm\" viewBox=\"0 0 10 5\"><rect width=\"10\" height=\"5\"/></svg>";
        assert_eq!(volume(read(svg.as_bytes()).unwrap()), 50.0 * SVG_HEIGHT);
        let step = read(b"ISO-10303-21;\nHEADER;\nENDSEC;\n").unwrap_err();
        assert_eq!(step.code, "model.unsupported_format");
        // What no reader knows is left to the STL reader.
        let unknown = read(svg.as_bytes().split_at(4).1).unwrap_err();
        assert!(unknown.code.starts_with("model."));
        let plate = parse_model(obj.as_bytes(), Some(2), &mut Diagnostics::new());
        assert_eq!(plate.unwrap_err().code, "model.unknown_plate");
    }
}
