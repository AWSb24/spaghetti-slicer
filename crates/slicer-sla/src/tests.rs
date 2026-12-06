#![allow(clippy::unwrap_used)]

use std::io::Read;

use slicer_core::primitives;

use super::*;

fn slice_ok(mesh: &Mesh, settings: &SlaSettings) -> SlaPrint {
    slice(mesh, settings, &mut Diagnostics::new()).unwrap()
}

/// Decodes the PNGs written by [`raster::encode_png`] (grey, unfiltered).
fn decode_png(png: &[u8]) -> (usize, usize, Vec<u8>) {
    assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
    let (mut at, mut size, mut data) = (8, (0, 0), Vec::new());
    while at < png.len() {
        let length = u32::from_be_bytes(png[at..at + 4].try_into().unwrap()) as usize;
        let kind = &png[at + 4..at + 8];
        let body = &png[at + 8..at + 8 + length];
        let crc = u32::from_be_bytes(png[at + 8 + length..at + 12 + length].try_into().unwrap());
        assert_eq!(crc, crc32fast::hash(&png[at + 4..at + 8 + length]));
        match kind {
            b"IHDR" => {
                size = (
                    u32::from_be_bytes(body[0..4].try_into().unwrap()) as usize,
                    u32::from_be_bytes(body[4..8].try_into().unwrap()) as usize,
                );
                assert_eq!(&body[8..], &[8, 0, 0, 0, 0]);
            }
            b"IDAT" => data.extend_from_slice(body),
            _ => {}
        }
        at += 12 + length;
    }
    let mut raw = Vec::new();
    flate2::read::ZlibDecoder::new(&data[..])
        .read_to_end(&mut raw)
        .unwrap();
    let (width, height) = size;
    assert_eq!(raw.len(), (width + 1) * height);
    let pixels = raw
        .chunks(width + 1)
        .flat_map(|row| {
            assert_eq!(row[0], 0);
            row[1..].to_vec()
        })
        .collect();
    (width, height, pixels)
}

#[test]
fn cube_gives_expected_layers_and_pixels() {
    let settings = SlaSettings::default();
    let print = slice_ok(&Mesh::cuboid(10.0, 10.0, 10.0), &settings);
    // 10 mm / 0.05 mm; 10 mm / 0.05 mm per pixel = 200 pixels per side.
    assert_eq!(print.stats.layers, 200);
    assert_eq!(print.layers[199].z, 10.0);
    for layer in &print.layers {
        assert!(
            (199 * 199..=201 * 201).contains(&layer.lit_pixels),
            "{}",
            layer.lit_pixels
        );
    }
    assert_eq!(print.layers[5].exposure_time, 40.0);
    assert_eq!(print.layers[6].exposure_time, 2.0);
    // 6 × 40 s + 194 × 2 s exposure, 200 × (3 s up + 2 s down).
    assert_eq!(print.stats.print_time_s, 240.0 + 388.0 + 1000.0);

    let (width, height, pixels) = decode_png(&print.layers[100].png);
    assert_eq!((width, height), (3840, 2400));
    let lit: Vec<usize> = (0..pixels.len()).filter(|&i| pixels[i] > 0).collect();
    let columns = lit.iter().map(|i| i % width);
    let rows = lit.iter().map(|i| i / width);
    let (left, right) = (columns.clone().min().unwrap(), columns.max().unwrap());
    let (top, bottom) = (rows.clone().min().unwrap(), rows.max().unwrap());
    // Centred: 1920 ± 100 columns and 1200 ± 100 rows, ± 1 at the edges.
    assert!(
        left.abs_diff(1820) <= 1 && right.abs_diff(2019) <= 1,
        "{left} {right}"
    );
    assert!(
        top.abs_diff(1100) <= 1 && bottom.abs_diff(1299) <= 1,
        "{top} {bottom}"
    );
    // The inside is fully lit.
    assert!((top + 1..bottom).all(|r| (left + 1..right).all(|c| pixels[r * width + c] == 255)));
}

#[test]
fn edges_are_anti_aliased() {
    // 10.025 mm wide: the edges end half way through a pixel.
    let settings = SlaSettings::default();
    let print = slice_ok(&Mesh::cuboid(10.025, 10.0, 1.0), &settings);
    let (_, _, pixels) = decode_png(&print.layers[0].png);
    assert!(pixels.iter().any(|&p| p > 0 && p < 255));
    let off = SlaSettings {
        antialiasing: 1,
        ..SlaSettings::default()
    };
    let print = slice_ok(&Mesh::cuboid(10.025, 10.0, 1.0), &off);
    let (_, _, pixels) = decode_png(&print.layers[0].png);
    assert!(pixels.iter().all(|&p| p == 0 || p == 255));
}

#[test]
fn hole_stays_dark() {
    let settings = SlaSettings::default();
    let print = slice_ok(&primitives::tube(5.0, 2.0, 2.0, 64), &settings);
    let (width, _, pixels) = decode_png(&print.layers[20].png);
    let at = |dx: i64, dy: i64| pixels[((1200 + dy) as usize) * width + (1920 + dx) as usize];
    // Hole radius 2 mm = 40 pixels around the centre of the screen.
    for (dx, dy) in [(0, 0), (-1, -1), (30, 0), (0, -30), (-21, 21)] {
        assert_eq!(at(dx, dy), 0, "({dx}, {dy})");
    }
    // The wall between 2 and 5 mm is lit.
    for (dx, dy) in [(70, 0), (-70, 0), (0, 70), (0, -70), (49, 49)] {
        assert_eq!(at(dx, dy), 255, "({dx}, {dy})");
    }
    let ring = std::f64::consts::PI * (25.0 - 4.0) * 0.05 / 1000.0;
    assert!((print.layers[20].resin_volume / 1000.0 - ring).abs() < 0.02 * ring);
}

#[test]
fn resin_volume_matches_mesh_volume() {
    let settings = SlaSettings {
        layer_height: 0.1,
        ..SlaSettings::default()
    };
    let mut sphere = primitives::sphere(6.0, 64);
    sphere.translate([0.0, 0.0, 6.0]);
    let print = slice_ok(&sphere, &settings);
    let mesh_ml = sphere.volume() / 1000.0;
    assert!(
        (print.stats.resin_volume_ml - mesh_ml).abs() < 0.01 * mesh_ml,
        "{} vs {mesh_ml}",
        print.stats.resin_volume_ml
    );
}

#[test]
fn output_is_deterministic() {
    let settings = SlaSettings {
        layer_height: 0.2,
        ..SlaSettings::default()
    };
    let mesh = primitives::torus(8.0, 3.0, 48, 24);
    let first = write_archive(&slice_ok(&mesh, &settings)).unwrap();
    let second = write_archive(&slice_ok(&mesh, &settings)).unwrap();
    assert_eq!(first, second);

    let mut archive = zip::ZipArchive::new(Cursor::new(&first)).unwrap();
    assert_eq!(archive.len(), 1 + 30);
    let mut text = String::new();
    archive
        .by_name("manifest.json")
        .unwrap()
        .read_to_string(&mut text)
        .unwrap();
    let manifest: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(manifest["format"], "spaghetti-sla");
    assert_eq!(manifest["layers"][29]["file"], "layers/00030.png");
    assert_eq!(manifest["layers"][29]["z"], 6.0);
    assert_eq!(manifest["settings"]["resolution_x"], 3840);
    assert!(archive.by_name("layers/00001.png").is_ok());
}

#[test]
fn settings_are_checked() {
    let mut settings = SlaSettings::default();
    settings.set("exposure_time", "2.5").unwrap();
    settings.set("bottom_layers", "8").unwrap();
    assert_eq!((settings.exposure_time, settings.bottom_layers), (2.5, 8));
    assert_eq!(
        settings.set("nozzle_temp", "200"),
        Err(SlaError::UnknownKey("nozzle_temp".into()))
    );
    assert!(matches!(
        settings.set("bottom_layers", "2.5"),
        Err(SlaError::OutOfRange { .. })
    ));
    assert!(matches!(
        settings.set("layer_height", "abc"),
        Err(SlaError::OutOfRange { .. })
    ));
    let too_large = slice(
        &Mesh::cuboid(200.0, 10.0, 10.0),
        &SlaSettings::default(),
        &mut Diagnostics::new(),
    );
    assert!(matches!(too_large, Err(SlaError::TooLarge { .. })));

    settings.set("supports", "1").unwrap();
    assert!(settings.supports);
    settings.validate().unwrap();
    assert!(matches!(
        settings.set("supports", "2"),
        Err(SlaError::OutOfRange { .. })
    ));
    // The raft and elevation count towards the height.
    let raised = SlaSettings {
        elevation: 100.0,
        ..SlaSettings::default()
    };
    let too_tall = slice(
        &Mesh::cuboid(10.0, 10.0, 150.0),
        &raised,
        &mut Diagnostics::new(),
    );
    assert!(matches!(too_tall, Err(SlaError::TooLarge { .. })));
}

/// 0.1 mm pixels and layers: quick enough for tests.
fn coarse(pixel: f64) -> SlaSettings {
    SlaSettings {
        resolution_x: (192.0 / pixel).round() as u32,
        resolution_y: (120.0 / pixel).round() as u32,
        layer_height: pixel,
        ..SlaSettings::default()
    }
}

/// A T: a 4 × 4 × 10 mm stem carrying a 20 × 4 × 4 mm bar, whose arms
/// overhang by 8 mm on either side.
fn t_shape() -> Mesh {
    let mut t = Mesh::cuboid(4.0, 4.0, 10.0);
    t.translate([8.0, 0.0, 0.0]);
    let mut bar = Mesh::cuboid(20.0, 4.0, 4.0);
    bar.translate([0.0, 0.0, 10.0]);
    t.merge(&bar);
    t
}

#[test]
fn overhang_gets_supports_from_raft_to_model() {
    let settings = SlaSettings {
        raft_thickness: 1.0,
        supports: true,
        support_brace_height: 5.0,
        ..coarse(0.1)
    };
    let print = slice_ok(&t_shape(), &settings);
    // Raft 1 mm, stem up to 11 mm, bar up to 15 mm.
    assert_eq!(print.stats.layers, 150);
    let images: Vec<Vec<u8>> = print.layers.iter().map(|l| decode_png(&l.png).2).collect();
    let width = 1920;
    // Layer 109 (10.9 to 11 mm) lies right under the bar: only support tips.
    // Columns 940 to 979 hold the stem, the arms reach from 860 to 1059.
    let tips: Vec<usize> = (0..images[109].len())
        .filter(|&i| images[109][i] > 0 && !(935..985).contains(&(i % width)))
        .collect();
    assert!(
        tips.iter().any(|&i| i % width < 935),
        "left arm unsupported"
    );
    assert!(
        tips.iter().any(|&i| i % width >= 985),
        "right arm unsupported"
    );
    // Within two pixels of the bar (rows 580 to 619).
    assert!(tips.iter().all(|&i| (858..1062).contains(&(i % width))));
    assert!(tips.iter().all(|&i| (578..622).contains(&(i / width))));
    // Every pixel of a tip stays lit at least as much all the way down
    // through pillar and raft to the build plate.
    for &i in &tips {
        for (index, image) in images.iter().enumerate().take(109) {
            assert!(
                image[i] >= images[109][i],
                "pixel {i} dark in layer {index}"
            );
        }
    }
    // The tips touch the bar: the layer above is the bar itself. Tips at the
    // bar's corners (local minima of the mesh) stick out by half.
    let under_bar = tips.iter().filter(|&&i| images[110][i] == 255).count();
    assert!(
        under_bar * 3 >= tips.len() * 2,
        "{under_bar} of {}",
        tips.len()
    );
    // The raft is wider than the pillars it carries.
    assert!(print.layers[5].lit_pixels > print.layers[50].lit_pixels * 2);

    // Braces add material between pillars that plain pillars lack.
    let unbraced = SlaSettings {
        support_brace_height: 0.0,
        ..settings.clone()
    };
    let plain = slice_ok(&t_shape(), &unbraced);
    assert!(print.layers[40].lit_pixels > plain.layers[40].lit_pixels);
    assert_eq!(print.layers[109].png, plain.layers[109].png);
}

/// Volume in mm³ of the dark voxels that cannot be reached from outside the
/// box around the model: closed cavities.
fn enclosed_volume(print: &SlaPrint, box_pixels: (usize, usize, usize, usize)) -> f64 {
    let (left, right, top, bottom) = box_pixels;
    let (nx, ny, nz) = (right - left, bottom - top, print.layers.len());
    let mut dark = Vec::with_capacity(nx * ny * nz);
    for layer in &print.layers {
        let (width, _, pixels) = decode_png(&layer.png);
        for row in top..bottom {
            dark.extend(
                pixels[row * width + left..row * width + right]
                    .iter()
                    .map(|&p| p < 128),
            );
        }
    }
    let at = |x: usize, y: usize, z: usize| (z * ny + y) * nx + x;
    let mut reached = vec![false; dark.len()];
    let mut queue = Vec::new();
    for z in 0..nz {
        for y in 0..ny {
            for x in 0..nx {
                let edge = x == 0 || y == 0 || z == 0 || x == nx - 1 || y == ny - 1 || z == nz - 1;
                if edge && dark[at(x, y, z)] {
                    reached[at(x, y, z)] = true;
                    queue.push((x, y, z));
                }
            }
        }
    }
    while let Some((x, y, z)) = queue.pop() {
        let neighbours = [
            (x.wrapping_sub(1), y, z),
            (x + 1, y, z),
            (x, y.wrapping_sub(1), z),
            (x, y + 1, z),
            (x, y, z.wrapping_sub(1)),
            (x, y, z + 1),
        ];
        for (x, y, z) in neighbours {
            if x < nx && y < ny && z < nz && dark[at(x, y, z)] && !reached[at(x, y, z)] {
                reached[at(x, y, z)] = true;
                queue.push((x, y, z));
            }
        }
    }
    let closed = dark
        .iter()
        .zip(&reached)
        .filter(|&(&d, &r)| d && !r)
        .count();
    let [pixel_x, pixel_y] = print.settings.pixel_size();
    closed as f64 * pixel_x * pixel_y * print.settings.layer_height
}

#[test]
fn hollow_cube_has_walls_and_an_open_cavity() {
    let cube = Mesh::cuboid(20.0, 20.0, 20.0);
    let hollow = SlaSettings {
        hollow_wall: 2.0,
        ..coarse(0.2)
    };
    let mut warnings = Diagnostics::new();
    let print = slice(&cube, &hollow, &mut warnings).unwrap();
    // 20³ minus the 16³ cavity minus the drain hole through the 2 mm floor.
    let expected = 8000.0 - 4096.0 - std::f64::consts::PI * 2.0;
    let resin = print.stats.resin_volume_ml * 1000.0;
    assert!(
        (resin - expected).abs() < 0.01 * expected,
        "{resin} vs {expected}"
    );
    // On the plate the drain hole is closed by it.
    assert!(
        warnings
            .as_slice()
            .iter()
            .any(|d| d.code == "sla.drain_on_plate")
    );
    // Top and bottom layers are solid, the middle ones a 2 mm ring.
    let solid = 100 * 100;
    assert!(print.layers[95].lit_pixels.abs_diff(solid) <= 400);
    assert!(print.layers[50].lit_pixels.abs_diff(solid - 80 * 80) <= 400);

    // Raised on supports: the cavity drains through its hole, no resin is
    // trapped. The cube spans pixels 430..530 and 250..350.
    let raised = SlaSettings {
        elevation: 3.0,
        raft_thickness: 1.0,
        supports: true,
        ..hollow.clone()
    };
    let print = slice_ok(&cube, &raised);
    let around = (415, 545, 235, 365);
    let trapped = enclosed_volume(&print, around);
    assert!(trapped < 1.0, "{trapped} mm³ trapped");
    // The cavity's flat ceiling stands on pillars on its floor: half way up
    // (raft and elevation lift the model by 20 layers) the layer holds more
    // than the 2 mm ring.
    let ring = 100 * 100 - 80 * 80;
    let pillars = print.layers[70].lit_pixels - ring;
    assert!(pillars > 500, "{pillars}");
    // Without the drain hole the whole cavity is closed.
    let sealed = SlaSettings {
        drain_hole_diameter: 0.0,
        ..raised
    };
    let mut warnings = Diagnostics::new();
    let print = slice(&cube, &sealed, &mut warnings).unwrap();
    // The cavity, less what its pillars take.
    let trapped = enclosed_volume(&print, around);
    assert!(
        trapped > 0.8 * 4096.0 && trapped < 1.01 * 4096.0,
        "{trapped} mm³ trapped"
    );
    assert!(
        warnings
            .as_slice()
            .iter()
            .any(|d| d.code == "sla.sealed_cavity")
    );
}

#[test]
fn tilted_cube_with_everything_is_deterministic() {
    let mut cube = Mesh::cuboid(12.0, 12.0, 12.0);
    cube.rotate_x(0.5);
    cube.rotate_z(0.3);
    let settings = SlaSettings {
        elevation: 4.0,
        raft_thickness: 0.8,
        supports: true,
        support_brace_height: 2.0,
        hollow_wall: 1.5,
        ..coarse(0.2)
    };
    let print = slice_ok(&cube, &settings);
    let first = write_archive(&print).unwrap();
    assert_eq!(first, write_archive(&slice_ok(&cube, &settings)).unwrap());
    // Raft, then supports only, then the model.
    assert!(print.layers[..4].iter().all(|l| l.lit_pixels > 0));
    assert!(print.layers[4..24].iter().all(|l| l.lit_pixels > 0));
    let manifest = manifest(&print);
    assert_eq!(manifest["settings"]["supports"], true);
    assert_eq!(manifest["settings"]["hollow_wall"], 1.5);
}

#[test]
fn switched_off_features_leave_the_manifest_alone() {
    let print = slice_ok(&Mesh::cuboid(5.0, 5.0, 1.0), &coarse(0.2));
    let settings = manifest(&print)["settings"].clone();
    let keys: Vec<&String> = settings.as_object().unwrap().keys().collect();
    assert_eq!(keys.len(), 13, "{keys:?}");
}

/// The T of [`t_shape`] standing on a 20 × 4 × 2 mm slab: the arms
/// overhang the slab, 8 mm above it.
fn t_on_slab() -> Mesh {
    let mut slab = Mesh::cuboid(20.0, 4.0, 2.0);
    let mut t = t_shape();
    t.translate([0.0, 0.0, 2.0]);
    slab.merge(&t);
    slab
}

/// Lit pixels of an image outside the columns of the stem of the T.
fn beside_stem(image: &[u8]) -> Vec<usize> {
    (0..image.len())
        .filter(|&i| image[i] > 0 && !(935..985).contains(&(i % 1920)))
        .collect()
}

#[test]
fn supports_stand_on_the_model_when_allowed() {
    let settings = SlaSettings {
        supports: true,
        ..coarse(0.1)
    };
    // Slab up to 2 mm, stem up to 12 mm, bar up to 16 mm.
    let plate_only = slice_ok(&t_on_slab(), &settings);
    assert_eq!(plate_only.stats.layers, 160);
    let images: Vec<Vec<u8>> = plate_only
        .layers
        .iter()
        .map(|l| decode_png(&l.png).2)
        .collect();
    // By default the arms above the slab get no supports.
    assert!(
        images[20..120]
            .iter()
            .all(|image| beside_stem(image).is_empty())
    );

    let on_model = SlaSettings {
        support_on_build_plate_only: false,
        ..settings
    };
    let print = slice_ok(&t_on_slab(), &on_model);
    let images: Vec<Vec<u8>> = print.layers.iter().map(|l| decode_png(&l.png).2).collect();
    // Under the bar (layer 119, 11.9 to 12 mm): tips on both arms.
    let tips = beside_stem(&images[119]);
    assert!(tips.iter().any(|&i| i % 1920 < 935), "left arm unsupported");
    assert!(
        tips.iter().any(|&i| i % 1920 >= 985),
        "right arm unsupported"
    );
    // The supports reach down to the slab (layer 20, 2 to 2.1 mm) and stand
    // on it with a foot as narrow as a tip; the pillar is wider.
    let feet = beside_stem(&images[20]).len();
    let pillars = beside_stem(&images[70]).len();
    assert!(feet > 0 && feet * 3 < pillars, "{feet} {pillars}");
    // Every layer between slab and bar holds the supports.
    assert!(
        images[20..120]
            .iter()
            .all(|image| !beside_stem(image).is_empty())
    );
    // The slab itself is unchanged.
    assert_eq!(print.layers[10].png, plate_only.layers[10].png);
    assert_eq!(
        manifest(&print)["settings"]["support_on_build_plate_only"],
        false
    );
}

#[test]
fn auto_orient_lays_the_t_flat() {
    let settings = SlaSettings {
        auto_orient: true,
        ..coarse(0.1)
    };
    // Upright the arms need 64 mm² of supports and the T is 14 mm tall;
    // lying on its 20 × 14 mm side it needs none and is 4 mm tall.
    let print = slice_ok(&t_shape(), &settings);
    let orientation = print.orientation.unwrap();
    assert_eq!(
        (orientation.rotate_x, orientation.rotate_y),
        (90.0, 0.0),
        "{orientation:?}"
    );
    assert_eq!(orientation.support_area, 0.0);
    assert_eq!(orientation.height, 4.0);
    assert_eq!(orientation.score, 40.0);
    assert_eq!(print.stats.layers, 40);
    let json = manifest(&print);
    assert_eq!(json["model_orientation"]["rotate_x"], 90.0);
    assert_eq!(json["settings"]["auto_orient"], true);
    assert_eq!(
        write_archive(&print).unwrap(),
        write_archive(&slice_ok(&t_shape(), &settings)).unwrap()
    );

    // A cube is best as it is: the same layers as without auto_orient.
    let cube = Mesh::cuboid(10.0, 10.0, 10.0);
    let turned = slice_ok(&cube, &settings);
    let orientation = turned.orientation.unwrap();
    assert_eq!((orientation.rotate_x, orientation.rotate_y), (0.0, 0.0));
    let plain = slice_ok(&cube, &coarse(0.1));
    assert!(plain.orientation.is_none());
    assert!(manifest(&plain).get("model_orientation").is_none());
    assert_eq!(turned.layers, plain.layers);

    // Raised on supports the bottom counts as overhang too: lying flat
    // would need 120 mm² of supports (score 160), tilted it needs less.
    let raised = SlaSettings {
        elevation: 2.0,
        supports: true,
        ..settings
    };
    let orientation = slice_ok(&t_shape(), &raised).orientation.unwrap();
    assert!(orientation.score < 160.0, "{orientation:?}");
    assert!(orientation.support_area < 120.0, "{orientation:?}");
}

#[test]
fn drain_holes_are_read_from_text() {
    let mut settings = SlaSettings::default();
    settings.set("drain_holes", "5,5,20,3; 1, 2, 3").unwrap();
    assert_eq!(
        settings.drain_holes,
        vec![
            DrainHole {
                at: [5.0, 5.0, 20.0],
                diameter: Some(3.0)
            },
            DrainHole {
                at: [1.0, 2.0, 3.0],
                diameter: None
            }
        ]
    );
    settings.validate().unwrap();
    for bad in ["1,2", "1,2,3,0", "1,2,3,4,5", "a,b,c", "1,2,inf"] {
        assert!(
            matches!(
                settings.clone().set("drain_holes", bad),
                Err(SlaError::OutOfRange { .. })
            ),
            "{bad}"
        );
    }
    settings.set("drain_holes", "").unwrap();
    assert!(settings.drain_holes.is_empty());
}

#[test]
fn drain_holes_go_where_the_user_wants_them() {
    let cube = Mesh::cuboid(20.0, 20.0, 20.0);
    // Raised on supports, as in `hollow_cube_has_walls_and_an_open_cavity`.
    let automatic = SlaSettings {
        hollow_wall: 2.0,
        elevation: 3.0,
        raft_thickness: 1.0,
        supports: true,
        ..coarse(0.2)
    };
    let auto_print = slice_ok(&cube, &automatic);
    // One 3 mm hole in the top, at x = y = 5 of the model.
    let mut wished = automatic.clone();
    wished.set("drain_holes", "5,5,20,3").unwrap();
    let mut warnings = Diagnostics::new();
    let print = slice(&cube, &wished, &mut warnings).unwrap();
    assert!(warnings.as_slice().is_empty(), "{:?}", warnings.as_slice());
    let around = (415, 545, 235, 365);
    let trapped = enclosed_volume(&print, around);
    assert!(trapped < 1.0, "{trapped} mm³ trapped");
    // The top layer lacks the 3 mm hole (177 pixels of 0.2 mm), the bottom
    // of the model (layer 20) keeps its floor: no automatic hole.
    let top = auto_print.layers[119].lit_pixels - print.layers[119].lit_pixels;
    assert!((140..220).contains(&top), "{top}");
    assert!(print.layers[20].lit_pixels > auto_print.layers[20].lit_pixels + 40);
    // Only the cavity's upper part is opened, nothing below the top wall:
    // inside, only the pillars that keep clear of a drain hole differ.
    let inside = print.layers[100]
        .lit_pixels
        .abs_diff(auto_print.layers[100].lit_pixels);
    assert!(inside < 200, "{inside}");
    assert_eq!(
        manifest(&print)["settings"]["drain_holes"][0]["diameter"],
        3.0
    );

    // A hole beside the model misses: warning, and the automatic hole
    // drains the cavity instead.
    let mut beside = automatic.clone();
    beside.set("drain_holes", "30,5,20").unwrap();
    let mut warnings = Diagnostics::new();
    let print = slice(&cube, &beside, &mut warnings).unwrap();
    assert!(
        warnings
            .as_slice()
            .iter()
            .any(|d| d.code == "sla.drain_hole_missed")
    );
    assert_eq!(
        print.layers.iter().map(|l| &l.png).collect::<Vec<_>>(),
        auto_print.layers.iter().map(|l| &l.png).collect::<Vec<_>>()
    );
}

#[test]
fn pwmx_holds_the_settings_and_every_layer_image() {
    let settings = SlaSettings {
        resolution_x: 400,
        resolution_y: 250,
        display_width: 20.0,
        display_height: 12.5,
        layer_height: 0.1,
        exposure_time: 2.5,
        bottom_exposure_time: 30.0,
        bottom_layers: 3,
        light_off_delay: 0.5,
        ..SlaSettings::default()
    };
    let mesh = Mesh::cuboid(8.0, 5.0, 1.0);
    let print = slice_ok(&mesh, &settings);
    let file = write_pwmx(&print, &mesh).unwrap();
    let u32_at = |at: usize| u32::from_le_bytes(file[at..at + 4].try_into().unwrap());
    let f32_at = |at: usize| f32::from_le_bytes(file[at..at + 4].try_into().unwrap());
    assert_eq!(&file[..12], b"ANYCUBIC\0\0\0\0");
    assert_eq!(&file[0x30..0x36], b"HEADER");
    assert_eq!(&file[0x90..0x97], b"PREVIEW");
    let layerdef = u32_at(0x24) as usize;
    assert_eq!(&file[layerdef..layerdef + 8], b"LAYERDEF");
    assert_eq!(u32_at(layerdef + 16) as usize, print.layers.len());
    assert_eq!(f32_at(0x40), 50.0);
    assert_eq!(f32_at(0x48), 2.5);
    assert_eq!(f32_at(0x4c), 0.5);
    assert_eq!(f32_at(0x54), 3.0);
    assert_eq!((u32_at(0x6c), u32_at(0x70)), (400, 250));
    // The images follow one another to the end of the file.
    let last = layerdef + 20 + 32 * (print.layers.len() - 1);
    assert_eq!((u32_at(last) + u32_at(last + 4)) as usize, file.len());
    for (index, layer) in print.layers.iter().enumerate() {
        let (_, _, pixels) = decode_png(&layer.png);
        let (_, _, levels) = pwmx::tests::read_layer(&file, index);
        let expected: Vec<u8> = pixels
            .iter()
            .map(|&p| ((u16::from(p) * 15 + 127) / 255) as u8)
            .collect();
        assert_eq!(levels, expected, "layer {index}");
        let exposure = f32_at(layerdef + 20 + 32 * index + 16);
        assert_eq!(f64::from(exposure), layer.exposure_time);
    }
    // The open archive is unchanged by the new setting.
    let plain = slice_ok(
        &mesh,
        &SlaSettings {
            light_off_delay: 1.0,
            ..settings
        },
    );
    assert_eq!(
        write_archive(&plain).unwrap(),
        write_archive(&print).unwrap()
    );
}

/// The `.pwmx` files of the user's printer in `corpus/` (not in the
/// repository) decode as this slicer writes them: every layer covers the
/// whole screen.
#[test]
#[ignore = "needs the .pwmx files in corpus/"]
fn pwmx_files_of_photon_workshop_decode() {
    let corpus = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../corpus");
    let mut seen = 0;
    for entry in std::fs::read_dir(corpus).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_none_or(|e| e != "pwmx") {
            continue;
        }
        let file = std::fs::read(&path).unwrap();
        let layerdef = u32::from_le_bytes(file[0x24..0x28].try_into().unwrap()) as usize;
        let count = u32::from_le_bytes(file[layerdef + 16..layerdef + 20].try_into().unwrap());
        for index in [0, count as usize / 2, count as usize - 1] {
            let (width, height, levels) = pwmx::tests::read_layer(&file, index);
            assert_eq!(levels.len(), (width * height) as usize, "{path:?} {index}");
        }
        seen += 1;
    }
    assert!(seen > 0);
}

#[test]
fn auto_orient_turns_about_the_vertical_axis_to_fit_the_screen() {
    // A flat bar longer than the screen is wide fits only turned.
    let bar = Mesh::cuboid(200.0, 10.0, 5.0);
    let settings = SlaSettings {
        auto_orient: true,
        ..SlaSettings::default()
    };
    let print = slice_ok(&bar, &settings);
    let turn = print.orientation.unwrap();
    assert_eq!((turn.rotate_x, turn.rotate_y), (0.0, 0.0));
    assert!(turn.rotate_z > 0.0, "{turn:?}");
    assert!((turn.height - 5.0).abs() < 1e-9);
    // Lying flat, it prints in 5 mm of layers instead of standing up.
    assert_eq!(print.layers.len(), 100);
}

#[test]
fn drain_holes_on_the_side_go_in_sideways() {
    let cube = Mesh::cuboid(20.0, 20.0, 20.0);
    let settings = SlaSettings {
        hollow_wall: 2.0,
        elevation: 3.0,
        raft_thickness: 1.0,
        supports: true,
        ..coarse(0.2)
    };
    let plain = slice_ok(&cube, &settings);
    // A 3 mm hole in the middle of the side at x = 0.
    let mut side = settings.clone();
    side.set("drain_holes", "0,10,10,3").unwrap();
    let mut warnings = Diagnostics::new();
    let print = slice(&cube, &side, &mut warnings).unwrap();
    assert!(warnings.as_slice().is_empty(), "{:?}", warnings.as_slice());
    let around = (415, 545, 235, 365);
    let trapped = enclosed_volume(&print, around);
    assert!(trapped < 1.0, "{trapped} mm³ trapped");
    // The layers through the middle of the hole lose the wall there; the
    // top and bottom walls stay whole (no automatic hole either).
    // Raft and elevation lift the model by 4 mm: its middle is layer 70.
    let middle = 70;
    assert!(print.layers[middle].lit_pixels < plain.layers[middle].lit_pixels);
    let last = plain.layers.len() - 1;
    assert!(print.layers[last].lit_pixels >= plain.layers[last].lit_pixels);
}
