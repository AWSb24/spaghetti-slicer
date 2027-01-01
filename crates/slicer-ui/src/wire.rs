//! A slice request, its outcome and an opened file as bytes, for the Web
//! Workers.
//!
//! The browser build slices and reads models in workers so that the page
//! keeps reacting (see `worker.rs`); requests and outcomes cross over as
//! byte arrays, which the browser hands over without copying. Page and worker always come from
//! the same build, so the format needs no versions: little-endian numbers,
//! lengths as `u64` before their items, texts as UTF-8 bytes. The settings
//! travel as TOML, which gives every number back exactly.
//!
//! Every struct is taken apart completely when written, so a new field
//! fails to compile here until it is written and read as well.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};

use slicer_core::{Diagnose, Diagnostic, Diagnostics, Mesh, SeamPaint, Severity};
use slicer_fdm::{
    Layer, LayerProfile, ObjectRange, Path, PathKind, Step, SupportVolumeKind, Toolpaths,
};
use slicer_gcode::{
    ExtruderStats, GcodeMap, ObjectUsage, Output, PathPreview, PathRecord, Stats, Usage,
};
use slicer_profiles::Settings;

use crate::job::{SliceRequest, SliceResult};
use crate::plate::{
    HeightRange, Item, MeshTransform, Model, Part, Placement, Plate, PlateOwnSettings, Volume,
    VolumeKind,
};
use crate::project::{Opened, Project, ProjectInfo, ProjectSettings};
use crate::settings::{CommonSettings, SettingsFile};

/// The bytes do not hold what they should.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Malformed;

/// The error for bytes that cannot be read back.
fn malformed() -> Diagnostic {
    Diagnostic::error(
        "ui.slice_failed",
        "the slice could not be passed between the page and its worker",
    )
}

/// Writes what [`open_file`](crate::project::open_file) returned as bytes
/// for [`decode_opened`].
pub fn encode_opened(outcome: &Result<(Opened, Diagnostics), Diagnostic>) -> Vec<u8> {
    let mut out = Writer::default();
    out.bool(outcome.is_ok());
    match outcome {
        Ok((opened, warnings)) => {
            match opened {
                Opened::Model(model) => {
                    out.bool(false);
                    write_model(&mut out, model);
                }
                Opened::Project {
                    project,
                    own,
                    printer,
                } => {
                    out.bool(true);
                    write_project(&mut out, project);
                    out.bool(*own);
                    out.option(printer.as_deref(), Writer::text);
                }
            }
            out.len(warnings.as_slice().len());
            for warning in warnings.as_slice() {
                write_diagnostic(&mut out, warning);
            }
        }
        Err(error) => write_diagnostic(&mut out, error),
    }
    out.0
}

/// Reads a file written by [`encode_opened`]; an error written there comes
/// back as the error.
pub fn decode_opened(bytes: &[u8]) -> Result<(Opened, Diagnostics), Diagnostic> {
    read_opened(&mut Reader(bytes)).unwrap_or_else(|_| {
        Err(Diagnostic::error(
            "ui.load_failed",
            "the file could not be passed between the page and its worker",
        ))
    })
}

fn read_opened(input: &mut Reader) -> Result<Result<(Opened, Diagnostics), Diagnostic>, Malformed> {
    if !input.bool()? {
        let error = read_diagnostic(input)?;
        input.end()?;
        return Ok(Err(error));
    }
    let opened = if input.bool()? {
        Opened::Project {
            project: read_project(input)?,
            own: input.bool()?,
            printer: input.option(Reader::text)?,
        }
    } else {
        Opened::Model(read_model(input)?)
    };
    let mut warnings = Diagnostics::new();
    for warning in input.list(read_diagnostic)? {
        warnings.push(warning);
    }
    input.end()?;
    Ok(Ok((opened, warnings)))
}

fn write_model(out: &mut Writer, model: &Model) {
    let Model {
        name,
        mesh,
        hull,
        size,
        volume,
    } = model;
    out.text(name);
    write_mesh(out, mesh);
    out.len(hull.len());
    for point in hull {
        out.f64s(point);
    }
    out.f64s(size);
    out.f64(*volume);
}

fn read_model(input: &mut Reader) -> Result<Model, Malformed> {
    Ok(Model {
        name: input.text()?,
        mesh: read_mesh(input)?,
        hull: input.list(Reader::f64s)?,
        size: input.f64s()?,
        volume: input.f64()?,
    })
}

fn write_texts(out: &mut Writer, map: &BTreeMap<String, String>) {
    out.len(map.len());
    for (key, value) in map {
        out.text(key);
        out.text(value);
    }
}

fn read_texts(input: &mut Reader) -> Result<BTreeMap<String, String>, Malformed> {
    Ok(read_values(input)?.into_iter().collect())
}

fn write_project(out: &mut Writer, project: &Project) {
    let Project {
        plates,
        settings,
        info,
    } = project;
    // Copies share their model, here as well as on the other side.
    let mut models: Vec<&Arc<Model>> = Vec::new();
    for item in plates.iter().flat_map(|plate| &plate.items) {
        if !models.iter().any(|known| Arc::ptr_eq(known, &item.model)) {
            models.push(&item.model);
        }
    }
    out.len(models.len());
    for model in &models {
        write_model(out, model);
    }
    out.len(plates.len());
    for plate in plates {
        let Plate {
            items,
            selected,
            multi,
            serial,
            name,
            settings,
        } = plate;
        out.len(items.len());
        for item in items {
            let model = models.iter().position(|m| Arc::ptr_eq(m, &item.model));
            out.len(model.unwrap_or_default());
            write_item(out, item);
        }
        out.option(*selected, Writer::len);
        out.len(multi.len());
        multi.iter().for_each(|&index| out.len(index));
        out.0.extend_from_slice(&serial.to_le_bytes());
        out.text(name);
        write_texts(out, settings);
    }
    let ProjectSettings {
        files,
        common:
            CommonSettings {
                layer_height,
                infill_density,
                wall_loops,
                supports,
            },
        edits,
        overrides,
    } = settings;
    out.len(files.len());
    for (path, SettingsFile { name, text }) in files {
        // Paths come from texts: the project file or a `builtin:` name.
        out.text(&path.to_string_lossy());
        out.text(name);
        out.text(text);
    }
    out.f64(*layer_height);
    out.f64(*infill_density);
    out.u32(*wall_loops);
    out.bool(*supports);
    write_texts(out, edits);
    out.text(overrides);
    let ProjectInfo {
        title,
        designer,
        license,
        description,
    } = info;
    for text in [title, designer, license, description] {
        out.text(text);
    }
}

fn read_project(input: &mut Reader) -> Result<Project, Malformed> {
    let models = input.list(|input| read_model(input).map(Arc::new))?;
    let plates = input.list(|input| {
        Ok(Plate {
            items: input.list(|input| {
                let model = models.get(input.len()?).ok_or(Malformed)?;
                read_item(input, Arc::clone(model))
            })?,
            selected: input.option(Reader::len)?,
            multi: input.list(Reader::len)?,
            serial: u64::from_le_bytes(input.take()?),
            name: input.text()?,
            settings: read_texts(input)?,
        })
    })?;
    let settings = ProjectSettings {
        files: input.list(|input| {
            let path = PathBuf::from(input.text()?);
            let (name, text) = (input.text()?, input.text()?);
            Ok((path, SettingsFile { name, text }))
        })?,
        common: CommonSettings {
            layer_height: input.f64()?,
            infill_density: input.f64()?,
            wall_loops: input.u32()?,
            supports: input.bool()?,
        },
        edits: read_texts(input)?,
        overrides: input.text()?,
    };
    let info = ProjectInfo {
        title: input.text()?,
        designer: input.text()?,
        license: input.text()?,
        description: input.text()?,
    };
    Ok(Project {
        plates,
        settings,
        info,
    })
}

/// Writes everything of `item` but its model.
fn write_item(out: &mut Writer, item: &Item) {
    let Item {
        model: _,
        placement:
            Placement {
                center,
                rotation_deg,
                scale,
            },
        overrides,
        extruder,
        parts,
        volumes,
        ranges,
        layer_profile,
    } = item;
    out.f64s(center);
    out.f64(*rotation_deg);
    out.f64(*scale);
    write_texts(out, overrides);
    out.option(*extruder, Writer::u32);
    out.len(parts.len());
    for part in parts {
        let Part {
            name,
            mesh,
            transform,
            extruder,
        } = part;
        out.text(name);
        write_mesh(out, mesh);
        write_transform(out, transform);
        out.option(*extruder, Writer::u32);
    }
    out.len(volumes.len());
    for volume in volumes {
        let Volume {
            name,
            kind,
            mesh,
            transform,
            values,
        } = volume;
        out.text(name);
        out.u8(match kind {
            VolumeKind::Modifier => 0,
            VolumeKind::Negative => 1,
            VolumeKind::SupportBlocker => 2,
            VolumeKind::SupportEnforcer => 3,
        });
        write_mesh(out, mesh);
        write_transform(out, transform);
        write_values(out, values);
    }
    write_ranges(out, ranges);
    out.option(layer_profile.as_ref(), |out, LayerProfile { points }| {
        out.len(points.len());
        points
            .iter()
            .for_each(|&(z, height)| out.f64s(&[z, height]));
    });
}

fn read_item(input: &mut Reader, model: Arc<Model>) -> Result<Item, Malformed> {
    Ok(Item {
        model,
        placement: Placement {
            center: input.f64s()?,
            rotation_deg: input.f64()?,
            scale: input.f64()?,
        },
        overrides: read_texts(input)?,
        extruder: input.option(Reader::u32)?,
        parts: input.list(|input| {
            Ok(Part {
                name: input.text()?,
                mesh: Arc::new(read_mesh(input)?),
                transform: read_transform(input)?,
                extruder: input.option(Reader::u32)?,
            })
        })?,
        volumes: input.list(|input| {
            Ok(Volume {
                name: input.text()?,
                kind: match input.u8()? {
                    0 => VolumeKind::Modifier,
                    1 => VolumeKind::Negative,
                    2 => VolumeKind::SupportBlocker,
                    3 => VolumeKind::SupportEnforcer,
                    _ => return Err(Malformed),
                },
                mesh: read_mesh(input)?,
                transform: read_transform(input)?,
                values: read_values(input)?,
            })
        })?,
        ranges: read_ranges(input)?,
        layer_profile: input.option(|input| {
            let points = input.list(Reader::f64s::<2>)?;
            Ok(LayerProfile {
                points: points.into_iter().map(|[z, height]| (z, height)).collect(),
            })
        })?,
    })
}

fn write_transform(out: &mut Writer, transform: &MeshTransform) {
    let MeshTransform {
        offset,
        rotation_deg,
        scale,
    } = transform;
    out.f64s(offset);
    out.f64s(rotation_deg);
    out.f64(*scale);
}

fn read_transform(input: &mut Reader) -> Result<MeshTransform, Malformed> {
    Ok(MeshTransform {
        offset: input.f64s()?,
        rotation_deg: input.f64s()?,
        scale: input.f64()?,
    })
}

/// Writes `request` as bytes for [`decode_request`].
pub fn encode_request(request: &SliceRequest) -> Vec<u8> {
    let SliceRequest {
        objects,
        settings,
        own,
        keep_text,
    } = request;
    let mut out = Writer::default();
    out.text(&settings.to_toml());
    out.len(objects.len());
    for mesh in objects {
        write_mesh(&mut out, mesh);
    }
    write_own(&mut out, own);
    out.bool(*keep_text);
    out.0
}

/// Reads a request written by [`encode_request`].
pub fn decode_request(bytes: &[u8]) -> Result<SliceRequest, Diagnostic> {
    let mut input = Reader(bytes);
    let text = input.text().map_err(|_| malformed())?;
    // `to_toml` gives an empty text only if it failed; the defaults would
    // then be sliced silently.
    if text.is_empty() {
        return Err(malformed());
    }
    let settings = Settings::from_toml(&text).map_err(|e| e.diagnostic())?;
    let objects = input.list(read_mesh).map_err(|_| malformed())?;
    let own = read_own(&mut input).map_err(|_| malformed())?;
    let keep_text = input.bool().map_err(|_| malformed())?;
    input.end().map_err(|_| malformed())?;
    Ok(SliceRequest {
        objects,
        settings,
        own,
        keep_text,
    })
}

/// Writes the outcome of a slice as bytes for [`decode_outcome`].
pub fn encode_outcome(outcome: &Result<SliceResult, Diagnostic>) -> Vec<u8> {
    let mut out = Writer::default();
    match outcome {
        Ok(result) => {
            let SliceResult {
                toolpaths,
                output,
                map,
                warnings,
            } = result;
            out.u8(0);
            write_toolpaths(&mut out, toolpaths);
            let Output { gcode, stats } = output;
            out.text(gcode);
            write_stats(&mut out, stats);
            out.bool(map.is_some());
            if let Some(map) = map {
                write_map(&mut out, map);
            }
            out.len(warnings.len());
            for warning in warnings {
                write_diagnostic(&mut out, warning);
            }
        }
        Err(error) => {
            out.u8(1);
            write_diagnostic(&mut out, error);
        }
    }
    out.0
}

/// Reads an outcome written by [`encode_outcome`]. Bytes that cannot be
/// read give the `ui.slice_failed` error.
pub fn decode_outcome(bytes: &[u8]) -> Result<SliceResult, Diagnostic> {
    let mut input = Reader(bytes);
    let outcome = read_outcome(&mut input).and_then(|outcome| input.end().map(|()| outcome));
    outcome.unwrap_or_else(|_| Err(malformed()))
}

fn read_outcome(input: &mut Reader) -> Result<Result<SliceResult, Diagnostic>, Malformed> {
    if input.u8()? != 0 {
        return Ok(Err(read_diagnostic(input)?));
    }
    let toolpaths = read_toolpaths(input)?;
    let gcode = input.text()?;
    let stats = read_stats(input)?;
    let map = if input.bool()? {
        Some(read_map(input)?)
    } else {
        None
    };
    let warnings = input.list(read_diagnostic)?;
    Ok(Ok(SliceResult {
        toolpaths,
        output: Output { gcode, stats },
        map,
        warnings,
    }))
}

fn write_map(out: &mut Writer, map: &GcodeMap) {
    let GcodeMap { paths } = map;
    out.len(paths.len());
    for record in paths {
        let PathRecord {
            layer,
            path,
            first_line,
            last_line,
            preview,
        } = record;
        let PathPreview {
            speed_mm_s,
            flow_mm3_s,
            temperature_c,
            fan_percent,
            acceleration_mm_s2,
            extruder,
        } = preview;
        out.len(*layer);
        out.len(*path);
        out.len(*first_line);
        out.len(*last_line);
        out.f64(*speed_mm_s);
        out.f64(*flow_mm3_s);
        out.f64(*temperature_c);
        out.f64(*fan_percent);
        out.bool(acceleration_mm_s2.is_some());
        out.f64(acceleration_mm_s2.unwrap_or(0.0));
        out.u32(*extruder);
    }
}

fn read_map(input: &mut Reader) -> Result<GcodeMap, Malformed> {
    let paths = input.list(|input| {
        let layer = input.len()?;
        let path = input.len()?;
        let first_line = input.len()?;
        let last_line = input.len()?;
        let speed_mm_s = input.f64()?;
        let flow_mm3_s = input.f64()?;
        let temperature_c = input.f64()?;
        let fan_percent = input.f64()?;
        let has_acceleration = input.bool()?;
        let acceleration = input.f64()?;
        let extruder = input.u32()?;
        Ok(PathRecord {
            layer,
            path,
            first_line,
            last_line,
            preview: PathPreview {
                speed_mm_s,
                flow_mm3_s,
                temperature_c,
                fan_percent,
                acceleration_mm_s2: has_acceleration.then_some(acceleration),
                extruder,
            },
        })
    })?;
    Ok(GcodeMap { paths })
}

/// The number that stands for `step` in progress messages.
pub fn step_code(step: Step) -> u8 {
    match step {
        Step::Preparing => 0,
        Step::Cutting => 1,
        Step::Geometry => 2,
        Step::Ordering => 3,
        Step::Gcode => 4,
        Step::Done => 5,
    }
}

/// The step for a number from [`step_code`].
pub fn step_from_code(code: u8) -> Option<Step> {
    [
        Step::Preparing,
        Step::Cutting,
        Step::Geometry,
        Step::Ordering,
        Step::Gcode,
        Step::Done,
    ]
    .into_iter()
    .find(|step| step_code(*step) == code)
}

/// Every path kind, for reading them back.
const KINDS: [PathKind; 16] = [
    PathKind::Skirt,
    PathKind::Brim,
    PathKind::Support,
    PathKind::OuterWall,
    PathKind::InnerWall,
    PathKind::GapFill,
    PathKind::SolidInfill,
    PathKind::Bridge,
    PathKind::SparseInfill,
    PathKind::PrimeTower,
    PathKind::Ironing,
    PathKind::OverhangWall,
    PathKind::OverhangWallFull,
    PathKind::SupportInterface,
    PathKind::TopSurface,
    PathKind::BottomSurface,
];

fn kind_code(kind: PathKind) -> u8 {
    // A new kind must be added here and to `KINDS`.
    match kind {
        PathKind::Skirt => 0,
        PathKind::Brim => 1,
        PathKind::Support => 2,
        PathKind::OuterWall => 3,
        PathKind::InnerWall => 4,
        PathKind::GapFill => 5,
        PathKind::SolidInfill => 6,
        PathKind::Bridge => 7,
        PathKind::SparseInfill => 8,
        PathKind::PrimeTower => 9,
        PathKind::Ironing => 10,
        PathKind::OverhangWall => 11,
        PathKind::OverhangWallFull => 12,
        PathKind::SupportInterface => 13,
        PathKind::TopSurface => 14,
        PathKind::BottomSurface => 15,
    }
}

fn kind_from_code(code: u8) -> Result<PathKind, Malformed> {
    KINDS
        .into_iter()
        .find(|kind| kind_code(*kind) == code)
        .ok_or(Malformed)
}

/// Stands for "no kind" in the times of the statistics.
const NO_KIND: u8 = u8::MAX;

fn write_values(out: &mut Writer, values: &[(String, String)]) {
    out.len(values.len());
    for (key, value) in values {
        out.text(key);
        out.text(value);
    }
}

fn read_values(input: &mut Reader) -> Result<Vec<(String, String)>, Malformed> {
    input.list(|input| Ok((input.text()?, input.text()?)))
}

fn write_settings_list(out: &mut Writer, list: &[Option<Settings>]) {
    out.len(list.len());
    for own in list {
        match own {
            Some(own) => {
                out.u8(1);
                out.text(&own.to_toml());
            }
            None => out.u8(0),
        }
    }
}

fn read_settings_list(input: &mut Reader) -> Result<Vec<Option<Settings>>, Malformed> {
    input.list(|input| match input.u8()? {
        0 => Ok(None),
        _ => {
            let text = input.text()?;
            Settings::from_toml(&text).map(Some).map_err(|_| Malformed)
        }
    })
}

fn write_ranges(out: &mut Writer, ranges: &[HeightRange]) {
    out.len(ranges.len());
    for HeightRange { from, to, values } in ranges {
        out.f64(*from);
        out.f64(*to);
        write_values(out, values);
    }
}

fn read_ranges(input: &mut Reader) -> Result<Vec<HeightRange>, Malformed> {
    input.list(|input| {
        Ok(HeightRange {
            from: input.f64()?,
            to: input.f64()?,
            values: read_values(input)?,
        })
    })
}

/// Writes the settings, ranges and volumes of every object of a request.
fn write_own(out: &mut Writer, own: &PlateOwnSettings) {
    write_settings_list(out, &own.object_settings);
    out.len(own.ranges.len());
    for ranges in &own.ranges {
        write_ranges(out, ranges);
    }
    out.len(own.modifiers.len());
    for modifiers in &own.modifiers {
        out.len(modifiers.len());
        for modifier in modifiers {
            write_mesh(out, &modifier.mesh);
            write_values(out, &modifier.values);
        }
    }
    out.len(own.negatives.len());
    for negatives in &own.negatives {
        out.len(negatives.len());
        for mesh in negatives {
            write_mesh(out, mesh);
        }
    }
    out.len(own.support_volumes.len());
    for volumes in &own.support_volumes {
        out.len(volumes.len());
        for volume in volumes {
            out.u8(match volume.kind {
                SupportVolumeKind::Blocker => 0,
                SupportVolumeKind::Enforcer => 1,
            });
            write_mesh(out, &volume.mesh);
        }
    }
}

/// Reads what [`write_own`] wrote.
fn read_own(input: &mut Reader) -> Result<PlateOwnSettings, Malformed> {
    Ok(PlateOwnSettings {
        object_settings: read_settings_list(input)?,
        ranges: input.list(read_ranges)?,
        modifiers: input.list(|input| {
            input.list(|input| {
                Ok(slicer_fdm::Modifier {
                    mesh: read_mesh(input)?,
                    values: read_values(input)?,
                })
            })
        })?,
        negatives: input.list(|input| input.list(read_mesh))?,
        support_volumes: input.list(|input| {
            input.list(|input| {
                let kind = match input.u8()? {
                    0 => SupportVolumeKind::Blocker,
                    1 => SupportVolumeKind::Enforcer,
                    _ => return Err(Malformed),
                };
                Ok(slicer_fdm::SupportVolume {
                    kind,
                    mesh: read_mesh(input)?,
                })
            })
        })?,
    })
}

fn write_mesh(out: &mut Writer, mesh: &Mesh) {
    let Mesh {
        vertices,
        triangles,
        extruders,
        seams,
        supports,
    } = mesh;
    out.len(vertices.len());
    for vertex in vertices {
        vertex.iter().for_each(|&v| out.f64(v));
    }
    out.len(triangles.len());
    for triangle in triangles {
        triangle.iter().for_each(|&i| out.u32(i));
    }
    out.len(extruders.len());
    extruders.iter().for_each(|&e| out.u32(e));
    for paint in [seams, supports] {
        out.len(paint.len());
        for seam in paint {
            out.u8(match seam {
                SeamPaint::None => 0,
                SeamPaint::Enforce => 1,
                SeamPaint::Block => 2,
            });
        }
    }
}

fn read_paint(input: &mut Reader) -> Result<SeamPaint, Malformed> {
    match input.u8()? {
        0 => Ok(SeamPaint::None),
        1 => Ok(SeamPaint::Enforce),
        2 => Ok(SeamPaint::Block),
        _ => Err(Malformed),
    }
}

fn read_mesh(input: &mut Reader) -> Result<Mesh, Malformed> {
    Ok(Mesh {
        vertices: input.triples(f64::from_le_bytes)?,
        triangles: input.triples(u32::from_le_bytes)?,
        extruders: input.list(Reader::u32)?,
        seams: input.list(read_paint)?,
        supports: input.list(read_paint)?,
    })
}

fn write_toolpaths(out: &mut Writer, toolpaths: &Toolpaths) {
    let Toolpaths {
        layers,
        object_settings,
        range_settings,
    } = toolpaths;
    out.len(object_settings.len());
    for settings in object_settings {
        out.text(&settings.to_toml());
    }
    out.len(range_settings.len());
    for range in range_settings {
        let ObjectRange {
            object,
            from,
            to,
            settings,
        } = range;
        out.u32(*object);
        out.f64(*from);
        out.f64(*to);
        out.text(&settings.to_toml());
    }
    out.len(layers.len());
    for layer in layers {
        let Layer {
            z,
            height,
            paths,
            spiral,
        } = layer;
        out.f64(*z);
        out.f64(*height);
        out.u8(u8::from(*spiral));
        out.len(paths.len());
        for path in paths {
            write_path(out, path);
        }
    }
}

fn read_toolpaths(input: &mut Reader) -> Result<Toolpaths, Malformed> {
    let object_settings = input.list(|input| {
        let text = input.text()?;
        Settings::from_toml(&text).map_err(|_| Malformed)
    })?;
    let range_settings = input.list(|input| {
        Ok(ObjectRange {
            object: input.u32()?,
            from: input.f64()?,
            to: input.f64()?,
            settings: Settings::from_toml(&input.text()?).map_err(|_| Malformed)?,
        })
    })?;
    let layers = input.list(|input| {
        Ok(Layer {
            z: input.f64()?,
            height: input.f64()?,
            spiral: input.u8()? != 0,
            paths: input.list(read_path)?,
        })
    })?;
    Ok(Toolpaths {
        layers,
        object_settings,
        range_settings,
    })
}

fn write_path(out: &mut Writer, path: &Path) {
    let Path {
        kind,
        points,
        closed,
        travel_inside,
        extruder,
        object,
        width,
        height,
        travel,
        hanging,
        overhang,
        loop_length,
    } = path;
    out.u8(kind_code(*kind));
    out.bool(*closed);
    out.bool(*travel_inside);
    out.u32(*extruder);
    out.u32(*object);
    out.bool(width.is_some());
    out.f64(width.unwrap_or(0.0));
    out.bool(height.is_some());
    out.f64(height.unwrap_or(0.0));
    out.bool(*hanging);
    out.u8(*overhang);
    out.bool(loop_length.is_some());
    out.f64(loop_length.unwrap_or(0.0));
    for list in [points, travel] {
        out.len(list.len());
        for point in list {
            out.f64(point[0]);
            out.f64(point[1]);
        }
    }
}

fn read_path(input: &mut Reader) -> Result<Path, Malformed> {
    let kind = kind_from_code(input.u8()?)?;
    let closed = input.bool()?;
    let travel_inside = input.bool()?;
    let extruder = input.u32()?;
    let object = input.u32()?;
    let has_width = input.bool()?;
    let width = input.f64()?;
    let has_height = input.bool()?;
    let height = input.f64()?;
    let hanging = input.bool()?;
    let overhang = input.u8()?;
    let has_loop_length = input.bool()?;
    let loop_length = input.f64()?;
    let points = input.list(|input| Ok([input.f64()?, input.f64()?]))?;
    let travel = input.list(|input| Ok([input.f64()?, input.f64()?]))?;
    Ok(Path {
        kind,
        points,
        closed,
        travel_inside,
        extruder,
        object,
        width: has_width.then_some(width),
        height: has_height.then_some(height),
        travel,
        hanging,
        overhang,
        loop_length: has_loop_length.then_some(loop_length),
    })
}

fn write_stats(out: &mut Writer, stats: &Stats) {
    let Stats {
        layers,
        filament_length_mm,
        filament_volume_cm3,
        filament_weight_g,
        print_time_s,
        time_start_end_s,
        time_heating_s,
        time_toolchange_s,
        extruders,
        flush_volume_cm3,
        flush_weight_g,
        times,
        layer_filaments,
        layer_stats,
        objects,
    } = stats;
    out.len(*layers);
    for value in [
        filament_length_mm,
        filament_volume_cm3,
        filament_weight_g,
        print_time_s,
        time_start_end_s,
        time_heating_s,
        time_toolchange_s,
    ] {
        out.f64(*value);
    }
    out.len(extruders.len());
    for extruder in extruders {
        let ExtruderStats {
            extruder,
            filament_length_mm,
            filament_volume_cm3,
            filament_weight_g,
            print_time_s,
        } = extruder;
        out.u32(*extruder);
        for value in [
            filament_length_mm,
            filament_volume_cm3,
            filament_weight_g,
            print_time_s,
        ] {
            out.f64(*value);
        }
    }
    out.f64(*flush_volume_cm3);
    out.f64(*flush_weight_g);
    out.len(times.len());
    for (kind, seconds) in times {
        out.u8(kind.map_or(NO_KIND, kind_code));
        out.f64(*seconds);
    }
    out.len(layer_filaments.len());
    for run in layer_filaments {
        out.len(run.filaments.len());
        for &filament in &run.filaments {
            out.u32(filament);
        }
        out.len(run.first);
        out.len(run.last);
    }
    let usage = |out: &mut Writer, usage: &Usage| {
        out.f64(usage.print_time_s);
        out.f64(usage.filament_length_mm);
        out.f64(usage.filament_weight_g);
    };
    out.len(layer_stats.len());
    for layer in layer_stats {
        usage(out, layer);
    }
    out.len(objects.len());
    for object in objects {
        out.u32(object.object.unwrap_or(u32::MAX));
        usage(out, &object.usage);
    }
}

fn read_usage(input: &mut Reader) -> Result<Usage, Malformed> {
    Ok(Usage {
        print_time_s: input.f64()?,
        filament_length_mm: input.f64()?,
        filament_weight_g: input.f64()?,
    })
}

fn read_stats(input: &mut Reader) -> Result<Stats, Malformed> {
    Ok(Stats {
        layers: input.len()?,
        filament_length_mm: input.f64()?,
        filament_volume_cm3: input.f64()?,
        filament_weight_g: input.f64()?,
        print_time_s: input.f64()?,
        time_start_end_s: input.f64()?,
        time_heating_s: input.f64()?,
        time_toolchange_s: input.f64()?,
        extruders: input.list(|input| {
            Ok(ExtruderStats {
                extruder: input.u32()?,
                filament_length_mm: input.f64()?,
                filament_volume_cm3: input.f64()?,
                filament_weight_g: input.f64()?,
                print_time_s: input.f64()?,
            })
        })?,
        flush_volume_cm3: input.f64()?,
        flush_weight_g: input.f64()?,
        times: input.list(|input| {
            let kind = match input.u8()? {
                NO_KIND => None,
                code => Some(kind_from_code(code)?),
            };
            Ok((kind, input.f64()?))
        })?,
        layer_filaments: input.list(|input| {
            Ok(slicer_formats::LayerFilaments {
                filaments: input.list(Reader::u32)?,
                first: input.len()?,
                last: input.len()?,
            })
        })?,
        layer_stats: input.list(read_usage)?,
        objects: input.list(|input| {
            Ok(ObjectUsage {
                object: Some(input.u32()?).filter(|&o| o != u32::MAX),
                usage: read_usage(input)?,
            })
        })?,
    })
}

fn write_diagnostic(out: &mut Writer, diagnostic: &Diagnostic) {
    let Diagnostic {
        severity,
        code,
        message,
        context,
    } = diagnostic;
    out.bool(*severity == Severity::Error);
    out.text(code);
    out.text(message);
    out.len(context.len());
    for (key, value) in context {
        out.text(key);
        out.text(value);
    }
}

fn read_diagnostic(input: &mut Reader) -> Result<Diagnostic, Malformed> {
    let severity = if input.bool()? {
        Severity::Error
    } else {
        Severity::Warning
    };
    let code = intern(&input.text()?);
    let message = input.text()?;
    let context = input.list(|input| Ok((intern(&input.text()?), input.text()?)))?;
    Ok(Diagnostic {
        severity,
        code,
        message,
        context: context.into_iter().collect(),
    })
}

/// Codes and context keys read back so far. They are `&'static str` in a
/// [`Diagnostic`], so each distinct text is leaked once and kept here; there
/// are only a few dozen of them.
static NAMES: Mutex<BTreeSet<&'static str>> = Mutex::new(BTreeSet::new());

/// `text` as a `&'static str`, leaking it the first time only.
fn intern(text: &str) -> &'static str {
    let mut names = NAMES.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(name) = names.get(text) {
        return name;
    }
    let name: &'static str = Box::leak(text.into());
    names.insert(name);
    name
}

/// Collects bytes.
#[derive(Default)]
struct Writer(Vec<u8>);

impl Writer {
    fn u8(&mut self, value: u8) {
        self.0.push(value);
    }

    fn bool(&mut self, value: bool) {
        self.u8(u8::from(value));
    }

    fn u32(&mut self, value: u32) {
        self.0.extend_from_slice(&value.to_le_bytes());
    }

    fn f64(&mut self, value: f64) {
        self.0.extend_from_slice(&value.to_le_bytes());
    }

    fn f64s(&mut self, values: &[f64]) {
        values.iter().for_each(|&value| self.f64(value));
    }

    /// Whether there is a value, then the value as `write` writes it.
    fn option<T>(&mut self, value: Option<T>, write: impl FnOnce(&mut Self, T)) {
        self.bool(value.is_some());
        if let Some(value) = value {
            write(self, value);
        }
    }

    fn len(&mut self, len: usize) {
        // `usize` is at most 64 bits wide on every target.
        self.0.extend_from_slice(&(len as u64).to_le_bytes());
    }

    fn text(&mut self, text: &str) {
        self.len(text.len());
        self.0.extend_from_slice(text.as_bytes());
    }
}

/// Reads bytes from the front.
struct Reader<'a>(&'a [u8]);

impl Reader<'_> {
    fn take<const N: usize>(&mut self) -> Result<[u8; N], Malformed> {
        let (head, rest) = self.0.split_first_chunk::<N>().ok_or(Malformed)?;
        self.0 = rest;
        Ok(*head)
    }

    fn u8(&mut self) -> Result<u8, Malformed> {
        Ok(self.take::<1>()?[0])
    }

    fn bool(&mut self) -> Result<bool, Malformed> {
        match self.u8()? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(Malformed),
        }
    }

    fn u32(&mut self) -> Result<u32, Malformed> {
        Ok(u32::from_le_bytes(self.take()?))
    }

    fn f64(&mut self) -> Result<f64, Malformed> {
        Ok(f64::from_le_bytes(self.take()?))
    }

    fn f64s<const N: usize>(&mut self) -> Result<[f64; N], Malformed> {
        let mut values = [0.0; N];
        for value in &mut values {
            *value = self.f64()?;
        }
        Ok(values)
    }

    fn option<T>(
        &mut self,
        read: impl FnOnce(&mut Self) -> Result<T, Malformed>,
    ) -> Result<Option<T>, Malformed> {
        if self.bool()? {
            read(self).map(Some)
        } else {
            Ok(None)
        }
    }

    fn len(&mut self) -> Result<usize, Malformed> {
        usize::try_from(u64::from_le_bytes(self.take()?)).map_err(|_| Malformed)
    }

    fn text(&mut self) -> Result<String, Malformed> {
        let len = self.len()?;
        if len > self.0.len() {
            return Err(Malformed);
        }
        let (text, rest) = self.0.split_at(len);
        self.0 = rest;
        String::from_utf8(text.to_vec()).map_err(|_| Malformed)
    }

    /// A length and that many items.
    fn list<T>(
        &mut self,
        mut item: impl FnMut(&mut Self) -> Result<T, Malformed>,
    ) -> Result<Vec<T>, Malformed> {
        let len = self.len()?;
        // Every item takes at least one byte; a wrong length must not
        // reserve memory for nothing.
        let mut items = Vec::with_capacity(len.min(self.0.len()));
        for _ in 0..len {
            items.push(item(self)?);
        }
        Ok(items)
    }

    /// A length and that many groups of three numbers of `N` bytes: what
    /// meshes mostly consist of, much faster than [`Self::list`].
    fn triples<T, const N: usize>(
        &mut self,
        number: impl Fn([u8; N]) -> T + Copy,
    ) -> Result<Vec<[T; 3]>, Malformed> {
        let size = self.len()?.checked_mul(3 * N).ok_or(Malformed)?;
        let (bytes, rest) = self.0.split_at_checked(size).ok_or(Malformed)?;
        self.0 = rest;
        let groups = bytes.as_chunks::<N>().0.as_chunks::<3>().0;
        Ok(groups.iter().map(|group| group.map(number)).collect())
    }

    /// Checks that nothing is left over.
    fn end(&self) -> Result<(), Malformed> {
        if self.0.is_empty() {
            Ok(())
        } else {
            Err(Malformed)
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use crate::job::slice;
    use slicer_fdm::Progress;
    use std::sync::atomic::AtomicBool;

    fn request() -> SliceRequest {
        let mut cube = Mesh::cuboid(10.0, 10.0, 2.0);
        cube.translate([105.0, 105.0, 0.0]);
        let mut second = Mesh::cuboid(5.0, 5.0, 3.0);
        second.translate([60.0, 60.0, 0.0]);
        second.set_extruder(2, 1);
        second.set_seam(5, SeamPaint::Block);
        second.set_seam(7, SeamPaint::Enforce);
        // 0.1 + 0.2 has no short decimal form; it must come back exactly.
        let settings = Settings {
            layer_height: 0.1 + 0.2,
            extruder_count: 2,
            ..Settings::default()
        };
        let own = Settings {
            infill_density: 100.0,
            ..settings.clone()
        };
        SliceRequest {
            objects: vec![cube, second],
            settings,
            keep_text: true,
            own: PlateOwnSettings {
                object_settings: vec![None, Some(own)],
                ranges: vec![
                    vec![slicer_fdm::HeightRange {
                        from: 0.5,
                        to: 2.0,
                        values: vec![("wall_loops".into(), "3".into())],
                    }],
                    Vec::new(),
                ],
                modifiers: vec![
                    Vec::new(),
                    vec![slicer_fdm::Modifier {
                        mesh: Mesh::cuboid(2.0, 2.0, 2.0),
                        values: vec![("infill_density".into(), "100".into())],
                    }],
                ],
                negatives: vec![Vec::new(), vec![Mesh::cuboid(1.0, 1.0, 1.0)]],
                support_volumes: vec![
                    Vec::new(),
                    vec![
                        slicer_fdm::SupportVolume::blocker(Mesh::cuboid(3.0, 3.0, 1.0)),
                        slicer_fdm::SupportVolume::enforcer(Mesh::cuboid(1.0, 1.0, 1.0)),
                    ],
                ],
            },
        }
    }

    #[test]
    fn request_round_trips() {
        let sent = request();
        assert!(sent.keep_text);
        let bytes = encode_request(&sent);
        let back = decode_request(&bytes).unwrap();
        assert_eq!(back.objects, sent.objects);
        assert_eq!(back.settings, sent.settings);
        assert_eq!(back.own, sent.own);
        assert!(back.keep_text);
        // Cut short or with bytes left over, it is rejected.
        assert!(decode_request(&bytes[..bytes.len() - 1]).is_err());
        let mut longer = bytes.clone();
        longer.push(0);
        assert!(decode_request(&longer).is_err());
        assert!(decode_request(&[]).is_err());
        // A preview without text travels too.
        let preview = SliceRequest {
            keep_text: false,
            ..request()
        };
        assert!(!decode_request(&encode_request(&preview)).unwrap().keep_text);
    }

    #[test]
    fn opened_models_round_trip() {
        let mut mesh = Mesh::cuboid(0.1 + 0.2, 10.0, 2.0);
        mesh.set_extruder(2, 1);
        mesh.set_seam(5, SeamPaint::Block);
        let model = Model::from_mesh("würfel.stl", mesh).unwrap();
        let mut warnings = Diagnostics::new();
        warnings.push(Diagnostic::warning("model.first_plate", "two plates").with("plates", 2));
        let bytes = encode_opened(&Ok((Opened::Model(model.clone()), warnings.clone())));
        let (back, notes) = decode_opened(&bytes).unwrap();
        assert!(matches!(back, Opened::Model(back) if back == model));
        assert_eq!(notes.as_slice(), warnings.as_slice());

        // Cut short anywhere, it is refused instead of panicking.
        for len in 0..bytes.len() {
            assert_eq!(
                decode_opened(&bytes[..len]).unwrap_err().code,
                "ui.load_failed"
            );
        }
        // So is a length no file could have.
        let mut wrong = bytes.clone();
        let vertices = 2 + 8 + "würfel.stl".len();
        wrong[vertices..vertices + 8].fill(0xff);
        assert!(decode_opened(&wrong).is_err());

        let error = Diagnostic::error("model.no_triangles", "nothing in it");
        let back = decode_opened(&encode_opened(&Err(error.clone())));
        assert_eq!(back.unwrap_err(), error);
    }

    #[test]
    fn opened_projects_round_trip() {
        let (mut plate, settings) = crate::project::tests::sample();
        plate.name = "first".into();
        plate.settings = BTreeMap::from([("prime_tower_x".into(), "12".into())]);
        // A copy shares its model, on both sides.
        plate.items.push(plate.items[0].clone());
        let opened = Opened::Project {
            project: Project {
                plates: vec![plate, Plate::default()],
                settings,
                info: ProjectInfo {
                    title: "Box".into(),
                    designer: "me".into(),
                    license: "CC0".into(),
                    description: "two\nlines".into(),
                },
            },
            own: false,
            printer: Some("Bambu Lab X1 Carbon 0.4 nozzle".into()),
        };
        let bytes = encode_opened(&Ok((opened.clone(), Diagnostics::new())));
        let (back, _) = decode_opened(&bytes).unwrap();
        // The text of a number names it exactly.
        assert_eq!(format!("{back:?}"), format!("{opened:?}"));
        let Opened::Project { project, .. } = back else {
            panic!("no project");
        };
        let items = &project.plates[0].items;
        let last = items.len() - 1;
        assert!(Arc::ptr_eq(&items[0].model, &items[last].model));
        assert!(!Arc::ptr_eq(&items[0].model, &items[1].model));
        for len in (0..bytes.len()).step_by(7) {
            assert!(decode_opened(&bytes[..len]).is_err());
        }
    }

    #[test]
    fn outcome_round_trips() {
        let request = request();
        let result = slice(&request, &AtomicBool::new(false), &Progress::new()).unwrap();
        assert!(result.output.stats.extruders.len() == 2);
        assert!(!result.output.stats.times.is_empty());
        let mut result = result;
        result.warnings.push(
            Diagnostic::warning("mesh.repaired", "closed 2 holes")
                .with("holes", 2)
                .with("object", "cube"),
        );
        result.toolpaths.layers[0].paths[0].width = Some(0.37);
        // The settings of height ranges travel along.
        result.toolpaths.range_settings.push(ObjectRange {
            object: 1,
            from: 0.1 + 0.2,
            to: 2.0,
            settings: Settings {
                outer_wall_speed: 15.0,
                ..Settings::default()
            },
        });
        let outcome = Ok(result.clone());
        let bytes = encode_outcome(&outcome);
        let back = decode_outcome(&bytes).unwrap();
        assert_eq!(back.toolpaths, result.toolpaths);
        assert_eq!(back.output, result.output);
        assert!(result.map.as_ref().is_some_and(|map| !map.paths.is_empty()));
        assert_eq!(back.map, result.map);
        assert_eq!(back.warnings, result.warnings);
        // A calibration takes the map away; that travels too.
        let unmapped = Ok(SliceResult {
            map: None,
            ..result.clone()
        });
        assert_eq!(
            decode_outcome(&encode_outcome(&unmapped)).unwrap().map,
            None
        );

        let error = Diagnostic::error("slicing.cancelled", "slicing was cancelled");
        let back = decode_outcome(&encode_outcome(&Err(error.clone())));
        assert_eq!(back.unwrap_err(), error);

        let error = decode_outcome(&bytes[..bytes.len() / 2]).unwrap_err();
        assert_eq!(error.code, "ui.slice_failed");
    }

    #[test]
    fn codes_are_kept_once() {
        let first = intern("model.some_new_code");
        let second = intern(&String::from("model.some_new_code"));
        assert!(std::ptr::eq(first, second));
    }

    #[test]
    fn steps_and_kinds_have_codes() {
        for code in 0..=u8::MAX {
            if let Some(step) = step_from_code(code) {
                assert_eq!(step_code(step), code);
            }
        }
        assert_eq!(step_from_code(5), Some(Step::Done));
        assert_eq!(step_from_code(6), None);
        for (index, kind) in KINDS.into_iter().enumerate() {
            assert_eq!(usize::from(kind_code(kind)), index);
            assert_eq!(kind_from_code(kind_code(kind)), Ok(kind));
        }
        assert!(kind_from_code(NO_KIND).is_err());
    }
}
