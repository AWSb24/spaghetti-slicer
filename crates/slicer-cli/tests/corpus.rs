//! Slices a corpus of generated models and checks invariants that must hold
//! for every model: no failure, the expected warnings, the expected layer
//! count, all moves on the bed, reproducible output and, for solid models,
//! an extruded volume close to the model volume.
#![allow(clippy::unwrap_used, clippy::field_reassign_with_default, missing_docs)]

use std::f64::consts::PI;

use slicer_core::primitives::{
    cone, cylinder, dome, extrude, gear_contour, regular_polygon, sphere, star_contour, torus, tube,
};
use slicer_core::{Diagnostics, Mesh};
use slicer_profiles::Settings;

struct Model {
    name: &'static str,
    mesh: Mesh,
    /// Warning codes the slicer must report, in order.
    warnings: &'static [&'static str],
    /// Allowed relative deviation of extruded volume from model volume at
    /// 100 % infill; `None` for models that cannot be filled completely.
    volume_tolerance: Option<f64>,
}

fn moved(mut mesh: Mesh, delta: [f64; 3]) -> Mesh {
    mesh.translate(delta);
    mesh
}

fn joined(parts: &[Mesh]) -> Mesh {
    let mut mesh = Mesh::default();
    for part in parts {
        mesh.merge(part);
    }
    mesh
}

fn prism(contour: &[[f64; 2]], height: f64) -> Mesh {
    extrude(contour, [0.0, 0.0], height, 1, 0.0)
}

fn corpus() -> Vec<Model> {
    let model = |name, mesh, warnings, volume_tolerance| Model {
        name,
        mesh,
        warnings,
        volume_tolerance,
    };
    const NONE: &[&str] = &[];
    const THIN: &[&str] = &["slicing.thin_regions"];
    const HANGING: &[&str] = &["slicing.unsupported_overhangs"];
    const REPAIRED: &[&str] = &["mesh.repaired"];

    let rotated_z = {
        let mut m = Mesh::cuboid(20.0, 20.0, 10.0);
        m.rotate_z(PI / 4.0);
        m
    };
    let tilted = {
        let mut m = Mesh::cuboid(20.0, 20.0, 20.0);
        m.rotate_x(0.5);
        m
    };
    let ramp = {
        let mut m = extrude(
            &[[0.0, 0.0], [20.0, 0.0], [0.0, 20.0]],
            [5.0, 5.0],
            15.0,
            1,
            0.0,
        );
        m.rotate_x(PI / 2.0);
        m
    };
    let inverted = {
        let mut m = Mesh::cuboid(15.0, 15.0, 5.0);
        m.flip();
        m
    };
    let with_junk = {
        let mut m = Mesh::cuboid(15.0, 15.0, 5.0);
        m.triangles.push([0, 2, 1]); // duplicate of a bottom triangle
        m
    };
    // A corner in the middle of a bottom edge, joined to the side by a
    // triangle without area.
    let sliver = {
        let mut m = Mesh::cuboid(15.0, 15.0, 5.0);
        m.vertices.push([7.5, 0.0, 0.0]);
        m.triangles[0] = [0, 2, 8];
        m.triangles.push([8, 2, 1]);
        m.triangles.push([0, 8, 1]);
        m
    };
    let open_top = {
        let mut m = Mesh::cuboid(15.0, 15.0, 5.0);
        m.triangles.retain(|t| *t != [4, 5, 6] && *t != [4, 6, 7]);
        m
    };
    // One missing triangle in the side of a tall prism built from 60 rings:
    // only the few layers crossing it are affected.
    let hole_in_side = {
        let ring = [[-8.0, -8.0], [8.0, -8.0], [8.0, 8.0], [-8.0, 8.0]];
        let mut m = extrude(&ring, [0.0, 0.0], 30.0, 60, 0.0);
        m.triangles.remove(0);
        m
    };
    let l_shape = [
        [0.0, 0.0],
        [20.0, 0.0],
        [20.0, 8.0],
        [8.0, 8.0],
        [8.0, 20.0],
        [0.0, 20.0],
    ];
    let square = [[-8.0, -8.0], [8.0, -8.0], [8.0, 8.0], [-8.0, 8.0]];

    vec![
        model("cube_20", Mesh::cuboid(20.0, 20.0, 20.0), NONE, Some(0.03)),
        model(
            "plate_100x100x1",
            Mesh::cuboid(100.0, 100.0, 1.0),
            NONE,
            Some(0.03),
        ),
        model(
            "big_plate_200x200x0.6",
            Mesh::cuboid(200.0, 200.0, 0.6),
            NONE,
            Some(0.03),
        ),
        model("pin_2x2x40", Mesh::cuboid(2.0, 2.0, 40.0), NONE, None),
        model("wall_0.9", Mesh::cuboid(20.0, 0.9, 5.0), NONE, None),
        // Between one and two lines: one line of its own width, not a wall
        // loop whose sides overlap.
        model(
            "wall_0.65_one_line",
            Mesh::cuboid(20.0, 0.65, 3.0),
            NONE,
            Some(0.1),
        ),
        // Narrower than a line: one line of its own width.
        model(
            "wall_0.3_thin",
            Mesh::cuboid(20.0, 0.3, 5.0),
            NONE,
            Some(0.1),
        ),
        model(
            "wall_0.15_too_thin",
            Mesh::cuboid(20.0, 0.15, 5.0),
            THIN,
            None,
        ),
        // Two lines and a gap of 0.3 mm between them.
        model(
            "wall_1.2_gap",
            Mesh::cuboid(20.0, 1.2, 5.0),
            NONE,
            Some(0.05),
        ),
        model("tiny_cube_0.5", Mesh::cuboid(0.5, 0.5, 0.5), THIN, None),
        model("cylinder", cylinder(10.0, 20.0, 64), NONE, Some(0.03)),
        model(
            "cylinder_1024_segments",
            cylinder(15.0, 4.0, 1024),
            NONE,
            Some(0.03),
        ),
        model("hex_prism", cylinder(10.0, 10.0, 6), NONE, Some(0.03)),
        model("triangle_prism", cylinder(10.0, 10.0, 3), NONE, Some(0.04)),
        model("cone", cone(10.0, 20.0, 64), THIN, Some(0.04)),
        model("pyramid", cone(12.0, 15.0, 4), THIN, Some(0.05)),
        model("sphere", sphere(10.0, 64), HANGING, Some(0.04)),
        model("sphere_low_poly", sphere(8.0, 8), THIN, Some(0.05)),
        model("dome", dome(12.0, 64), NONE, Some(0.04)),
        model("tube", tube(12.0, 7.0, 10.0, 64), NONE, Some(0.03)),
        model("thin_tube_1mm_wall", tube(12.0, 11.0, 6.0, 96), NONE, None),
        model(
            "thin_tube_0.3_wall",
            tube(12.0, 11.7, 6.0, 96),
            NONE,
            Some(0.1),
        ),
        model("torus", torus(15.0, 4.0, 64, 32), HANGING, Some(0.05)),
        model(
            "star_5",
            prism(&star_contour(5, 15.0, 6.0), 5.0),
            NONE,
            Some(0.05),
        ),
        model(
            "star_needles",
            prism(&star_contour(40, 15.0, 5.0), 3.0),
            NONE,
            None,
        ),
        model(
            "gear_24",
            prism(&gear_contour(24, 20.0, 2.0), 5.0),
            NONE,
            Some(0.05),
        ),
        model(
            "l_shape",
            extrude(&l_shape, [4.0, 4.0], 6.0, 1, 0.0),
            NONE,
            Some(0.03),
        ),
        model(
            "octagon",
            prism(&regular_polygon(10.0, 8), 4.0),
            NONE,
            Some(0.03),
        ),
        model(
            "twisted_prism",
            extrude(&square, [0.0, 0.0], 30.0, 60, PI / 2.0),
            NONE,
            Some(0.03),
        ),
        model("cube_rotated_45", rotated_z, NONE, Some(0.03)),
        model("cube_tilted", tilted, NONE, Some(0.04)),
        model("ramp", ramp, THIN, Some(0.04)),
        model(
            "steps",
            joined(&[
                Mesh::cuboid(30.0, 30.0, 5.0),
                moved(Mesh::cuboid(10.0, 10.0, 10.0), [10.0, 10.0, 5.0]),
            ]),
            NONE,
            Some(0.03),
        ),
        model(
            "two_islands",
            joined(&[
                Mesh::cuboid(10.0, 10.0, 5.0),
                moved(Mesh::cuboid(10.0, 10.0, 8.0), [30.0, 5.0, 0.0]),
            ]),
            NONE,
            Some(0.03),
        ),
        model(
            "nested_rings",
            joined(&[
                tube(20.0, 17.0, 5.0, 64),
                tube(10.0, 7.0, 8.0, 64),
                cylinder(3.0, 10.0, 32),
            ]),
            NONE,
            Some(0.04),
        ),
        model(
            "fin_on_base",
            joined(&[
                Mesh::cuboid(20.0, 20.0, 3.0),
                moved(Mesh::cuboid(20.0, 0.3, 10.0), [0.0, 10.0, 3.0]),
            ]),
            NONE,
            Some(0.05),
        ),
        model(
            "far_from_origin",
            moved(Mesh::cuboid(20.0, 20.0, 5.0), [1.0e5, -2.0e5, 3.0e4]),
            NONE,
            None,
        ),
        model("inside_out", inverted, REPAIRED, Some(0.03)),
        model("duplicate_triangle", with_junk, REPAIRED, Some(0.03)),
        model("sliver_triangle", sliver, REPAIRED, Some(0.03)),
        // The volume of the open mesh is not that of the box it encloses.
        model("open_top", open_top, REPAIRED, None),
        model("hole_in_side", hole_in_side, REPAIRED, Some(0.03)),
    ]
}

/// Value of the word starting with `letter` in a G-code line.
fn word(line: &str, letter: char) -> Option<f64> {
    line.split(';')
        .next()?
        .split_whitespace()
        .skip(1)
        .find_map(|w| w.strip_prefix(letter).and_then(|v| v.parse().ok()))
}

/// The first move that leaves the bed or has a broken coordinate.
fn bad_move<'a>(gcode: &'a str, settings: &Settings) -> Option<&'a str> {
    gcode
        .lines()
        .filter(|l| l.starts_with("G0 ") || l.starts_with("G1 "))
        .find(|line| {
            let on_bed = [('X', settings.bed_size_x), ('Y', settings.bed_size_y)]
                .iter()
                .all(|&(axis, size)| word(line, axis).is_none_or(|v| (0.0..=size).contains(&v)));
            !on_bed || line.contains("NaN") || line.contains("inf")
        })
}

#[test]
fn corpus_invariants() {
    let defaults = Settings::default();
    let mut solid = Settings::default();
    solid.infill_density = 100.0;
    solid.skirt_loops = 0;
    // The overlap of infill and walls stays at its default: it decides how
    // much material a solid layer gets. Without any overlap rings come out
    // 3 to 5 percent short, with 25 percent most models 1 to 3 percent over.

    let models = corpus();
    assert!(
        models.len() >= 30,
        "corpus has only {} models",
        models.len()
    );
    let mut failures = Vec::new();
    println!(
        "{:26} {:>6} {:>7} {:>9} {:>8}  warnings",
        "model", "tris", "layers", "volume", "ratio"
    );

    for model in &models {
        // Go through the STL writer and reader, as a real model would.
        let mesh =
            slicer_formats::parse_stl(&slicer_formats::write_stl_binary(&model.mesh)).unwrap();
        let (min, max) = mesh.bounds().unwrap();
        let height = max[2] - min[2];

        let mut warnings = Diagnostics::new();
        let toolpaths = match slicer_fdm::generate_reporting(&mesh, &defaults, &mut warnings) {
            Ok(toolpaths) => toolpaths,
            Err(error) => {
                failures.push(format!("{}: slicing failed: {error}", model.name));
                continue;
            }
        };
        if warnings.codes() != model.warnings {
            failures.push(format!(
                "{}: warnings {:?}, expected {:?}",
                model.name,
                warnings.codes(),
                model.warnings
            ));
        }

        let expected_layers = ((height - defaults.first_layer_height + 1e-6)
            / defaults.layer_height)
            .floor() as usize
            + 1;
        if toolpaths.layers.len() != expected_layers {
            failures.push(format!(
                "{}: {} layers, expected {expected_layers}",
                model.name,
                toolpaths.layers.len()
            ));
        }

        let output = slicer_gcode::write_gcode(&toolpaths, &defaults).unwrap();
        if let Some(line) = bad_move(&output.gcode, &defaults) {
            failures.push(format!("{}: bad move '{line}'", model.name));
        }
        if !output.stats.filament_length_mm.is_finite() || output.stats.filament_length_mm < 0.0 {
            failures.push(format!(
                "{}: filament {}",
                model.name, output.stats.filament_length_mm
            ));
        }

        // Same input, same output.
        let again = slicer_fdm::generate(&mesh, &defaults).unwrap();
        if slicer_gcode::write_gcode(&again, &defaults).unwrap().gcode != output.gcode {
            failures.push(format!("{}: output is not reproducible", model.name));
        }

        let mut ratio_text = "-".to_owned();
        if let Some(tolerance) = model.volume_tolerance {
            let filled = slicer_fdm::generate(&mesh, &solid).unwrap();
            let extruded = slicer_gcode::write_gcode(&filled, &solid)
                .unwrap()
                .stats
                .filament_volume_cm3
                * 1000.0;
            let ratio = extruded / mesh.volume();
            ratio_text = format!("{ratio:.4}");
            if (ratio - 1.0).abs() > tolerance {
                failures.push(format!(
                    "{}: extruded {extruded:.1} mm3 for a {:.1} mm3 model (ratio {ratio:.4}, allowed +-{tolerance})",
                    model.name,
                    mesh.volume()
                ));
            }
        }
        println!(
            "{:26} {:>6} {:>7} {:>9.1} {:>8}  {:?}",
            model.name,
            mesh.triangles.len(),
            toolpaths.layers.len(),
            mesh.volume(),
            ratio_text,
            warnings.codes()
        );
    }
    assert!(failures.is_empty(), "\n{}", failures.join("\n"));
}

#[test]
fn model_open_on_every_layer_is_an_error() {
    use slicer_core::Diagnose;
    // A cylinder without its caps and with a strip of its side missing
    // over the full height: the rim is too long to be closed, and no layer
    // has a closed contour.
    let mut mesh = cylinder(10.0, 5.0, 100);
    let vertices = mesh.vertices.clone();
    mesh.triangles.retain(|t| {
        let corners = t.map(|i| vertices[i as usize]);
        let flat = corners.iter().all(|c| c[2] == corners[0][2]);
        let strip = corners.iter().all(|c| c[0] > 9.97);
        !flat && !strip
    });
    let mut warnings = Diagnostics::new();
    let error =
        slicer_fdm::generate_reporting(&mesh, &Settings::default(), &mut warnings).unwrap_err();
    assert_eq!(error.code(), "slicing.nothing_to_print");
    assert_eq!(
        warnings.codes(),
        ["mesh.not_repairable", "slicing.open_contours"]
    );
}

#[test]
fn defective_files_are_rejected_with_a_code() {
    use slicer_core::Diagnose;
    let good = slicer_formats::write_stl_binary(&Mesh::cuboid(1.0, 1.0, 1.0));
    let mut huge_count = good.clone();
    huge_count[80..84].copy_from_slice(&u32::MAX.to_le_bytes());
    let mut nan = good.clone();
    nan[96..100].copy_from_slice(&f32::NAN.to_le_bytes());
    let mut all_same_point = vec![0u8; 84 + 50];
    all_same_point[80] = 1;

    let cases: Vec<(&str, Vec<u8>, &str)> = vec![
        ("empty file", Vec::new(), "model.unrecognized"),
        (
            "random text",
            b"this is not a model".to_vec(),
            "model.unrecognized",
        ),
        ("header only", good[..84].to_vec(), "model.truncated"),
        ("cut in the middle", good[..300].to_vec(), "model.truncated"),
        (
            "one byte too long",
            [good.clone(), vec![0]].concat(),
            "model.truncated",
        ),
        ("absurd triangle count", huge_count, "model.truncated"),
        ("NaN coordinate", nan, "model.non_finite"),
        (
            "only degenerate triangles",
            all_same_point,
            "model.no_triangles",
        ),
        (
            "ASCII without facets",
            b"solid a\nendsolid a\n".to_vec(),
            "model.no_triangles",
        ),
        (
            "ASCII with a broken number",
            b"solid a\nvertex 1 2 x\n".to_vec(),
            "model.invalid_vertex",
        ),
        (
            "ASCII with two vertices",
            b"solid a\nvertex 0 0 0\nvertex 1 0 0\n".to_vec(),
            "model.incomplete_triangle",
        ),
        (
            "ASCII with infinity",
            b"solid a\nvertex 0 0 0\nvertex 1 0 0\nvertex 0 inf 0\n".to_vec(),
            "model.non_finite",
        ),
    ];
    for (name, bytes, code) in cases {
        match slicer_formats::parse_stl(&bytes) {
            Ok(_) => panic!("{name}: accepted"),
            Err(error) => assert_eq!(error.code(), code, "{name}: {error}"),
        }
    }

    // Windows line endings and indentation are fine.
    let ascii = "solid a\r\n  facet normal 0 0 1\r\n    outer loop\r\n      vertex 0 0 0\r\n      vertex 1 0 0\r\n      vertex 0 1 0\r\n    endloop\r\n  endfacet\r\nendsolid a\r\n";
    assert_eq!(
        slicer_formats::parse_stl(ascii.as_bytes())
            .unwrap()
            .triangles
            .len(),
        1
    );
}

#[test]
fn reference_models_slice_cleanly() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples");
    let mut count = 0;
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_none_or(|e| e != "stl") {
            continue;
        }
        let mesh = slicer_formats::parse_stl(&std::fs::read(&path).unwrap()).unwrap();
        let mut warnings = Diagnostics::new();
        let toolpaths =
            slicer_fdm::generate_reporting(&mesh, &Settings::default(), &mut warnings).unwrap();
        assert!(
            warnings.is_empty(),
            "{}: {:?}",
            path.display(),
            warnings.codes()
        );
        assert!(!toolpaths.layers.is_empty());
        count += 1;
    }
    assert_eq!(count, 6);
}

/// Slices the downloaded real-world models. They are not part of the
/// repository: run `bash tools/fetch-corpus.sh` first, then
/// `cargo test -p slicer-cli --test corpus -- --ignored`.
#[test]
#[ignore = "needs the models fetched by tools/fetch-corpus.sh"]
fn real_world_models() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../corpus/3dbenchy");
    assert!(dir.is_dir(), "run `bash tools/fetch-corpus.sh` first");
    let settings = Settings::default();
    let mut paths: Vec<_> = std::fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|e| e == "stl"))
        .collect();
    paths.sort();
    assert_eq!(paths.len(), 21);

    for path in &paths {
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        let started = std::time::Instant::now();
        let mesh = slicer_formats::parse_stl(&std::fs::read(path).unwrap())
            .unwrap_or_else(|e| panic!("{name}: {e}"));
        let (min, max) = mesh.bounds().unwrap();
        let mut warnings = Diagnostics::new();
        let toolpaths = slicer_fdm::generate_reporting(&mesh, &settings, &mut warnings)
            .unwrap_or_else(|e| panic!("{name}: {e}"));
        let output = slicer_gcode::write_gcode(&toolpaths, &settings).unwrap();

        let expected_layers = ((max[2] - min[2] - settings.first_layer_height + 1e-6)
            / settings.layer_height)
            .floor() as usize
            + 1;
        assert_eq!(toolpaths.layers.len(), expected_layers, "{name}");
        assert_eq!(bad_move(&output.gcode, &settings), None, "{name}");
        println!(
            "{name:64} {:>7} tris {:>4} layers {:>6.1} g {:>6} ms  {:?}",
            mesh.triangles.len(),
            toolpaths.layers.len(),
            output.stats.filament_weight_g,
            started.elapsed().as_millis(),
            warnings.codes()
        );

        if name == "3dbenchy.stl" {
            // 48 mm tall, closed, and nothing in it is thinner than a line.
            // Its roof, windows and bow hang free; there are no supports.
            // A dozen of its triangles have no area and are removed, which
            // counts as a repair.
            assert_eq!(toolpaths.layers.len(), 240);
            assert_eq!(
                warnings.codes(),
                ["mesh.repaired", "slicing.unsupported_overhangs"]
            );
            let grams = output.stats.filament_weight_g;
            assert!((9.0..14.0).contains(&grams), "{grams} g");
        }
    }
}

/// Slices every STL and 3MF file in a folder on the bed of the Bambu Lab
/// X1C and checks the G-code. Returns how many files were sliced, how many
/// were skipped because the slicer rightly refused them, and what went wrong.
fn slice_folder(dir: &std::path::Path) -> (usize, usize, Vec<String>) {
    let mut settings = Settings::default();
    settings.bed_size_x = 256.0;
    settings.bed_size_y = 256.0;
    let mut paths: Vec<_> = std::fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|e| e == "stl" || e == "3mf"))
        .collect();
    paths.sort();

    let (mut sliced, mut skipped, mut failures) = (0, 0, Vec::new());
    for path in &paths {
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        let started = std::time::Instant::now();
        let mut warnings = Diagnostics::new();
        let result =
            slicer_formats::parse_model(&std::fs::read(path).unwrap(), None, &mut warnings)
                .and_then(|mesh| {
                    slicer_fdm::generate_reporting(&mesh, &settings, &mut warnings)
                        .map_err(|e| slicer_core::Diagnose::diagnostic(&e))
                });
        match result {
            Ok(toolpaths) => {
                let output = slicer_gcode::write_gcode(&toolpaths, &settings).unwrap();
                if let Some(line) = bad_move(&output.gcode, &settings) {
                    failures.push(format!("{name}: bad move '{line}'"));
                }
                let stats = &output.stats;
                if !(stats.filament_length_mm > 0.0 && stats.print_time_s.is_finite()) {
                    failures.push(format!("{name}: implausible statistics"));
                }
                sliced += 1;
                println!(
                    "{name:40} {:>4} layers {:>6.1} g {:>6} ms  {:?}",
                    toolpaths.layers.len(),
                    stats.filament_weight_g,
                    started.elapsed().as_millis(),
                    warnings.codes()
                );
            }
            // Larger than the bed, or thinner than one layer or one line:
            // not the slicer's fault.
            Err(error)
                if error.code == "slicing.too_large"
                    || error.code == "slicing.nothing_to_print" =>
            {
                skipped += 1;
                println!("{name:40} skipped: {}", error.message);
            }
            Err(error) => failures.push(format!("{name}: {}", error.message)),
        }
    }
    println!(
        "{sliced} sliced, {skipped} skipped, {} failed",
        failures.len()
    );
    (sliced, skipped, failures)
}

/// Slices whatever STL and 3MF files lie directly in `corpus/`. Those are
/// private models that are not part of the repository, so the test passes
/// without any.
#[test]
#[ignore = "slices the private models in corpus/, which takes a while"]
fn local_models() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../corpus");
    let (_, _, failures) = slice_folder(&dir);
    assert!(failures.is_empty(), "\n{}", failures.join("\n"));
}

/// The folder with the private models: `corpus/` of the repository, or the
/// folder `SPAGHETTI_CORPUS` names (for a checkout without one).
fn private_corpus() -> std::path::PathBuf {
    std::env::var_os("SPAGHETTI_CORPUS").map_or_else(
        || std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../corpus"),
        std::path::PathBuf::from,
    )
}

/// Reads the extruders that the Bambu Studio projects among the private
/// models in `corpus/` give their objects, parts and modifiers, plate by
/// plate, as slicing reads them. Every object of these files names
/// extruder 1 and none of their parts or modifiers another one, so all
/// triangles print with the first extruder; the projects' filament colours
/// come with their settings. Skips files that are not there.
#[test]
#[ignore = "reads the private project files in corpus/"]
fn project_extruders_of_real_files() {
    let dir = private_corpus();
    // File, plates, build items per plate, filament colours, and the
    // extruders its meshes use (from 0).
    let cases: [(&str, &[usize], &str, &[u32]); 3] = [
        (
            "Spool Shelf 20mm print profile.3mf",
            &[2, 1],
            "#000000,#0000FF,#FF0000,#161616",
            &[0],
        ),
        (
            "Washer Vaccum bag.3mf",
            &[10],
            "#0080C0,#A03CF7,#161616",
            &[0],
        ),
        (
            "XL CRYSTAL DRAGON Anna.3mf",
            &[1],
            "#0080FF,#F0F0F0,#AE96D4,#0078BF,#BCBCBC,#F99963,#FFFFFF,#DE4343,#161616",
            // Parts of it are painted in the second colour.
            &[0, 1],
        ),
    ];
    let mut read = 0;
    for (file, plates, colours, used) in cases {
        let Ok(bytes) = std::fs::read(dir.join(file)) else {
            println!("{file}: not there, skipped");
            continue;
        };
        read += 1;
        assert!(!slicer_formats::has_modifier_extruders(&bytes), "{file}");
        for (index, &items) in plates.iter().enumerate() {
            let plate = Some(index as u32 + 1);
            let mut warnings = Diagnostics::new();
            let objects = slicer_formats::parse_3mf_plate_parts(&bytes, plate, &mut warnings)
                .unwrap_or_else(|e| panic!("{file} plate {index}: {e}"));
            let found: Vec<(u32, Vec<u32>)> = (objects.iter())
                .map(|object| (object.id, object.mesh.used_extruders()))
                .collect();
            println!(
                "{file} plate {}: {found:?} {:?}",
                index + 1,
                warnings.codes()
            );
            assert_eq!(objects.len(), items, "{file} plate {}", index + 1);
            for object in &objects {
                assert_eq!(object.mesh.used_extruders(), used, "{file} {}", object.id);
                // Only painted or coloured meshes name extruders.
                assert_eq!(
                    object.mesh.extruders.is_empty(),
                    used == [0],
                    "{file} {}",
                    object.id
                );
                assert!(object.modifier_extruders.is_empty(), "{file} {}", object.id);
            }
        }
        // Read with the project's settings, as slicing does.
        let model = slicer_fdm::load::Model {
            bytes: &bytes,
            name: None,
        };
        let options = slicer_fdm::load::Options {
            project_settings: true,
            ..Default::default()
        };
        let mut warnings = Diagnostics::new();
        let plate = slicer_fdm::load::read_plate(&[model], options, Ok, &[], &[], &mut warnings)
            .unwrap_or_else(|e| panic!("{file}: {}", e.message));
        assert_eq!(plate.settings.filament_colours, colours, "{file}");
        for mesh in &plate.objects.meshes {
            assert_eq!(mesh.used_extruders(), used, "{file}");
        }
        assert!(plate.objects.modifiers.iter().all(Vec::is_empty), "{file}");
    }
    println!("{read} project file(s) read");
}

/// Slices the 200 models from the Thingi10K dataset listed in
/// `corpus/thingi10k.tsv`. Fetch them with `python tools/fetch-thingi10k.py`.
#[test]
#[ignore = "needs the models fetched by tools/fetch-thingi10k.py"]
fn thingi10k_models() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../corpus/thingi10k");
    assert!(dir.is_dir(), "run `python tools/fetch-thingi10k.py` first");
    let (sliced, skipped, failures) = slice_folder(&dir);
    assert_eq!(sliced + skipped + failures.len(), 200);
    assert!(failures.is_empty(), "\n{}", failures.join("\n"));
    // Most of them must actually be sliced, or the test proves little.
    assert!(sliced >= 150, "only {sliced} models were sliced");
}

/// Repairs the 40 Thingi10K models that the dataset marks as open or not
/// manifold (see `thingi10k_models`) and prints, for each, what the repair
/// did, what is left and how long it took. Most must come out clean.
#[test]
#[ignore = "needs the models fetched by tools/fetch-thingi10k.py"]
fn thingi10k_repair() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../corpus");
    let dir = root.join("thingi10k");
    assert!(dir.is_dir(), "run `python tools/fetch-thingi10k.py` first");
    let manifest = std::fs::read_to_string(root.join("thingi10k.tsv")).unwrap();
    let broken: Vec<&str> = manifest
        .lines()
        .skip(1)
        .filter(|line| line.split('\t').nth(5) != Some("clean"))
        .filter_map(|line| line.split('\t').next())
        .collect();
    assert_eq!(broken.len(), 40);
    let (mut clean, mut total) = (0, std::time::Duration::ZERO);
    for id in &broken {
        let path = dir.join(format!("{id}.stl"));
        let mut mesh = slicer_formats::parse_stl(&std::fs::read(&path).unwrap()).unwrap();
        let started = std::time::Instant::now();
        let repair = mesh.repair(1e-6);
        let took = started.elapsed();
        total += took;
        clean += usize::from(repair.is_clean());
        println!(
            "{id:>6} {:>6} tris {:>6.1} ms  {}  {repair:?}",
            mesh.triangles.len(),
            took.as_secs_f64() * 1000.0,
            if repair.is_clean() {
                "clean       "
            } else {
                "not repairable"
            },
        );
    }
    println!(
        "{clean} of {} clean after repair, {:.1} ms in all",
        broken.len(),
        total.as_secs_f64() * 1000.0
    );
    assert!(clean >= 20, "only {clean} came out clean");
}

/// FNV-1a, 64 bit.
fn fnv(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |hash, &byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3)
    })
}

/// Printer, material and process of `profiles/` sliced together for the
/// golden files: every file at least once, every printer with every
/// material. CI slices the same ones to compare the platforms (`ci.yml`).
const PROFILES: [[&str; 3]; 4] = [
    ["generic-220", "pla", "standard-0.20"],
    ["generic-220", "petg", "draft-0.28"],
    ["bambu-x1c", "pla", "fine-0.12"],
    ["bambu-x1c", "petg", "standard-0.20"],
];

#[test]
fn golden_files_cover_every_profile() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../profiles");
    for (kind, folder) in ["printers", "materials", "processes"].iter().enumerate() {
        for entry in std::fs::read_dir(dir.join(folder)).unwrap() {
            let path = entry.unwrap().path();
            let name = path.file_stem().unwrap().to_string_lossy();
            assert!(
                PROFILES.iter().any(|run| run[kind] == name),
                "{} is in no run of PROFILES",
                path.display()
            );
        }
    }
}

/// Fingerprints of the G-code of the reference models with the default
/// settings, with the Bambu Lab X1C profile (`bambu-x1c/…`) and, for one
/// model each, with that profile and two filaments, which runs its tool
/// change G-code (`bambu-x1c-two-filaments/…`), and with the printer,
/// material and process profiles together ([`PROFILES`]), compared with
/// `examples/golden.tsv` (whole file) and `examples/golden-layers.tsv` (one
/// row per layer; layer 0 is the start G-code, the last layer includes the
/// end G-code). Any change to the output shows up here, and the message names
/// the first layer that differs. If the change is intended, rewrite both files
/// with `UPDATE_GOLDEN=1 cargo test -p slicer-cli --test corpus golden` and
/// commit them together with the change.
// ponytail: a fingerprint says which layer changed, not which line. Storing
// the G-code itself (5 MB) would give a diff; do that if this is not enough.
#[test]
fn reference_models_match_golden() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples");
    let mut paths: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|e| e == "stl"))
        .collect();
    paths.sort();

    let x1c = dir.join("../profiles/printers/bambu-x1c.toml");
    let two_filaments = dir.join("two-filaments.toml");
    let load = |files: &[&std::path::Path]| {
        let mut settings = Settings::default();
        for file in files {
            let text = std::fs::read_to_string(file).unwrap();
            settings.apply_toml(&text).unwrap();
        }
        settings
    };
    // Prefix of the model name, settings, and the only model if not all.
    let mut runs = vec![
        (String::new(), Settings::default(), None),
        ("bambu-x1c/".to_owned(), load(&[&x1c]), None),
        (
            "bambu-x1c-two-filaments/".to_owned(),
            load(&[&x1c, &two_filaments]),
            Some("steps"),
        ),
    ];
    for [printer, material, process] in PROFILES {
        let file = |folder: &str, name: &str| dir.join(format!("../profiles/{folder}/{name}.toml"));
        runs.push((
            format!("{printer}+{material}+{process}/"),
            load(&[
                &file("printers", printer),
                &file("materials", material),
                &file("processes", process),
            ]),
            Some("gear_with_hub"),
        ));
    }
    let cases = runs.iter().flat_map(|(prefix, settings, only)| {
        paths
            .iter()
            .map(move |path| (path, path.file_stem().unwrap().to_string_lossy()))
            .filter(move |(_, name)| only.is_none_or(|only| only == name))
            .map(move |(path, name)| (format!("{prefix}{name}"), path, settings))
    });
    let mut actual = String::from("model\tbytes\tlines\tfnv1a64\n");
    let mut actual_layers = String::from("model\tlayer\tz\tfnv1a64\n");
    for (model, path, settings) in cases {
        let mesh = slicer_formats::parse_stl(&std::fs::read(path).unwrap()).unwrap();
        let toolpaths = slicer_fdm::generate(&mesh, settings).unwrap();
        let gcode = slicer_gcode::write_gcode(&toolpaths, settings)
            .unwrap()
            .gcode;
        actual.push_str(&format!(
            "{model}\t{}\t{}\t{:016x}\n",
            gcode.len(),
            gcode.lines().count(),
            fnv(gcode.as_bytes())
        ));
        for (layer, part) in gcode.split(";LAYER_CHANGE").enumerate() {
            let z = part
                .lines()
                .find_map(|line| line.strip_prefix(";Z:"))
                .unwrap_or("-");
            actual_layers.push_str(&format!(
                "{model}\t{layer}\t{z}\t{:016x}\n",
                fnv(part.as_bytes())
            ));
        }
    }

    let golden = dir.join("golden.tsv");
    let golden_layers = dir.join("golden-layers.tsv");
    if std::env::var_os("UPDATE_GOLDEN").is_some() {
        std::fs::write(&golden, &actual).unwrap();
        std::fs::write(&golden_layers, &actual_layers).unwrap();
    }
    let read = |path: &std::path::Path| {
        std::fs::read_to_string(path)
            .unwrap_or_default()
            .replace("\r\n", "\n")
    };
    let expected = read(&golden);
    let expected_layers = read(&golden_layers);
    let (a, e): (Vec<_>, Vec<_>) = (
        actual_layers.lines().collect(),
        expected_layers.lines().collect(),
    );
    let first = (0..a.len().max(e.len())).find(|&i| a.get(i) != e.get(i));
    assert!(
        actual == expected && first.is_none(),
        "the G-code of the reference models changed; see the comment on this test.\n\
         First difference in golden-layers.tsv (model, layer, z, fnv1a64): \
         expected {:?}, got {:?}",
        first.and_then(|i| e.get(i)),
        first.and_then(|i| a.get(i)),
    );
}

/// Fingerprints of everything inside the project file the command line tool
/// writes for a Bambu Lab printer (`.gcode.3mf`), with the X1C profile, for
/// one filament and for two, compared with `examples/golden-package.tsv`.
/// Rewrite it like the other golden files (`UPDATE_GOLDEN=1`, see
/// [`reference_models_match_golden`]).
///
/// The parts are compared unpacked and the pictures by their pixels: how
/// well zlib packs the same content may depend on the processor.
#[test]
fn project_files_match_golden() {
    use std::io::Read;
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let out = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("golden-package");
    std::fs::create_dir_all(&out).unwrap();
    let x1c = "profiles/printers/bambu-x1c.toml";
    let runs: [(&str, &str, &[&str]); 2] = [
        ("bambu-x1c", "cube_20mm", &[x1c]),
        (
            "bambu-x1c-two-filaments",
            "steps",
            &[x1c, "examples/two-filaments.toml"],
        ),
    ];
    let mut actual = String::from("model\tpart\tbytes\tfnv1a64\n");
    for (prefix, model, configs) in runs {
        let file = out.join(format!("{model}.gcode.3mf"));
        let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_spaghetti-slicer"));
        command
            .current_dir(&root)
            .args(["slice", &format!("examples/{model}.stl"), "-o"])
            .arg(&file);
        for config in configs {
            command.args(["-c", config]);
        }
        let output = command.output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let mut package = zip::ZipArchive::new(std::fs::File::open(&file).unwrap()).unwrap();
        for index in 0..package.len() {
            let mut part = package.by_index(index).unwrap();
            let name = part.name().unwrap().into_owned();
            let mut content = Vec::new();
            part.read_to_end(&mut content).unwrap();
            if name.ends_with(".png") {
                content = png_content(&content);
            }
            actual.push_str(&format!(
                "{prefix}/{model}\t{name}\t{}\t{:016x}\n",
                content.len(),
                fnv(&content)
            ));
        }
    }

    let golden = root.join("examples/golden-package.tsv");
    if std::env::var_os("UPDATE_GOLDEN").is_some() {
        std::fs::write(&golden, &actual).unwrap();
    }
    let expected = std::fs::read_to_string(&golden)
        .unwrap_or_default()
        .replace("\r\n", "\n");
    let (a, e): (Vec<_>, Vec<_>) = (actual.lines().collect(), expected.lines().collect());
    let differing: Vec<_> = (0..a.len().max(e.len()))
        .filter(|&i| a.get(i) != e.get(i))
        .map(|i| format!("expected {:?}, got {:?}", e.get(i), a.get(i)))
        .collect();
    assert!(
        differing.is_empty(),
        "the .gcode.3mf changed; see the comment on this test.\n{}",
        differing.join("\n")
    );
}

/// The header (size and colour type) and the unpacked pixel data of a PNG.
fn png_content(png: &[u8]) -> Vec<u8> {
    use std::io::Read;
    let (mut content, mut packed) = (Vec::new(), Vec::new());
    // After the signature: length, type, data and checksum of every chunk.
    let mut rest = &png[8..];
    while !rest.is_empty() {
        let length = u32::from_be_bytes(rest[..4].try_into().unwrap()) as usize;
        let data = &rest[8..8 + length];
        match &rest[4..8] {
            b"IHDR" => content.extend_from_slice(data),
            b"IDAT" => packed.extend_from_slice(data),
            _ => {}
        }
        rest = &rest[12 + length..];
    }
    flate2::read::ZlibDecoder::new(&packed[..])
        .read_to_end(&mut content)
        .unwrap();
    content
}
