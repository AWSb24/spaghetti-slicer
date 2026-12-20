//! Projects saved by the desktop app, sliced by the real binary.
#![allow(clippy::unwrap_used, missing_docs)]

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::AtomicBool;

use slicer_core::Mesh;
use slicer_fdm::Progress;
use slicer_profiles::Settings;
use slicer_ui::job::{SliceRequest, slice};
use slicer_ui::plate::{HeightRange, MeshTransform, Model, Placement, Plate, VolumeKind};
use slicer_ui::project::{ProjectInfo, ProjectSettings, load_project, save_project};
use slicer_ui::settings::{CommonSettings, SettingsFile, load_settings};
use slicer_ui::settings_list::SettingsEditor;

fn run(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_spaghetti-slicer"))
        .args(args)
        .output()
        .unwrap()
}

/// A fresh, empty directory for one test.
fn workdir(name: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(name);
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

/// Two plates as the app builds them: a turned block with settings of its
/// own, a modifier, a negative volume and a height range next to a scaled
/// copy of a second model on the first; a tall block on the second.
fn plates(settings: &Settings) -> [Plate; 2] {
    let mut first = Plate::default();
    first.add(
        Model::from_mesh("block", Mesh::cuboid(24.0, 16.0, 6.0)).unwrap(),
        settings,
    );
    first.items[0].placement = Placement {
        center: [80.0, 90.0],
        rotation_deg: 30.0,
        scale: 1.0,
    };
    first.set_overrides(
        0,
        BTreeMap::from([("wall_loops".to_owned(), "4".to_owned())]),
    );
    assert!(first.add_volume(
        0,
        VolumeKind::Modifier,
        "dense",
        Mesh::cuboid(8.0, 8.0, 6.0)
    ));
    first
        .set_volume_values(
            0,
            0,
            vec![("infill_density".to_owned(), "80".to_owned())],
            settings,
        )
        .unwrap();
    assert!(first.items[0].set_volume_transform(
        0,
        MeshTransform {
            offset: [-5.0, 0.0, 0.0],
            rotation_deg: [0.0, 0.0, 15.0],
            scale: 1.0,
        }
    ));
    assert!(first.add_volume(0, VolumeKind::Negative, "hole", Mesh::cuboid(3.0, 3.0, 8.0)));
    assert!(first.add_range(
        0,
        HeightRange {
            from: 3.0,
            to: 4.5,
            values: vec![("infill_density".to_owned(), "100".to_owned())],
        }
    ));
    first.add(
        Model::from_mesh("small", Mesh::cuboid(10.0, 10.0, 4.0)).unwrap(),
        settings,
    );
    first.items[1].placement = Placement {
        center: [140.0, 110.0],
        rotation_deg: -45.0,
        scale: 1.5,
    };
    let mut second = Plate::default();
    second.add(
        Model::from_mesh("tall", Mesh::cuboid(8.0, 8.0, 12.0)).unwrap(),
        settings,
    );
    [first, second]
}

/// The settings of the session: a settings file, the side panel, edits in
/// the list of all settings and override lines.
fn project_settings() -> ProjectSettings {
    let file = SettingsFile {
        name: "process.toml".into(),
        text: "layer_height = 0.24\n".into(),
    };
    let mut common =
        CommonSettings::from_settings(&load_settings(std::slice::from_ref(&file)).unwrap());
    common.infill_density = 25.0;
    common.wall_loops = 3;
    ProjectSettings {
        files: vec![(PathBuf::from("process.toml"), file)],
        common,
        edits: BTreeMap::from([("brim_width".to_owned(), "3".to_owned())]),
        overrides: "skirt_loops = 3\n".into(),
    }
}

/// Saves a project with the app's save code into `dir`.
fn saved_project(dir: &Path) -> PathBuf {
    let settings = project_settings();
    let current = settings.settings().unwrap();
    let [first, second] = plates(&current);
    let bytes = save_project(
        &[&first, &second],
        &settings,
        &ProjectInfo::default(),
        &current,
    )
    .unwrap();
    let path = dir.join("project.3mf");
    fs::write(&path, bytes).unwrap();
    path
}

/// The G-code of plate `index` (from 0) of the project at `path`, sliced
/// as the app does after opening it: settings from the files, the side
/// panel, the overrides and the list, then the plate's meshes and the
/// settings of its objects.
fn app_gcode(path: &Path, index: usize) -> String {
    app_gcode_with(path, index, |_| ())
}

/// [`app_gcode`] after `edit` changed the plate.
fn app_gcode_with(path: &Path, index: usize, edit: impl Fn(&mut Plate)) -> String {
    let (project, warnings) = load_project(&fs::read(path).unwrap()).unwrap();
    assert!(warnings.is_empty(), "{warnings:?}");
    let saved = project.settings;
    let files: Vec<SettingsFile> = saved.files.iter().map(|(_, f)| f.clone()).collect();
    let base = load_settings(&files).unwrap();
    let mut editor = SettingsEditor::default();
    editor.replace_edits(saved.edits.clone());
    let settings = editor
        .build(&base, &saved.common, &saved.overrides)
        .unwrap();
    let mut plate = project.plates[index].clone();
    edit(&mut plate);
    plate.check(&settings).unwrap();
    let request = SliceRequest {
        objects: plate.meshes(),
        own: plate.own_settings(&settings).unwrap(),
        keep_text: true,
        settings,
    };
    let result = slice(&request, &AtomicBool::new(false), &Progress::new()).unwrap();
    result.output.gcode
}

/// Slices `project` with the binary; the G-code, or the error report.
fn cli_gcode(project: &Path, extra: &[&str]) -> Result<String, serde_json::Value> {
    let output = project.with_extension("gcode");
    let mut args = vec![
        "slice",
        project.to_str().unwrap(),
        "-o",
        output.to_str().unwrap(),
        "--json",
    ];
    args.extend_from_slice(extra);
    let out = run(&args);
    if out.status.success() {
        Ok(fs::read_to_string(output).unwrap())
    } else {
        Err(serde_json::from_slice::<serde_json::Value>(&out.stderr).unwrap()["error"].clone())
    }
}

#[test]
fn a_project_slices_as_in_the_app() {
    let dir = workdir("project-app");
    let project = saved_project(&dir);
    let cli = cli_gcode(&project, &[]).unwrap();
    let app = app_gcode(&project, 0);
    assert!(cli == app, "the command line and the app disagree");
    // The project's settings, the list's edits and the override lines
    // reached the G-code.
    assert!(cli.contains("; skirt_loops = 3"), "settings dump");
    assert!(cli.contains("; brim_width = 3"), "settings dump");

    // --set goes over the project's settings.
    let set = cli_gcode(&project, &["--set", "skirt_loops=1"]).unwrap();
    assert!(set.contains("; skirt_loops = 1"));

    // Without the objects' settings, ranges and volumes the plate slices
    // differently, so they reached the command line too.
    let plain = app_gcode_with(&project, 0, |plate| {
        let item = &mut plate.items[0];
        item.overrides.clear();
        item.ranges.clear();
        item.volumes.clear();
    });
    assert!(plain != cli);
}

#[test]
fn another_plate_of_a_project_is_chosen_with_plate() {
    let dir = workdir("project-plate");
    let project = saved_project(&dir);
    let first = cli_gcode(&project, &["--plate", "1"]).unwrap();
    assert!(first == app_gcode(&project, 0), "plate 1 is the first");
    let second = cli_gcode(&project, &["--plate", "2"]).unwrap();
    assert!(
        second == app_gcode(&project, 1),
        "plate 2 differs from the app"
    );
    assert!(second != first);

    let error = cli_gcode(&project, &["--plate", "3"]).unwrap_err();
    assert_eq!(error["code"], "model.unknown_plate");
    assert_eq!(error["context"]["plate"], "3");
}

#[test]
fn a_project_is_sliced_alone_and_without_object_options() {
    let dir = workdir("project-alone");
    let project = saved_project(&dir);
    let stl = dir.join("cube.stl");
    fs::write(
        &stl,
        slicer_formats::write_stl_binary(&Mesh::cuboid(10.0, 10.0, 10.0)),
    )
    .unwrap();
    let error = cli_gcode(&project, &[stl.to_str().unwrap()]).unwrap_err();
    assert_eq!(error["code"], "project.with_models");

    let settings = dir.join("object.toml");
    fs::write(&settings, "wall_loops = 5\n").unwrap();
    let object = format!("--object=1:{}", settings.display());
    let error = cli_gcode(&project, &[&object]).unwrap_err();
    assert_eq!(error["code"], "project.with_object_settings");
}
