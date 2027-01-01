//! The window, laid out the way users of common desktop slicers know it:
//! a top bar with the file menu, the Prepare and Preview tabs and the slice
//! and export buttons; a side panel with printer, filament, objects and the
//! process settings in tabs; the plate in 3D with a toolbar over it, and in
//! the preview a layer slider on the right and a legend of the line types.
//! Messages show at the bottom right of the plate.

use slicer_ui::i18n::{Language, language, set_language, tr};
use std::collections::{BTreeMap, VecDeque};
use std::path::{Path, PathBuf};

use eframe::egui::{
    self, Align, Align2, Color32, FontId, Layout, Pos2, Rect, RichText, Sense, Stroke, Vec2,
};
use layer_panel::LayerPanel;
use paint_panel::PaintState;
use slicer_core::{Diagnostic, Dowels, Mesh, Severity};
use slicer_fdm::PathKind;
use slicer_gcode::Usage;
use slicer_profiles::Settings;
use slicer_ui::camera::CameraView;
use slicer_ui::filaments;
use slicer_ui::job::{
    CheckJob, LoadJob, OpenedFile, SliceJob, SliceRequest, SliceResult, encode_output,
    format_duration, gcode_text, object_usage_rows, with_output_extension,
};
use slicer_ui::paint::stroke;
use slicer_ui::plate::{
    Combine, Cut, HeightRange, Item, MODEL_EXTENSIONS, MeshTransform, Model, Placement, Plate,
    SCALE_RANGE, VolumeKind, bed_center, check_placement, face_normal, load_volume, placed_mesh,
};
use slicer_ui::plates::{self, Plates};
use slicer_ui::profiles::{
    ROLES, Setup, builtin_path, builtin_text, fit_processes, import_orca_files, preset_name,
    profile_name, replace_profiles, standard_process,
};
use slicer_ui::project::{
    Opened, Project, ProjectInfo, ProjectSettings, project_file_name, save_project,
    with_project_extension,
};
use slicer_ui::scene::{mesh_matrix, segment_owner};
use slicer_ui::settings::{CommonSettings, SettingsFile, load_settings};
use slicer_ui::settings_list::{PROCESS_TABS, SettingsEditor};
use slicer_ui::view::{
    ColorBy, GcodeIndex, gradient, kind_name, kinds_in, length_by_kind, mapped_line, path_color,
};

use crate::icons::{self, Icon};
use crate::platform;
use crate::settings_ui::{
    ProfileAction, ProfileKind, Profiles, filament_window, process_tabs, profile_window,
    progress_bar, settings_window, slot_button, slot_label, values_editor,
};
use crate::theme;
use crate::view3d::{Event, Mode, Scene, View3d};
use crate::wizard::{Wizard, WizardEnd};

mod calibrate;
mod device;
mod home_page;
mod layer_panel;
mod layer_plot;
mod paint_panel;
mod plate_panel;
mod printer_picker;
mod project_page;
mod project_picture;

use home_page::HomeAction;
use project_picture::RecentEntry;

/// How serious a message in the side panel is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Level {
    Info,
    Warning,
    Error,
}

/// A line in the message list.
#[derive(Debug, Clone)]
struct Note {
    level: Level,
    text: String,
    /// When it was first shown, in seconds of the window's clock.
    shown_at: Option<f64>,
}

impl From<&Diagnostic> for Note {
    fn from(diagnostic: &Diagnostic) -> Self {
        Self {
            level: match diagnostic.severity {
                Severity::Warning => Level::Warning,
                Severity::Error => Level::Error,
            },
            text: diagnostic.message.clone(),
            shown_at: None,
        }
    }
}

/// Seconds an information message stays on screen.
const INFO_SECONDS: f64 = 6.0;

/// What the central area shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tab {
    Home,
    Plate,
    Preview,
    Device,
    Project,
}

/// Seconds a plate must stay unchanged before it is checked, so that
/// dragging a model does not start a check in every frame.
const CHECK_DELAY: f64 = 0.5;

/// The check of the plate before slicing, for one state of the plate and
/// its settings.
struct PlateCheck {
    serial: u64,
    placements: Vec<Placement>,
    settings: Settings,
    /// When this state was first seen, in seconds of the window's clock.
    since: f64,
    /// Whether the check was started (in the browser it never runs).
    started: bool,
    job: Option<CheckJob>,
    /// Warnings, or the error that would stop the slice.
    outcome: Option<Result<Vec<Diagnostic>, Diagnostic>>,
}

/// A finished slice and what it was made from.
struct Sliced {
    result: SliceResult,
    /// Extruded length per line type, for the legend.
    lengths: Vec<(PathKind, f64)>,
    settings: Settings,
    placements: Vec<Placement>,
    serial: u64,
    /// Lines and layers of the G-code, for the G-code view; empty while the
    /// result carries no text (see [`App::ensure_gcode_text`]).
    gcode: GcodeIndex,
    /// What the slice was made with, to write the G-code text again when a
    /// preview-only result needs it.
    request: Option<SliceRequest>,
}

/// The steepest tilt of a cutting plane in degrees.
const CUT_TILT: f64 = 70.0;

/// The open cut dialog.
#[derive(Debug, Clone, Copy)]
struct CutDialog {
    /// The model to cut.
    index: usize,
    /// Height of the cut above the bed in millimetres, in the model's
    /// middle.
    height: f64,
    /// Tilt of the cutting plane around X and Y of the bed in degrees.
    tilt: [f64; 2],
    /// Keep the part below and the part above.
    keep: [bool; 2],
    /// Turn the upper part upside down.
    flip: bool,
    /// Holes for dowel pins in both cut faces, with pins to print.
    dowels: bool,
    /// Diameter of the dowel holes in millimetres.
    dowel_diameter: f64,
    /// Depth of each dowel hole in millimetres.
    dowel_depth: f64,
}

/// Which settings the Process section shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Scope {
    /// The process settings that apply to the whole plate.
    #[default]
    Global,
    /// The settings the selected object sets for itself.
    Object,
    /// The settings of the part, volume or height range chosen in the
    /// object list.
    Part,
}

/// What the object tree has selected for editing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TreeChoice {
    /// A part of an object.
    Part {
        /// The object on the plate.
        object: usize,
        /// The part of it.
        part: usize,
    },
    /// A modifier, negative volume, support blocker or enforcer.
    Volume {
        /// The object on the plate.
        object: usize,
        /// The volume of it.
        volume: usize,
    },
    /// A range of height with settings of its own.
    Range {
        /// The object on the plate.
        object: usize,
        /// The range of it.
        range: usize,
    },
}

impl TreeChoice {
    /// The object the choice belongs to.
    fn object(self) -> usize {
        match self {
            Self::Part { object, .. }
            | Self::Volume { object, .. }
            | Self::Range { object, .. } => object,
        }
    }
}

/// What a click or a button in the object tree asks the window to do.
#[derive(Debug, Clone, Copy)]
enum TreeAction {
    /// An object row was clicked; `command` is Ctrl or Cmd, `shift` Shift.
    Click {
        /// The object clicked.
        index: usize,
        /// Select it together with the others.
        command: bool,
        /// Select every object from the last click to this one.
        shift: bool,
    },
    /// Show the editor of a part, volume or range.
    Edit(TreeChoice),
    /// Give an object (or every selected object) a filament slot.
    SetExtruder {
        /// The object whose menu was used.
        object: usize,
        /// The slot counted from 0, or `None` for the parts' and file's own.
        extruder: Option<u32>,
    },
    /// Add a part from a file.
    AddPart(usize),
    /// Add a volume from a file.
    AddVolume(usize, VolumeKind),
    /// Add a box as a volume.
    AddBox(usize, VolumeKind),
    /// Add a height range, halfway up.
    AddRange(usize),
    /// Remove a part.
    RemovePart {
        /// The object on the plate.
        object: usize,
        /// The part of it.
        part: usize,
    },
    /// Remove a volume.
    RemoveVolume {
        /// The object on the plate.
        object: usize,
        /// The volume of it.
        volume: usize,
    },
    /// Remove a height range.
    RemoveRange {
        /// The object on the plate.
        object: usize,
        /// The range of it.
        range: usize,
    },
}

/// What is typed into the "Add text" area of the objects section, and how
/// big the letters become.
#[derive(Debug, Clone)]
struct TextDraft {
    /// The text to add; trimmed of spaces around it before it is used.
    text: String,
    /// Size of one pixel of the font, in millimetres.
    pixel: f64,
    /// Height the letters are raised, in millimetres.
    depth: f64,
}

impl Default for TextDraft {
    fn default() -> Self {
        Self {
            text: String::new(),
            pixel: 1.0,
            depth: 2.0,
        }
    }
}

/// The application state.
pub struct App {
    /// The plate shown; [`App::plates`] holds the others.
    plate: Plate,
    /// The other plates with their slices, and the steps of all plates
    /// that can be undone.
    plates: Plates<Sliced>,
    files: Vec<(PathBuf, SettingsFile)>,
    /// Settings from the files, before edits.
    base: Settings,
    common: CommonSettings,
    overrides: String,
    /// The settings to slice with, rebuilt every frame.
    current: Result<Settings, Diagnostic>,
    job: Option<SliceJob>,
    /// The request `job` runs, for the slice it gives.
    job_request: Option<SliceRequest>,
    /// The check of the plate before slicing, for its repair warnings and
    /// for errors that would stop the slice.
    check: Option<PlateCheck>,
    /// Models and projects still to be opened, see [`App::poll_load`].
    to_open: VecDeque<PathBuf>,
    /// The file being read in the background.
    loading: Option<(PathBuf, LoadJob)>,
    /// The plates still to slice after the running job, for "Slice all
    /// plates".
    queue: Vec<usize>,
    sliced: Option<Sliced>,
    /// The project file last opened or saved; Ctrl+S writes there without
    /// asking again.
    project_path: Option<PathBuf>,
    /// Shown layer, counted from 0.
    layer: usize,
    tab: Tab,
    notes: Vec<Note>,
    view3d: View3d,
    /// Whether the theme has been applied.
    themed: bool,
    /// Shipped profiles to pick from.
    profiles: Profiles,
    /// Edits in the list of all settings.
    editor: SettingsEditor,
    /// Whether the list of all settings is open.
    all_settings: bool,
    /// The open tab of the process settings.
    process_tab: usize,
    /// What is typed into the "Add text" area of the objects section.
    text_draft: TextDraft,
    /// Which settings the Process section shows.
    scope: Scope,
    /// Line types left out of the preview.
    hidden: Vec<PathKind>,
    /// Number of segments in every layer of the preview.
    segments: Vec<usize>,
    /// How many segments of the shown layer the preview draws; all if
    /// `None`.
    moves: Option<usize>,
    /// What the colours of the preview show.
    color_by: ColorBy,
    /// The model copied with Ctrl+C.
    clipboard: Option<Item>,
    /// The printer or filament dialog, if open.
    profile_dialog: Option<ProfileKind>,
    /// The printer the opened project of another slicer was saved for, to
    /// offer it; a project does not choose the printer itself.
    project_printer: Option<String>,
    /// Whether the filament slots and flush volumes are open.
    filament_window: bool,
    /// What is typed into the kind fields of the filament window, by slot.
    filament_drafts: BTreeMap<usize, String>,
    /// The built-in printers and materials chosen in the setup assistant.
    setup: Setup,
    /// The setup assistant, if open.
    wizard: Option<Wizard>,
    /// Whether the next click on a model picks the face to lay it on.
    face_mode: bool,
    /// Which handles a selected model shows.
    mode: Mode,
    /// The paint tool, while it is chosen.
    paint: Option<PaintState>,
    /// The measuring tool: the points picked so far (at most two) while it
    /// is on.
    measure: Option<Vec<[f64; 3]>>,
    /// The layer-height panel, while it is open.
    layers: Option<LayerPanel>,
    /// What is typed into the search of the printer list, while it is open.
    printer_search: Option<String>,
    /// The cut dialog, if open.
    cut: Option<CutDialog>,
    /// Whether the G-code view of the preview is unfolded.
    gcode_open: bool,
    /// The Calibration menu.
    calibrate: calibrate::Calibrate,
    /// What is typed into the settings of the selected object, and which
    /// object that is.
    object_editor: (Option<usize>, SettingsEditor),
    /// The part, volume or height range the object tree edits, if any.
    tree: Option<TreeChoice>,
    /// The object row clicked last, for selecting a range with Shift.
    last_row: Option<usize>,
    /// What is typed into the settings of the volume or range being
    /// edited, by setting name.
    drafts: BTreeMap<String, String>,
    /// The choice `drafts` belong to; they start afresh when it changes.
    draft_for: Option<TreeChoice>,
    /// The setting chosen to add to the volume or range being edited.
    new_key: String,
    /// Why the last change in the object tree failed.
    tree_error: Option<String>,
    /// The Device tab: printer address, key and the upload in progress.
    device: device::Device,
    /// What the project says about itself, shown on the Project tab.
    info: ProjectInfo,
    /// The projects opened or saved last, newest first, for the Home tab.
    recent: Vec<PathBuf>,
    /// What the Home tab shows of the recent projects, as far as read.
    recent_entries: BTreeMap<PathBuf, RecentEntry>,
    /// Whether the question about discarding the models of the plates is
    /// open, before a new project starts.
    confirm_new: bool,
}

impl App {
    /// A window with nothing loaded; `paths` are opened as if dropped onto
    /// it (models and `.toml` settings files). `storage` holds what the
    /// setup assistant chose and the settings files of the last run, which
    /// are used again unless `paths` contains settings files.
    pub fn new(paths: &[PathBuf], storage: Option<&dyn eframe::Storage>) -> Self {
        let stored = |key: &str| storage.and_then(|storage| storage.get_string(key));
        // The language chosen last, else the system's.
        let language = stored("language").or_else(platform::system_language);
        set_language(Language::from_code(language.as_deref().unwrap_or("en")));
        let setup = stored("setup").map_or_else(Setup::default, |text| Setup::from_text(&text));
        let last: Vec<PathBuf> = stored("files")
            .map(|text| text.lines().map(PathBuf::from).collect())
            .unwrap_or_default();
        let recent: Vec<PathBuf> = stored("recent")
            .map(|text| text.lines().map(PathBuf::from).collect())
            .unwrap_or_default();
        let base = Settings::default();
        let mut app = Self {
            plate: Plate::default(),
            plates: Plates::new(),
            files: Vec::new(),
            common: CommonSettings::from_settings(&base),
            current: Ok(base.clone()),
            base,
            overrides: String::new(),
            job: None,
            job_request: None,
            check: None,
            to_open: VecDeque::new(),
            loading: None,
            queue: Vec::new(),
            sliced: None,
            project_path: None,
            layer: 0,
            tab: if paths.is_empty() {
                Tab::Home
            } else {
                Tab::Plate
            },
            notes: Vec::new(),
            view3d: View3d::default(),
            themed: false,
            profiles: Profiles::find(),
            editor: SettingsEditor::default(),
            all_settings: false,
            process_tab: 0,
            text_draft: TextDraft::default(),
            scope: Scope::default(),
            hidden: Vec::new(),
            segments: Vec::new(),
            moves: None,
            color_by: ColorBy::LineType,
            clipboard: None,
            profile_dialog: None,
            project_printer: None,
            filament_window: false,
            filament_drafts: BTreeMap::new(),
            wizard: (!setup.done).then(|| Wizard::new(&setup)),
            face_mode: false,
            mode: Mode::default(),
            paint: None,
            measure: None,
            layers: None,
            printer_search: None,
            cut: None,
            gcode_open: true,
            calibrate: Default::default(),
            object_editor: (None, SettingsEditor::default()),
            tree: None,
            last_row: None,
            drafts: BTreeMap::new(),
            draft_for: None,
            new_key: String::new(),
            tree_error: None,
            device: device::Device::new(
                stored("device_target").unwrap_or_default(),
                stored("device_key").unwrap_or_default(),
                stored("device_start").is_none_or(|start| start == "true"),
            ),
            info: ProjectInfo::default(),
            recent,
            recent_entries: BTreeMap::new(),
            confirm_new: false,
            setup,
        };
        app.refresh_builtin();
        let given = paths.iter().any(|path| {
            path.extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("toml"))
        });
        if !given {
            // Files of the last run that are gone are left out.
            let readable: Vec<PathBuf> = last
                .into_iter()
                .filter(|path| read_text(path).is_ok())
                .collect();
            if !readable.is_empty() {
                app.read_settings_files(&readable);
            }
        }
        app.open_paths(paths);
        app
    }

    /// Lists the built-in profiles chosen in the setup assistant, with the
    /// processes for the nozzle of the current printer.
    fn refresh_builtin(&mut self) {
        self.profiles
            .set_builtin(self.setup.builtin(self.base.nozzle_diameter));
    }

    /// Takes over what the setup assistant chose. Without a printer in use
    /// yet, the first chosen printer is used, with the first material and
    /// the standard process.
    fn finish_setup(&mut self, end: WizardEnd) {
        let WizardEnd::Finish(setup) = end else {
            self.setup.done = true;
            return;
        };
        self.setup = setup;
        self.refresh_builtin();
        // A printer preset stands for the whole printer, so the assistant
        // leaves it alone.
        if self
            .files
            .iter()
            .any(|(path, _)| preset_name(path).is_some())
        {
            return;
        }
        let paths: Vec<PathBuf> = self.files.iter().map(|(path, _)| path.clone()).collect();
        let listing = self.profiles.listing();
        let choice = listing.choice_of(&paths);
        let Some(first) = self.setup.printers.first() else {
            return;
        };
        if choice[0].is_some() {
            return;
        }
        let nozzle = slicer_profiles::catalog::printer_by_id(first).map_or(0.4, |(_, n)| n);
        let mut new = vec![builtin_path(ROLES[0].1, first)];
        if let Some(material) = self.setup.materials.first() {
            new.push(builtin_path(ROLES[1].1, material));
        }
        new.push(standard_process(nozzle));
        let old = listing.chosen(&choice);
        self.read_settings_files(&replace_profiles(&paths, &old, &new));
        self.refresh_builtin();
    }

    /// Stores what the setup assistant chose and the settings files in use.
    fn store(&self, storage: &mut dyn eframe::Storage) {
        storage.set_string("setup", self.setup.to_text());
        storage.set_string("language", language().code().to_owned());
        let files: Vec<String> = self
            .files
            .iter()
            .map(|(path, _)| path.to_string_lossy().into_owned())
            .collect();
        storage.set_string("files", files.join("\n"));
        let recent: Vec<String> = self
            .recent
            .iter()
            .map(|path| path.to_string_lossy().into_owned())
            .collect();
        storage.set_string("recent", recent.join("\n"));
        let (address, key, start) = self.device.stored();
        storage.set_string("device_target", address.to_owned());
        storage.set_string("device_key", key.to_owned());
        storage.set_string("device_start", start.to_string());
    }

    fn note(&mut self, level: Level, text: impl Into<String>) {
        self.notes.push(Note {
            level,
            text: text.into(),
            shown_at: None,
        });
    }

    fn bed(&self) -> [f64; 2] {
        let settings = self.current.as_ref().unwrap_or(&self.base);
        [settings.bed_size_x, settings.bed_size_y]
    }

    /// Opens models and settings files, told apart by their extension.
    fn open_paths(&mut self, paths: &[PathBuf]) {
        let has = |path: &PathBuf, extension: &str| {
            path.extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case(extension))
        };
        let orca: Vec<&PathBuf> = paths.iter().filter(|path| has(path, "json")).collect();
        if !orca.is_empty() {
            self.import_orca(&orca);
        }
        let (settings, models): (Vec<&PathBuf>, Vec<&PathBuf>) = paths
            .iter()
            .filter(|path| !has(path, "json"))
            .partition(|path| has(path, "toml"));
        if !settings.is_empty() {
            let settings: Vec<PathBuf> = settings.into_iter().cloned().collect();
            self.add_settings_files(&settings);
        }
        self.to_open.extend(models.into_iter().cloned());
    }

    /// Converts Orca Slicer profiles (JSON) into one settings file, keeps it
    /// (on the desktop where the save dialog says, in the browser in
    /// memory) and uses it.
    fn import_orca(&mut self, paths: &[&PathBuf]) {
        let mut files = Vec::new();
        for path in paths {
            match platform::read_to_string(path) {
                Ok(text) => files.push((profile_name(path), text)),
                Err(e) => return self.note(Level::Error, format!("{}: {e}", path.display())),
            }
        }
        let imported = match import_orca_files(&files) {
            Ok(imported) => imported,
            Err(error) => return self.note(Level::Error, error.message),
        };
        let Some(path) = platform::save_path(&imported.name, "Settings", "toml") else {
            return;
        };
        if let Err(e) = platform::keep(&path, imported.toml.as_bytes()) {
            return self.note(Level::Error, format!("{}: {e}", path.display()));
        }
        self.note(Level::Info, format!("Imported {}", path.display()));
        for text in imported.notes {
            self.note(Level::Warning, text);
        }
        self.add_settings_files(&[path]);
    }

    /// Opens the files of `to_open` one after the other, in the order they
    /// were picked, since a project replaces what was opened before it.
    /// They are read in the background, so that a large one does not freeze
    /// the window; a model goes onto the plate shown when it is ready.
    fn poll_load(&mut self, ctx: &egui::Context) {
        // Not under the pointer while it drags, paints or cuts.
        if ctx.input(|input| input.pointer.any_down()) {
            return;
        }
        if let Some((path, job)) = &self.loading {
            let Some(opened) = job.try_result() else {
                return;
            };
            let path = path.clone();
            self.loading = None;
            self.show_opened(&path, opened);
            ctx.request_repaint();
        }
        while self.loading.is_none()
            && let Some(path) = self.to_open.pop_front()
        {
            match platform::read(&path) {
                Ok(bytes) => {
                    let notify = ctx.clone();
                    let job =
                        LoadJob::start(file_name(&path), bytes, move || notify.request_repaint());
                    self.loading = Some((path, job));
                }
                Err(e) => self.note(Level::Error, format!("{}: {e}", path.display())),
            }
            ctx.request_repaint();
        }
    }

    /// Puts a model that was read onto the plate or a project in place of
    /// the plates, or says why the file could not be read.
    fn show_opened(&mut self, path: &Path, opened: OpenedFile) {
        let name = file_name(path);
        let (opened, warnings) = match opened {
            Ok(opened) => opened,
            Err(error) => return self.note(Level::Error, format!("{name}: {}", error.message)),
        };
        match opened {
            Opened::Model(model) => {
                self.note(
                    Level::Info,
                    format!("Opened {name} ({} triangles)", model.mesh.triangles.len()),
                );
                let settings = self.current.as_ref().unwrap_or(&self.base);
                self.plate.add(model, settings);
                self.sliced = None;
                self.job = None;
                self.tab = Tab::Plate;
            }
            Opened::Project {
                project,
                own,
                printer,
            } => {
                self.project_printer = printer;
                self.show_project(path, &name, project, own);
            }
        }
        self.notes
            .extend(warnings.as_slice().iter().map(Note::from));
    }

    /// Replaces the plate and the settings with those of a project file.
    /// If its settings files cannot be used, the settings stay as they are.
    /// `own` is false for a project of Orca Slicer or Bambu Studio, whose
    /// file is not overwritten by Ctrl+S.
    fn show_project(&mut self, path: &Path, name: &str, project: Project, own: bool) {
        remember(&mut self.recent, path);
        self.recent_entries.remove(path);
        let settings = project.settings;
        self.info = project.info;
        self.use_settings_files(settings.files.clone());
        if self.files == settings.files {
            self.common = settings.common;
            self.editor.replace_edits(settings.edits);
            self.overrides = settings.overrides;
            self.current = self.editor.build(&self.base, &self.common, &self.overrides);
        }
        self.refresh_builtin();
        let serial = self.plate.serial + 1;
        let (plates, first) = Plates::from_plates(project.plates);
        self.plates = plates;
        self.plate = first;
        self.plate.serial = serial;
        self.view3d.forget_models();
        self.sliced = None;
        self.job = None;
        self.cut = None;
        self.face_mode = false;
        self.paint = None;
        self.tab = Tab::Plate;
        self.project_path = own.then(|| path.to_path_buf());
        let count: usize = self.plates.model_counts(&self.plate).iter().sum();
        let plates = self.plates.count();
        let kind = if own { "project" } else { "Orca/Bambu project" };
        let note = if own {
            format!("Opened {kind} {name} ({count} model(s) on {plates} plate(s))")
        } else {
            format!(
                "Opened {kind} {name} ({count} model(s) on {plates} plate(s)); its print settings were imported. Use Save project as… under another name to keep it"
            )
        };
        self.note(Level::Info, note);
    }

    /// The project settings as the window keeps them.
    fn project_settings(&self) -> ProjectSettings {
        ProjectSettings {
            files: self.files.clone(),
            common: self.common,
            edits: self.editor.edits().clone(),
            overrides: self.overrides.clone(),
        }
    }

    /// The settings the project is sliced with, for its picture; the defaults
    /// when the current ones do not build.
    fn thumbnail_settings(&self) -> Settings {
        self.current
            .as_ref()
            .cloned()
            .unwrap_or_else(|_| self.base.clone())
    }

    /// Asks where to save the plate and the settings as a project file.
    fn save_project_as(&mut self) {
        let model_name = self.plate.items.first().map_or("", |i| &i.model.name);
        let Some(path) = platform::save_path(&project_file_name(model_name), "3MF project", "3mf")
        else {
            return;
        };
        let path = PathBuf::from(with_project_extension(&path.to_string_lossy()));
        self.write_project(&path);
    }

    /// Writes the project to the file it was opened from or saved to last;
    /// asks where the first time.
    fn save_project_now(&mut self) {
        match self.project_path.clone() {
            Some(path) => self.write_project(&path),
            None => self.save_project_as(),
        }
    }

    /// Writes the plate and the settings to `path`, and remembers it for
    /// Ctrl+S.
    fn write_project(&mut self, path: &Path) {
        let settings = self.project_settings();
        let current = self.thumbnail_settings();
        let name = path.to_string_lossy().into_owned();
        let written = save_project(
            &self.plates.all(&self.plate),
            &settings,
            &self.info,
            &current,
        )
        .map_err(|e| e.message)
        .and_then(|bytes| platform::write(path, &bytes).map_err(|e| format!("{name}: {e}")));
        match written {
            Ok(()) => {
                self.project_path = Some(path.to_path_buf());
                remember(&mut self.recent, path);
                self.recent_entries.remove(path);
                self.note(Level::Info, format!("Saved project {name}"));
            }
            Err(text) => self.note(Level::Error, text),
        }
    }

    /// Reads one recent project not read yet: one a frame, so that large
    /// files do not stall the window all at once.
    fn load_recent_entry(&mut self, ctx: &egui::Context) {
        // The browser cannot reopen files, and lists none.
        if cfg!(target_arch = "wasm32") {
            return;
        }
        let missing = self
            .recent
            .iter()
            .find(|path| !self.recent_entries.contains_key(*path));
        if let Some(path) = missing {
            let entry = project_picture::read(ctx, path);
            self.recent_entries.insert(path.clone(), entry);
            ctx.request_repaint();
        }
    }

    /// Starts a new project, or asks first when models would be lost.
    fn request_new_project(&mut self) {
        if self.plates.model_counts(&self.plate).iter().sum::<usize>() > 0 {
            self.confirm_new = true;
        } else {
            self.new_project();
        }
    }

    /// Empties the plates and everything that belongs to the project.
    fn new_project(&mut self) {
        let serial = self.plate.serial + 1;
        self.plates = Plates::new();
        self.plate = Plate::default();
        self.plate.serial = serial;
        self.view3d.forget_models();
        self.sliced = None;
        self.job = None;
        self.queue.clear();
        self.to_open.clear();
        self.loading = None;
        self.check = None;
        self.cut = None;
        self.face_mode = false;
        self.paint = None;
        self.measure = None;
        self.layers = None;
        self.tree = None;
        self.reset_drafts(None);
        self.project_path = None;
        self.project_printer = None;
        self.info = ProjectInfo::default();
        self.confirm_new = false;
        self.tab = Tab::Plate;
    }

    /// Asks whether the models on the plates may be discarded.
    fn confirm_new_window(&mut self, ctx: &egui::Context) {
        if !self.confirm_new {
            return;
        }
        egui::Window::new(tr("New project"))
            .collapsible(false)
            .resizable(false)
            .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
            .show(ctx, |ui| {
                ui.label(tr(
                    "Discard the models on the plates? Unsaved changes are lost.",
                ));
                ui.horizontal(|ui| {
                    if ui.button(tr("Discard and start new")).clicked() {
                        self.new_project();
                    }
                    if ui.button(tr("Cancel")).clicked() {
                        self.confirm_new = false;
                    }
                });
            });
    }

    fn pick_project(&mut self, ctx: &egui::Context) {
        let paths = platform::pick_files(ctx, "3MF project", &["3mf"], false);
        self.open_paths(&paths);
    }

    /// Adds settings files after the ones already loaded. Nothing changes
    /// if one of them cannot be read or applied.
    fn add_settings_files(&mut self, paths: &[PathBuf]) {
        let mut all: Vec<PathBuf> = self.files.iter().map(|(path, _)| path.clone()).collect();
        all.extend_from_slice(paths);
        self.read_settings_files(&all);
    }

    /// Reads all settings files again, for changes made in an editor.
    /// Nothing changes if a file is gone or broken now.
    fn reload_settings_files(&mut self) {
        let all: Vec<PathBuf> = self.files.iter().map(|(path, _)| path.clone()).collect();
        self.read_settings_files(&all);
    }

    fn read_settings_files(&mut self, paths: &[PathBuf]) {
        let mut files = Vec::new();
        for path in fit_processes(paths) {
            match read_text(&path) {
                Ok(text) => files.push((
                    path.clone(),
                    SettingsFile {
                        name: file_name(&path),
                        text,
                    },
                )),
                Err(text) => {
                    self.note(Level::Error, text);
                    return;
                }
            }
        }
        self.use_settings_files(files);
        self.refresh_builtin();
    }

    fn use_settings_files(&mut self, files: Vec<(PathBuf, SettingsFile)>) {
        let list: Vec<SettingsFile> = files.iter().map(|(_, file)| file.clone()).collect();
        match load_settings(&list) {
            Ok(settings) => {
                // A model in the middle of the old bed goes to the middle of
                // the new one.
                let others = self.plates.others_mut().flat_map(|p| p.items.iter_mut());
                for item in self.plate.items.iter_mut().chain(others) {
                    if item.placement.center == bed_center(&self.base) {
                        item.placement.center = bed_center(&settings);
                    }
                }
                self.common = CommonSettings::from_settings(&settings);
                self.base = settings;
                self.files = files;
                // Models opened together with the files already go onto
                // the new bed.
                self.current = self.editor.build(&self.base, &self.common, &self.overrides);
                let names: Vec<&str> = list.iter().map(|f| f.name.as_str()).collect();
                if !names.is_empty() {
                    self.note(Level::Info, format!("Settings: {}", names.join(", ")));
                }
            }
            Err(error) => self.note(Level::Error, error.message),
        }
    }

    /// Keeps the check of the plate up to date: starts it once the plate
    /// has stayed unchanged for [`CHECK_DELAY`] and collects its result.
    fn poll_check(&mut self, ctx: &egui::Context) {
        let settings = match self.shown_plate_settings() {
            Some(settings)
                if !self.plate.items.is_empty() && self.plate.check(&settings).is_ok() =>
            {
                settings
            }
            _ => {
                self.check = None;
                return;
            }
        };
        let now = ctx.input(|input| input.time);
        let placements = self.plate.placements();
        let serial = self.plate.serial;
        let unchanged = self.check.as_ref().is_some_and(|check| {
            check.serial == serial && check.placements == placements && check.settings == settings
        });
        if !unchanged {
            self.check = Some(PlateCheck {
                serial,
                placements,
                settings,
                since: now,
                started: false,
                job: None,
                outcome: None,
            });
            ctx.request_repaint_after(std::time::Duration::from_secs_f64(CHECK_DELAY));
            return;
        }
        let due = self
            .check
            .as_ref()
            .is_some_and(|check| !check.started && now - check.since >= CHECK_DELAY);
        if due {
            let own = self.plate.own_settings(&settings);
            let Some(check) = &mut self.check else {
                return;
            };
            check.started = true;
            match own {
                // Placing large models for a check that never runs would
                // only hold up the page.
                Ok(_) if !CheckJob::AVAILABLE => {}
                Ok(own) => {
                    let request = SliceRequest {
                        objects: self.plate.meshes(),
                        settings,
                        own,
                        keep_text: false,
                    };
                    let ctx = ctx.clone();
                    check.job = CheckJob::start(request, move || ctx.request_repaint());
                }
                Err(error) => check.outcome = Some(Err(error)),
            }
        } else if let Some(check) = self.check.as_ref().filter(|check| !check.started) {
            let remaining = (CHECK_DELAY - (now - check.since)).max(0.0);
            ctx.request_repaint_after(std::time::Duration::from_secs_f64(remaining));
        }
        if let Some(check) = &mut self.check
            && let Some(outcome) = check.job.as_ref().and_then(CheckJob::try_result)
        {
            check.outcome = Some(outcome);
            check.job = None;
        }
    }

    /// The result of the check, if it was made for the plate and settings
    /// as they are now.
    fn check_outcome(&self) -> Option<&Result<Vec<Diagnostic>, Diagnostic>> {
        self.check
            .as_ref()
            .filter(|check| {
                check.serial == self.plate.serial
                    && check.placements == self.plate.placements()
                    && self.shown_plate_settings().as_ref() == Some(&check.settings)
            })
            .and_then(|check| check.outcome.as_ref())
    }

    /// The settings the plate shown prints with: the project's with the
    /// plate's own values over them; `None` while they cannot be built.
    fn shown_plate_settings(&self) -> Option<Settings> {
        let settings = self.current.as_ref().ok()?;
        Some(self.plate.apply(settings))
    }

    /// The name of the file being opened, if any.
    fn opening(&self) -> Option<String> {
        self.loading.as_ref().map(|(path, _)| file_name(path))
    }

    /// Why slicing is not possible now, if it is not.
    fn slice_blocker(&self) -> Option<String> {
        // What it holds would end the slice when it arrives.
        if let Some(name) = self.opening() {
            return Some(format!("{} {name}…", tr("Opening")));
        }
        let settings = match &self.current {
            Ok(settings) => settings,
            Err(error) if !self.plate.items.is_empty() => return Some(error.message.clone()),
            Err(_) => &self.base,
        };
        if let Err(error) = self.plate.check(&self.plate.apply(settings)) {
            return Some(error.message);
        }
        match self.check_outcome() {
            Some(Err(error)) => Some(error.message.clone()),
            _ => None,
        }
    }

    fn start_slice(&mut self, ctx: &egui::Context) {
        let Some(settings) = self.shown_plate_settings() else {
            return;
        };
        let own = match self.plate.own_settings(&settings) {
            Ok(own) => own,
            Err(error) => {
                self.note(Level::Error, error.message);
                return;
            }
        };
        let request = SliceRequest {
            objects: self.plate.meshes(),
            settings,
            own,
            // The open G-code view shows the text with the preview. Plates
            // sliced one after the other are not all looked at.
            keep_text: self.gcode_open && self.queue.is_empty(),
        };
        let request = self.calibrated(request);
        self.job_request = Some(request.clone());
        let ctx = ctx.clone();
        self.job = Some(SliceJob::start(request, move || ctx.request_repaint()));
    }

    /// Slices every plate with models, one after the other, beginning with
    /// the first; plates whose slice is current are kept.
    fn slice_all(&mut self, ctx: &egui::Context) {
        self.queue = (self
            .plates
            .model_counts(&self.plate)
            .into_iter()
            .enumerate())
        .filter(|&(_, count)| count > 0)
        .map(|(index, _)| index)
        .rev()
        .collect();
        self.slice_next(ctx);
    }

    /// Shows the next plate of the queue that needs slicing and starts it;
    /// plates that cannot be sliced are named and passed over.
    fn slice_next(&mut self, ctx: &egui::Context) {
        // A file being opened ends the slices when it arrives, and belongs
        // on the plate shown now.
        if self.opening().is_some() {
            if !self.queue.is_empty() {
                self.queue.clear();
                self.note(Level::Info, tr("Slicing cancelled"));
            }
            return;
        }
        while let Some(index) = self.queue.pop() {
            self.show_plate(index);
            if self.slice_is_current() {
                continue;
            }
            if let Some(blocker) = self.slice_blocker() {
                self.note(
                    Level::Warning,
                    format!("Plate {} not sliced: {blocker}", index + 1),
                );
                continue;
            }
            self.start_slice(ctx);
            return;
        }
    }

    fn poll_job(&mut self, ctx: &egui::Context) {
        let Some(outcome) = self.job.as_ref().and_then(SliceJob::try_result) else {
            return;
        };
        let elapsed = self.job.as_ref().map(SliceJob::elapsed).unwrap_or_default();
        self.job = None;
        match outcome {
            Ok(result) => {
                let result = self.finish_calibration(result);
                self.note(
                    Level::Info,
                    format!(
                        "Sliced {} layers in {:.1} s",
                        result.output.stats.layers,
                        elapsed.as_secs_f64()
                    ),
                );
                self.notes.extend(result.warnings.iter().map(Note::from));
                if let Some(settings) = self.shown_plate_settings() {
                    self.moves = None;
                    // The first slice with several filaments opens in their
                    // colours, as in Orca Slicer.
                    if self.sliced.is_none() && result.output.stats.extruders.len() > 1 {
                        self.color_by = ColorBy::Filament;
                    }
                    self.sliced = Some(Sliced {
                        gcode: GcodeIndex::new(&result.output.gcode),
                        request: self.job_request.take(),
                        lengths: length_by_kind(&result.toolpaths.layers),
                        result,
                        settings,
                        placements: self.plate.placements(),
                        serial: self.plate.serial,
                    });
                    self.layer = self.top_layer();
                    self.tab = Tab::Preview;
                    self.view3d.clear_toolpaths();
                    self.upload_paths();
                }
                self.slice_next(ctx);
            }
            Err(error) if error.code == "slicing.cancelled" => {
                self.queue.clear();
                self.note(Level::Info, tr("Slicing cancelled"));
            }
            Err(error) => {
                self.queue.clear();
                self.notes.push(Note::from(&error));
            }
        }
    }

    /// Whether the shown slice was made from the current model, placement
    /// and settings.
    fn slice_is_current(&self) -> bool {
        self.sliced.as_ref().is_some_and(|sliced| {
            sliced.serial == self.plate.serial
                && sliced.placements == self.plate.placements()
                && self.shown_plate_settings().as_ref() == Some(&sliced.settings)
        })
    }

    /// Writes the G-code text of the shown slice again if it is a preview
    /// without one, and indexes it for the G-code view. Done in the calling
    /// thread, once per slice, when the view, a save or the device page
    /// first needs the text. A slice made while the view is open brings it.
    fn ensure_gcode_text(&mut self) {
        let Some(sliced) = &mut self.sliced else {
            return;
        };
        if !sliced.result.output.gcode.is_empty() {
            return;
        }
        let Some(request) = &sliced.request else {
            return;
        };
        let stop = std::sync::atomic::AtomicBool::new(false);
        match gcode_text(
            &sliced.result.toolpaths,
            request,
            &stop,
            &slicer_fdm::Progress::new(),
        ) {
            Ok(text) => {
                sliced.gcode = GcodeIndex::new(&text);
                sliced.result.output.gcode = text;
            }
            Err(error) => self.notes.push(Note::from(&error)),
        }
    }

    fn save(&mut self, gcode_3mf: bool) {
        let Some(sliced) = &self.sliced else {
            return;
        };
        let model_name = self.plate.items.first().map_or("model", |i| &i.model.name);
        let (label, extension) = if gcode_3mf {
            ("Bambu Lab project", "gcode.3mf")
        } else {
            ("G-code", "gcode")
        };
        let suggested = plates::output_name(
            model_name,
            self.plates.current() + 1,
            self.plates.count(),
            gcode_3mf,
        );
        let Some(path) = platform::save_path(&suggested, label, extension) else {
            return;
        };
        let path = PathBuf::from(with_output_extension(&path.to_string_lossy(), gcode_3mf));
        let name = path.to_string_lossy().into_owned();
        // Plain G-code of a preview slice goes to the file layer by layer,
        // without a complete text, where the platform has files.
        if !gcode_3mf
            && sliced.result.output.gcode.is_empty()
            && let Some(request) = &sliced.request
            && let Some(file) = platform::create(&path)
        {
            let streamed = file
                .map_err(|e| format!("{name}: {e}"))
                .and_then(|mut file| {
                    let stop = std::sync::atomic::AtomicBool::new(false);
                    slicer_ui::job::write_gcode_stream(
                        &sliced.result.toolpaths,
                        request,
                        &stop,
                        &slicer_fdm::Progress::new(),
                        &mut file,
                    )
                    .map_err(|e| e.message)?;
                    std::io::Write::flush(&mut file).map_err(|e| format!("{name}: {e}"))
                });
            match streamed {
                Ok(()) => self.note(Level::Info, format!("Saved {name}")),
                Err(text) => self.note(Level::Error, text),
            }
            return;
        }
        self.ensure_gcode_text();
        let Some(sliced) = &self.sliced else {
            return;
        };
        let objects = self.plate.meshes();
        let written = encode_output(&sliced.result.output, &sliced.settings, &objects, &name)
            .map_err(|e| e.message)
            .and_then(|bytes| platform::write(&path, &bytes).map_err(|e| format!("{name}: {e}")));
        match written {
            Ok(()) => self.note(Level::Info, format!("Saved {name}")),
            Err(text) => self.note(Level::Error, text),
        }
    }

    fn handle_dropped_files(&mut self, ctx: &egui::Context) {
        let dropped = platform::opened_files(ctx);
        if !dropped.is_empty() {
            self.open_paths(&dropped);
        }
    }

    /// A collapsible section head of the side panel: icon and title on a
    /// lighter strip across the panel, with a chevron at the right edge.
    /// Returns whether the section is open; a click on the strip toggles it.
    /// A closed section shows `summary` beside its title, so one can still
    /// see what is selected.
    fn section_head(ui: &mut egui::Ui, icon: Icon, title: &str, summary: &str) -> bool {
        let id = ui.make_persistent_id(("section", title));
        let mut open = ui.data_mut(|d| d.get_persisted::<bool>(id)).unwrap_or(true);
        let title = tr(title);
        let width = ui.available_width();
        let (rect, response) = ui.allocate_exact_size(Vec2::new(width, 30.0), Sense::click());
        if response.clicked() {
            open = !open;
            ui.data_mut(|d| d.insert_persisted(id, open));
        }
        if response.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        let painter = ui.painter();
        // Reach the panel edges, past the panel's inner margin.
        let strip = rect.expand2(Vec2::new(8.0, 0.0));
        painter.rect_filled(strip, 0.0, theme::HEADER);
        if response.hovered() {
            painter.rect_filled(strip, 0.0, Color32::from_white_alpha(8));
        }
        let icon_rect = Rect::from_center_size(
            Pos2::new(rect.left() + 9.0, rect.center().y),
            Vec2::splat(16.0),
        );
        icons::paint(painter, icon_rect, icon, theme::ACCENT);
        let heading =
            painter.layout_no_wrap(title.to_owned(), FontId::proportional(14.0), theme::TEXT);
        let title_width = heading.size().x;
        painter.galley(
            Pos2::new(rect.left() + 26.0, rect.center().y - heading.size().y / 2.0),
            heading,
            theme::TEXT,
        );
        // Chevron at the right edge: down when open, right when closed.
        let (cx, cy, h) = (rect.right() - 12.0, rect.center().y, 4.0);
        let points = if open {
            vec![
                Pos2::new(cx - h, cy - h * 0.5),
                Pos2::new(cx + h, cy - h * 0.5),
                Pos2::new(cx, cy + h * 0.5),
            ]
        } else {
            vec![
                Pos2::new(cx - h * 0.5, cy - h),
                Pos2::new(cx + h * 0.5, cy),
                Pos2::new(cx - h * 0.5, cy + h),
            ]
        };
        painter.add(egui::Shape::convex_polygon(
            points,
            theme::TEXT_WEAK,
            Stroke::NONE,
        ));
        if !open && !summary.is_empty() {
            let start = rect.left() + 26.0 + title_width + 10.0;
            let clip = Rect::from_min_max(
                Pos2::new(start, rect.top()),
                Pos2::new(rect.right() - 22.0, rect.bottom()),
            );
            painter.with_clip_rect(clip).text(
                Pos2::new(start, rect.center().y),
                Align2::LEFT_CENTER,
                summary,
                FontId::proportional(12.0),
                theme::TEXT_WEAK,
            );
        }
        ui.add_space(4.0);
        open
    }

    /// Printer, filament and process with their profiles, the process
    /// settings in tabs, and the settings files behind them.
    fn side_panel(&mut self, ui: &mut egui::Ui) {
        let paths: Vec<PathBuf> = self.files.iter().map(|(path, _)| path.clone()).collect();
        let mut action = None;
        let shown = self.current.clone().unwrap_or_else(|_| self.base.clone());
        let printer_summary = if self.base.printer_preset.is_empty() {
            format!(
                "{} mm · {:.0} × {:.0}",
                self.base.nozzle_diameter, self.base.bed_size_x, self.base.bed_size_y
            )
        } else {
            self.base.printer_preset.clone()
        };
        let filament_summary = format!("×{}", filaments::count(&shown));
        let objects_summary = self.plate.items.len().to_string();
        let process_summary = format!("{} mm", shown.layer_height);
        let mut remove = None;

        if let Some(name) = self.project_printer.clone()
            && self.base.printer_preset != name
        {
            ui.colored_label(
                ui.visuals().warn_fg_color,
                tr("The project was saved for {}. Without it the filament changes of that printer are missing.")
                    .replace("{}", &name),
            );
            ui.horizontal(|ui| {
                if ui.button(tr("Use this printer")).clicked() {
                    self.read_settings_files(&[slicer_ui::profiles::preset_path(&name)]);
                    self.project_printer = None;
                }
                if ui.button(tr("Keep mine")).clicked() {
                    self.project_printer = None;
                }
            });
            ui.add_space(6.0);
        }

        if Self::section_head(ui, Icon::Printer, "Printer", &printer_summary) {
            ui.horizontal(|ui| {
                if let Some(chosen) = self.profiles.combo(ui, &paths, 0, 32.0) {
                    action = Some(chosen);
                }
                if icons::button(ui, Icon::Process, 24.0, "Edit printer settings", false).clicked()
                {
                    self.profile_dialog = Some(ProfileKind::Printer);
                }
            });
            if !self.base.printer_preset.is_empty() {
                ui.label(RichText::new(&self.base.printer_preset).strong());
            }
            if ui
                .button(tr("All printers…"))
                .on_hover_text(tr("Search all printers"))
                .clicked()
            {
                self.printer_search = Some(String::new());
            }
            let base = &self.base;
            ui.label(
                RichText::new(format!(
                    "Nozzle {} mm · Bed {:.0} × {:.0} × {:.0} mm",
                    base.nozzle_diameter, base.bed_size_x, base.bed_size_y, base.max_print_height
                ))
                .small()
                .color(theme::TEXT_WEAK),
            );
            ui.add_space(6.0);
        }

        if Self::section_head(ui, Icon::Filament, "Filament", &filament_summary) {
            ui.horizontal(|ui| {
                if let Some(chosen) = self.profiles.combo(ui, &paths, 1, 32.0) {
                    action = Some(chosen);
                }
                if icons::button(ui, Icon::Process, 24.0, "Edit filament settings", false).clicked()
                {
                    self.profile_dialog = Some(ProfileKind::Filament);
                }
            });
            let settings = self.current.clone().unwrap_or_else(|_| self.base.clone());
            let usage = self.plate.extruder_usage();
            ui.horizontal_wrapped(|ui| {
                for index in 0..filaments::count(&settings) {
                    let used = usage.get(index).copied().unwrap_or(0);
                    if slot_button(ui, &settings, index, used).clicked() {
                        self.filament_window = true;
                    }
                }
                if ui
                    .small_button(tr("Filaments…"))
                    .on_hover_text(tr("Colours, kinds, filament slots and flush volumes"))
                    .clicked()
                {
                    self.filament_window = true;
                }
            });
            let slots = filaments::count(&settings);
            ui.label(
                RichText::new(if slots == 1 {
                    tr("1 filament slot · flush volumes only with several").to_owned()
                } else {
                    tr("{} filament slots · flush volumes between them")
                        .replace("{}", &slots.to_string())
                })
                .small()
                .color(theme::TEXT_WEAK),
            );
            ui.add_space(6.0);
        }

        if Self::section_head(ui, Icon::Objects, "Objects", &objects_summary) {
            self.objects(ui);
            ui.add_space(6.0);
        }

        let plate_summary = if self.plate.name.is_empty() {
            (self.plates.current() + 1).to_string()
        } else {
            self.plate.name.clone()
        };
        if Self::section_head(ui, Icon::Arrange, "Plate", &plate_summary) {
            self.plate_panel(ui, &shown);
            ui.add_space(6.0);
        }

        if Self::section_head(ui, Icon::Process, "Process", &process_summary) {
            ui.horizontal(|ui| {
                ui.selectable_value(&mut self.scope, Scope::Global, tr("Global"));
                ui.selectable_value(&mut self.scope, Scope::Object, tr("Object"));
                ui.selectable_value(&mut self.scope, Scope::Part, tr("Part"));
            });
            ui.add_space(2.0);
            match self.scope {
                Scope::Global => {
                    if let Some(chosen) = self.profiles.combo(ui, &paths, 2, 0.0) {
                        action = Some(chosen);
                    }
                    ui.add_space(2.0);
                    let current = match &self.current {
                        Ok(settings) => settings,
                        Err(_) => &self.base,
                    };
                    process_tabs(
                        ui,
                        &mut self.process_tab,
                        &mut self.editor,
                        &self.base,
                        &mut self.common,
                        &self.overrides,
                        current,
                    );
                    if self.process_tab == PROCESS_TABS.len() - 1 {
                        ui.add_space(6.0);
                        ui.label(tr("More settings, one key = value per line:"));
                        ui.add(
                            egui::TextEdit::multiline(&mut self.overrides)
                                .hint_text(tr("brim_width = 5\nnozzle_temp = 220"))
                                .desired_rows(3)
                                .desired_width(f32::INFINITY)
                                .font(egui::TextStyle::Monospace),
                        );
                    }
                    if let Err(error) = &self.current {
                        ui.colored_label(ui.visuals().error_fg_color, &error.message);
                    }
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        let edits = self.editor.edit_count();
                        let label = if edits == 0 {
                            tr("All settings…").to_owned()
                        } else {
                            format!("All settings… ({edits} edited)")
                        };
                        if ui
                            .button(label)
                            .on_hover_text(tr(
                                "Every setting with search, also printer and filament values",
                            ))
                            .clicked()
                        {
                            self.all_settings = !self.all_settings;
                        }
                    });

                    egui::CollapsingHeader::new(format!("Settings files ({})", self.files.len()))
                        .id_salt("settings_files")
                        .show(ui, |ui| {
                            for (index, (path, file)) in self.files.iter().enumerate() {
                                ui.horizontal(|ui| {
                                    if ui.small_button(tr("Remove")).clicked() {
                                        remove = Some(index);
                                    }
                                    ui.label(&file.name)
                                        .on_hover_text(path.display().to_string());
                                });
                            }
                            ui.horizontal(|ui| {
                                if ui
                                    .small_button(tr("Add file…"))
                                    .on_hover_text(tr(
                                        "Settings in TOML; later files override earlier ones",
                                    ))
                                    .clicked()
                                {
                                    self.pick_settings_files(ui.ctx());
                                }
                                if !self.files.is_empty() && ui.small_button(tr("Reload")).clicked()
                                {
                                    self.reload_settings_files();
                                }
                            });
                            if let Some(chosen) = self.profiles.tools(ui) {
                                action = Some(chosen);
                            }
                        });
                }
                Scope::Object => {
                    if self.plate.selected.is_some() {
                        self.object_settings(ui);
                    } else {
                        ui.label(
                            RichText::new(tr("Select an object to edit its own settings."))
                                .small()
                                .color(theme::TEXT_WEAK),
                        );
                    }
                }
                Scope::Part => {
                    if self.tree.is_some() {
                        self.child_editor(ui, &shown);
                    } else {
                        ui.label(
                            RichText::new(tr(
                                "Select a part, volume or height range in the object list.",
                            ))
                            .small()
                            .color(theme::TEXT_WEAK),
                        );
                    }
                }
            }
        }
        if let Some(index) = remove {
            let mut files = self.files.clone();
            files.remove(index);
            self.use_settings_files(files);
        }
        match action {
            Some(ProfileAction::Use { old, new }) => {
                self.read_settings_files(&replace_profiles(&paths, &old, &new));
            }
            Some(ProfileAction::Imported { path, notes }) => {
                self.note(Level::Info, format!("Imported {}", path.display()));
                for text in notes {
                    self.note(Level::Warning, text);
                }
                self.add_settings_files(&[path]);
            }
            Some(ProfileAction::Error(text)) => self.note(Level::Error, text),
            None => {}
        }
    }

    /// Says that a change of the model merges its parts and drops its
    /// volumes, which were placed against the old shape.
    fn note_shape_change(&mut self, index: usize) {
        let (parts, volumes) = self.plate.items.get(index).map_or((0, 0), |item| {
            (item.parts.len().saturating_sub(1), item.volumes.len())
        });
        if parts > 0 || volumes > 0 {
            self.note(
                Level::Warning,
                format!(
                    "Changing the shape merged the object's parts and removed its volumes, which were placed against the old shape (parts merged: {parts}, volumes removed: {volumes})"
                ),
            );
        }
    }

    /// Mirrors the selected model along axis 0 (X), 1 (Y) or 2 (Z) of the
    /// bed.
    fn mirror_selected(&mut self, axis: usize) {
        if let Some(index) = self.plate.selected
            && let Some(item) = self.plate.items.get(index)
        {
            let model = item.model.mirrored(axis, item.placement.rotation_deg);
            self.note_shape_change(index);
            self.plate.set_model(index, model);
        }
    }

    /// Chooses the handles of the selected model; choosing the current mode
    /// again shows all of them. A mode other than that puts the other tools
    /// away, which would take the drag.
    fn toggle_mode(&mut self, mode: Mode) {
        self.mode = if self.mode == mode { Mode::All } else { mode };
        if self.mode != Mode::All {
            self.face_mode = false;
            self.paint = None;
            self.cut = None;
            self.measure = None;
        }
    }

    /// Turns the selected model so that it prints with the least overhang
    /// and the most contact with the bed.
    fn orient_selected(&mut self) {
        if let Some(index) = self.plate.selected
            && let Some(item) = self.plate.items.get(index)
        {
            let model = item.model.laid_on(item.model.best_down());
            self.note_shape_change(index);
            self.plate.set_model(index, model);
            self.note(Level::Info, tr("Turned the model for the least overhang"));
        }
    }

    /// Opens the cut dialog for the selected model, halfway up.
    fn open_cut(&mut self) {
        if let Some(index) = self.plate.selected
            && let Some(item) = self.plate.items.get(index)
        {
            self.face_mode = false;
            self.paint = None;
            self.cut = Some(CutDialog {
                index,
                height: item.model.size[2] * item.placement.scale / 2.0,
                tilt: [0.0, 0.0],
                keep: [true, true],
                flip: false,
                dowels: false,
                dowel_diameter: 5.0,
                dowel_depth: 8.0,
            });
        }
    }

    /// The cut dialog: height, which parts to keep, and whether the upper
    /// part is turned upside down.
    fn cut_window(&mut self, ctx: &egui::Context, canvas: Rect) {
        let Some(mut dialog) = self.cut else {
            return;
        };
        // Another model selected, or this one gone: the dialog is done.
        let item = self.plate.items.get(dialog.index);
        let Some(item) = item.filter(|_| self.plate.selected == Some(dialog.index)) else {
            self.cut = None;
            return;
        };
        let name = item.model.name.clone();
        let item_scale = item.placement.scale;
        let top = item.model.size[2] * item_scale;
        let (mut apply, mut close) = (false, false);
        egui::Window::new(tr("Cut"))
            .id(egui::Id::unique("cut_window"))
            .collapsible(false)
            .resizable(false)
            .pivot(Align2::RIGHT_TOP)
            .default_pos(canvas.right_top() + Vec2::new(-16.0, 56.0))
            .show(ctx, |ui| {
                ui.label(RichText::new(&name).strong());
                ui.horizontal(|ui| {
                    ui.label(tr("Height"));
                    ui.add(
                        egui::Slider::new(&mut dialog.height, 0.0..=top)
                            .suffix(" mm")
                            .max_decimals(2),
                    );
                });
                for (axis, name) in ["Tilt X", "Tilt Y"].into_iter().enumerate() {
                    ui.horizontal(|ui| {
                        ui.label(name);
                        ui.add(
                            egui::Slider::new(&mut dialog.tilt[axis], -CUT_TILT..=CUT_TILT)
                                .suffix("°")
                                .max_decimals(1),
                        );
                    });
                }
                ui.checkbox(&mut dialog.keep[1], tr("Keep upper part"));
                ui.add_enabled(
                    dialog.keep[1],
                    egui::Checkbox::new(&mut dialog.flip, tr("Turn it upside down")),
                );
                ui.checkbox(&mut dialog.keep[0], tr("Keep lower part"));
                let both = dialog.keep == [true, true];
                ui.add_enabled(
                    both,
                    egui::Checkbox::new(&mut dialog.dowels, tr("Dowel holes and pins")),
                )
                .on_hover_text(tr(
                    "Holes in both cut faces and a pin for each pair, placed in front of the model",
                ));
                if both && dialog.dowels {
                    ui.horizontal(|ui| {
                        ui.label(tr("Diameter"));
                        ui.add(
                            egui::DragValue::new(&mut dialog.dowel_diameter)
                                .range(1.0..=20.0)
                                .speed(0.1)
                                .suffix(" mm"),
                        );
                        ui.label(tr("Depth"));
                        ui.add(
                            egui::DragValue::new(&mut dialog.dowel_depth)
                                .range(1.0..=40.0)
                                .speed(0.1)
                                .suffix(" mm"),
                        );
                    });
                }
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    let can = dialog.keep.iter().any(|&k| k)
                        && dialog.height > 0.0
                        && dialog.height < top;
                    let cut = egui::Button::new(RichText::new(tr("Cut")).color(Color32::WHITE))
                        .fill(theme::ACCENT);
                    apply = ui.add_enabled(can, cut).clicked();
                    close = ui.button(tr("Cancel")).clicked();
                });
            });
        self.cut = Some(dialog);
        if apply {
            let settings = self.current.as_ref().unwrap_or(&self.base).clone();
            self.note_shape_change(dialog.index);
            let dowels = dialog.dowels.then_some(Dowels {
                diameter: dialog.dowel_diameter,
                depth: dialog.dowel_depth,
            });
            // The plate works in the model's own size.
            let scale = item_scale.max(1e-6);
            let dowels = dowels.map(|d| Dowels {
                diameter: d.diameter / scale,
                depth: d.depth / scale,
            });
            let cut = Cut {
                height: dialog.height,
                tilt: dialog.tilt,
                keep: dialog.keep,
                flip_upper: dialog.flip,
                dowels,
            };
            match self.plate.cut(dialog.index, cut, &settings) {
                Some(pins) => {
                    self.note(
                        Level::Info,
                        format!("Cut {name} at {:.2} mm", dialog.height),
                    );
                    if dialog.dowels && dialog.keep == [true, true] && pins == 0 {
                        self.note(
                            Level::Warning,
                            "The cut face has no room for a dowel hole with its wall",
                        );
                    } else if pins > 0 {
                        self.note(Level::Info, format!("{pins} dowel holes, pins added"));
                    }
                }
                None => self.note(Level::Warning, tr("Nothing to keep at that height")),
            }
            close = true;
        }
        if close {
            self.cut = None;
        }
    }

    /// The G-code of the shown layer at the bottom left of the preview, with
    /// the line of the last shown move marked.
    fn gcode_view(&mut self, ctx: &egui::Context, canvas: Rect) {
        if self.gcode_open {
            self.ensure_gcode_text();
        }
        let Some(sliced) = &self.sliced else {
            return;
        };
        let gcode = &sliced.result.output.gcode;
        let index = &sliced.gcode;
        let count = self.segments.get(self.layer).copied().unwrap_or(0);
        let fraction = match self.moves {
            Some(shown) if count > 0 => shown as f64 / count as f64,
            _ => 1.0,
        };
        // The line the writer printed the last shown segment with; the
        // estimate for a slice without a map, or before the first segment.
        let mapped = sliced.result.map.as_ref().and_then(|map| {
            let segment = self.moves.unwrap_or(count).checked_sub(1)?;
            let layer = sliced.result.toolpaths.layers.get(self.layer)?;
            let (path, in_path) = segment_owner(layer, &self.hidden, segment)?;
            mapped_line(map, self.layer, path, in_path)
        });
        let current = mapped.unwrap_or_else(|| index.line_at(self.layer, fraction));
        let mut open = self.gcode_open;
        egui::Area::new(egui::Id::unique("gcode_view"))
            // Right of the view buttons, above the moves slider; the legend
            // takes the top right.
            .pivot(Align2::LEFT_BOTTOM)
            .fixed_pos(canvas.left_bottom() + Vec2::new(72.0, -48.0))
            .show(ctx, |ui| {
                egui::Frame::new()
                    .fill(theme::POPUP)
                    .corner_radius(4)
                    .inner_margin(8)
                    .show(ui, |ui| {
                        let title = if open { "G-code  ⏷" } else { "G-code  ⏵" };
                        if ui
                            .add(
                                egui::Label::new(RichText::new(title).strong())
                                    .sense(Sense::click()),
                            )
                            .on_hover_text(tr("Show or hide the G-code of this layer"))
                            .clicked()
                        {
                            open = !open;
                        }
                        if !open {
                            return;
                        }
                        ui.set_width(320.0);
                        let first = current.saturating_sub(5);
                        let last = (first + 12).min(index.len());
                        for n in first..last {
                            let line = index.line(gcode, n);
                            let text: String = line.chars().take(44).collect();
                            let text = RichText::new(format!("{:>7}  {text}", n + 1))
                                .monospace()
                                .size(11.0);
                            let text = if n == current {
                                text.color(Color32::WHITE)
                                    .background_color(theme::ACCENT_DARK)
                            } else {
                                text.color(theme::TEXT)
                            };
                            ui.label(text);
                        }
                    });
            });
        self.gcode_open = open;
    }

    /// Lays model `index` on its triangle `triangle`.
    fn lay_on_face(&mut self, index: usize, triangle: usize) {
        self.face_mode = false;
        self.plate.select_only(index);
        if let Some(item) = self.plate.items.get(index)
            && let Some(normal) = face_normal(&item.model.mesh, triangle)
        {
            let model = item.model.laid_on(normal);
            self.note_shape_change(index);
            self.plate.set_model(index, model);
        }
    }

    /// Saves the settings of the open printer or filament dialog as a
    /// profile file and lists it with the profiles.
    fn save_profile(&mut self) {
        let (Some(kind), Ok(settings)) = (self.profile_dialog, &self.current) else {
            return;
        };
        let name = match kind {
            ProfileKind::Printer => "my-printer.toml",
            ProfileKind::Filament => "my-filament.toml",
        };
        let Some(path) = platform::save_path(name, "Settings", "toml") else {
            return;
        };
        let text = settings.to_toml_keys(&kind.keys());
        match platform::write(&path, text.as_bytes()) {
            Ok(()) => {
                self.note(Level::Info, format!("Saved {}", path.display()));
                self.profiles.rescan();
            }
            Err(e) => self.note(Level::Error, format!("{}: {e}", path.display())),
        }
    }

    fn pick_models(&mut self, ctx: &egui::Context) {
        let paths = platform::pick_files(ctx, "Models", &MODEL_EXTENSIONS, true);
        self.to_open.extend(paths);
    }

    fn pick_settings_files(&mut self, ctx: &egui::Context) {
        let paths = platform::pick_files(ctx, "Settings", &["toml"], true);
        if !paths.is_empty() {
            self.add_settings_files(&paths);
        }
    }

    /// The models on the plate with their parts, volumes and height
    /// ranges, and the placement of the selected one. Clicking selects,
    /// Ctrl-click adds or removes, Shift-click selects a range.
    fn objects(&mut self, ui: &mut egui::Ui) {
        let mut add_text = false;
        egui::CollapsingHeader::new(tr("Add text"))
            .id_salt("add_text")
            .show(ui, |ui| {
                ui.add(egui::TextEdit::singleline(&mut self.text_draft.text).hint_text(tr("Text")));
                ui.horizontal(|ui| {
                    ui.label(tr("Pixel size"));
                    ui.add(
                        egui::DragValue::new(&mut self.text_draft.pixel)
                            .range(0.2..=5.0)
                            .speed(0.1)
                            .suffix(" mm"),
                    );
                    ui.label(tr("Depth"));
                    ui.add(
                        egui::DragValue::new(&mut self.text_draft.depth)
                            .range(0.2..=50.0)
                            .speed(0.2)
                            .suffix(" mm"),
                    );
                });
                let ready = !self.text_draft.text.trim().is_empty();
                let button = egui::Button::new(tr("Add"));
                if ui.add_enabled(ready, button).clicked() {
                    add_text = true;
                }
            });
        if add_text {
            let name = self.text_draft.text.trim().to_owned();
            let mesh = slicer_core::text::text_mesh(
                &self.text_draft.text,
                self.text_draft.pixel,
                self.text_draft.depth,
            );
            match Model::from_mesh(name.clone(), mesh) {
                Ok(model) => {
                    let settings = self.current.as_ref().unwrap_or(&self.base);
                    self.plate.add(model, settings);
                    self.sliced = None;
                    self.job = None;
                    self.tab = Tab::Plate;
                    self.note(Level::Info, format!("Added text {name}"));
                }
                Err(diagnostic) => self.note(Level::Error, diagnostic.message),
            }
        }
        if self.plate.items.is_empty() {
            ui.label(
                RichText::new(tr(
                    "Drop model files (STL, 3MF, OBJ, AMF, SVG) here, or add them with + above the plate.",
                ))
                .small()
                .color(theme::TEXT_WEAK),
            );
            return;
        }
        let settings = self.current.clone().unwrap_or_else(|_| self.base.clone());
        let bed = self.bed();
        let (mut command, mut shift) = (false, false);
        ui.input(|i| {
            command = i.modifiers.command || i.modifiers.ctrl;
            shift = i.modifiers.shift;
        });
        let mut action = None;
        let mut rows = Vec::new();
        for (index, item) in self.plate.items.iter().enumerate() {
            let (s, size) = (item.placement.scale, item.model.size);
            let text = format!(
                "{}   {:.1} × {:.1} × {:.1} mm",
                item.model.name,
                size[0] * s,
                size[1] * s,
                size[2] * s
            );
            // Models with settings of their own are marked.
            let own = !item.overrides.is_empty();
            let text = if own { format!("{text}   ✱") } else { text };
            let id = ui.make_persistent_id(("object", index));
            let mut state = egui::collapsing_header::CollapsingState::load_with_default_open(
                ui.ctx(),
                id,
                self.plate.is_selected(index),
            );
            if self.plate.is_selected(index) && !state.is_open() {
                state.set_open(true);
            }
            let header = state.show_header(ui, |ui| {
                let row = ui.selectable_label(self.plate.is_selected(index), &text);
                let row = if own {
                    row.on_hover_text(tr("Has settings of its own"))
                } else {
                    row
                };
                if row.clicked() {
                    action = Some(TreeAction::Click {
                        index,
                        command,
                        shift,
                    });
                }
                if row.secondary_clicked() {
                    action = Some(TreeAction::Click {
                        index,
                        command: false,
                        shift: false,
                    });
                }
                let count = settings.extruder_count.max(1);
                let shown = item
                    .extruder
                    .map_or_else(|| "auto".to_owned(), |slot| format!("T{}", slot + 1));
                egui::ComboBox::from_id_salt(("object_filament", index))
                    .width(58.0)
                    .selected_text(RichText::new(shown).small())
                    .show_ui(ui, |ui| {
                        if ui
                            .selectable_label(item.extruder.is_none(), tr("From parts or file"))
                            .clicked()
                            && item.extruder.is_some()
                        {
                            action = Some(TreeAction::SetExtruder {
                                object: index,
                                extruder: None,
                            });
                        }
                        for slot in 0..count {
                            if ui
                                .selectable_label(
                                    item.extruder == Some(slot),
                                    slot_label(&settings, slot as usize),
                                )
                                .clicked()
                                && item.extruder != Some(slot)
                            {
                                action = Some(TreeAction::SetExtruder {
                                    object: index,
                                    extruder: Some(slot),
                                });
                            }
                        }
                    })
                    .response
                    .on_hover_text(tr("Filament for the whole object; parts can differ"));
                row
            });
            let (_toggle, response, _body) = header.body(|ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(tr("Parts")).small().color(theme::TEXT_WEAK));
                    if ui
                        .small_button("+")
                        .on_hover_text(tr("Add a part from a file"))
                        .clicked()
                    {
                        action = Some(TreeAction::AddPart(index));
                    }
                });
                for part in 0..item.part_count() {
                    let chosen = self.tree
                        == Some(TreeChoice::Part {
                            object: index,
                            part,
                        });
                    let extruder = item
                        .part_extruder(part)
                        .map_or_else(|| "auto".to_owned(), |e| format!("T{}", e + 1));
                    let text = format!("{}   ({extruder})", item.part_name(part).unwrap_or("Part"));
                    ui.horizontal(|ui| {
                        if ui.selectable_label(chosen, text).clicked() {
                            action = Some(TreeAction::Edit(TreeChoice::Part {
                                object: index,
                                part,
                            }));
                        }
                        if item.part_count() > 1
                            && ui.small_button("×").on_hover_text(tr("Remove")).clicked()
                        {
                            action = Some(TreeAction::RemovePart {
                                object: index,
                                part,
                            });
                        }
                    });
                }
                for kind in [
                    VolumeKind::Modifier,
                    VolumeKind::Negative,
                    VolumeKind::SupportBlocker,
                    VolumeKind::SupportEnforcer,
                ] {
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(tr(kind.label()))
                                .small()
                                .color(theme::TEXT_WEAK),
                        );
                        if ui
                            .small_button("+")
                            .on_hover_text(format!(
                                "Add a {} from a file",
                                kind.label().to_lowercase()
                            ))
                            .clicked()
                        {
                            action = Some(TreeAction::AddVolume(index, kind));
                        }
                        if ui
                            .small_button("⬜")
                            .on_hover_text(tr("Add a box"))
                            .clicked()
                        {
                            action = Some(TreeAction::AddBox(index, kind));
                        }
                    });
                    for (volume, entry) in item.volumes.iter().enumerate() {
                        if entry.kind != kind {
                            continue;
                        }
                        ui.horizontal(|ui| {
                            let chosen = self.tree
                                == Some(TreeChoice::Volume {
                                    object: index,
                                    volume,
                                });
                            if ui.selectable_label(chosen, &entry.name).clicked() {
                                action = Some(TreeAction::Edit(TreeChoice::Volume {
                                    object: index,
                                    volume,
                                }));
                            }
                            if ui.small_button("×").on_hover_text(tr("Remove")).clicked() {
                                action = Some(TreeAction::RemoveVolume {
                                    object: index,
                                    volume,
                                });
                            }
                        });
                    }
                }
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(tr("Height ranges"))
                            .small()
                            .color(theme::TEXT_WEAK),
                    );
                    if ui
                        .small_button("+")
                        .on_hover_text(tr("Add a range from half the height up"))
                        .clicked()
                    {
                        action = Some(TreeAction::AddRange(index));
                    }
                });
                for (range, entry) in item.ranges.iter().enumerate() {
                    ui.horizontal(|ui| {
                        let chosen = self.tree
                            == Some(TreeChoice::Range {
                                object: index,
                                range,
                            });
                        let mark = if entry.values.is_empty() {
                            ""
                        } else {
                            "   ✱"
                        };
                        let text = format!("{:.1} – {:.1} mm{mark}", entry.from, entry.to);
                        if ui.selectable_label(chosen, text).clicked() {
                            action = Some(TreeAction::Edit(TreeChoice::Range {
                                object: index,
                                range,
                            }));
                        }
                        if ui.small_button("×").on_hover_text(tr("Remove")).clicked() {
                            action = Some(TreeAction::RemoveRange {
                                object: index,
                                range,
                            });
                        }
                    });
                }
                ui.add_space(2.0);
            });
            rows.push(response.inner);
        }
        for (index, row) in rows.into_iter().enumerate() {
            if self.plate.is_selected(index) {
                row.context_menu(|ui| self.object_menu(ui));
            }
        }
        if let Some(action) = action {
            self.tree_action(action, ui.ctx());
        }
        let (mut mirror, mut orient) = (None, false);
        let Some(item) = self.plate.selected_mut() else {
            return;
        };
        let size = item.model.size;
        let placement = &mut item.placement;
        egui::Grid::new("placement")
            .num_columns(2)
            .spacing([10.0, 4.0])
            .show(ui, |ui| {
                for (label, axis) in [("X", 0), ("Y", 1)] {
                    ui.label(label);
                    ui.add(
                        egui::DragValue::new(&mut placement.center[axis])
                            .speed(0.5)
                            .range(0.0..=bed[axis])
                            .suffix(" mm"),
                    );
                    ui.end_row();
                }
                ui.label(tr("Rotation"));
                ui.add(
                    egui::DragValue::new(&mut placement.rotation_deg)
                        .speed(1.0)
                        .range(-360.0..=360.0)
                        .suffix("°"),
                );
                ui.end_row();
                ui.label(tr("Scale"));
                let mut percent = placement.scale * 100.0;
                let (min, max) = SCALE_RANGE;
                if ui
                    .add(
                        egui::DragValue::new(&mut percent)
                            .speed(1.0)
                            .range(min * 100.0..=max * 100.0)
                            .suffix(" %"),
                    )
                    .changed()
                {
                    placement.scale = percent / 100.0;
                }
                ui.end_row();
                // Sizes scale all axes together.
                ui.label(tr("Size"));
                ui.horizontal(|ui| {
                    for axis in 0..3 {
                        let original = size[axis].max(1e-6);
                        let mut mm = original * placement.scale;
                        if ui
                            .add(
                                egui::DragValue::new(&mut mm)
                                    .speed(0.5)
                                    .max_decimals(2)
                                    .range(original * min..=original * max),
                            )
                            .on_hover_text(["X in mm", "Y in mm", "Z in mm"][axis])
                            .changed()
                        {
                            placement.scale = mm / original;
                        }
                    }
                });
                ui.end_row();
            });
        ui.horizontal(|ui| {
            ui.label(tr("Mirror"));
            for (axis, name) in ["X", "Y", "Z"].into_iter().enumerate() {
                if ui
                    .small_button(name)
                    .on_hover_text(format!("Mirror along {name}"))
                    .clicked()
                {
                    mirror = Some(axis);
                }
            }
            ui.add_space(8.0);
            orient = ui
                .small_button(tr("Auto orient"))
                .on_hover_text(tr("Turn the model for the least overhang"))
                .clicked();
        });
        if let Some(axis) = mirror {
            self.mirror_selected(axis);
        }
        if orient {
            self.orient_selected();
        }
    }

    /// Carries out what the object tree asked for.
    fn tree_action(&mut self, action: TreeAction, ctx: &egui::Context) {
        match action {
            TreeAction::Click {
                index,
                command,
                shift,
            } => {
                if command {
                    self.plate.toggle_selected(index);
                } else if shift {
                    match self.last_row {
                        Some(from) => self.plate.select_range(from, index),
                        None => self.plate.select_only(index),
                    }
                } else {
                    self.plate.select_only(index);
                }
                self.last_row = Some(index);
                self.tree = None;
                self.reset_drafts(None);
                self.scope = Scope::Object;
            }
            TreeAction::Edit(choice) => {
                self.tree = Some(choice);
                self.reset_drafts(Some(choice));
                self.scope = Scope::Part;
            }
            TreeAction::SetExtruder { object, extruder } => {
                // Changing one object of a selection changes them all.
                let targets = if self.plate.is_selected(object) {
                    self.plate.selected_indices()
                } else {
                    vec![object]
                };
                let mut changed = false;
                for index in targets {
                    changed |= self.plate.set_object_extruder(index, extruder);
                }
                if changed {
                    self.sliced = None;
                    let used = match extruder {
                        Some(slot) => format!("filament {}", slot + 1),
                        None => "its parts' and file's filaments".to_owned(),
                    };
                    self.note(Level::Info, format!("Objects print with {used}"));
                }
            }
            TreeAction::AddPart(index) => {
                for (name, mesh) in self.load_meshes(ctx) {
                    if self.plate.add_part(index, &name, mesh) {
                        self.sliced = None;
                        self.note(Level::Info, tr("Added the part to the object").to_owned());
                    }
                }
            }
            TreeAction::AddVolume(index, kind) | TreeAction::AddBox(index, kind) => {
                let name = kind.label().to_lowercase();
                let boxed = matches!(action, TreeAction::AddBox(..));
                let mut added = false;
                if boxed {
                    let mesh = Mesh::cuboid(10.0, 10.0, 10.0);
                    added = self.plate.add_volume(index, kind, &name, mesh);
                } else {
                    for (name, mesh) in self.load_meshes(ctx) {
                        added |= self.plate.add_volume(index, kind, &name, mesh);
                    }
                }
                if added {
                    self.sliced = None;
                } else if !boxed {
                    self.tree_error = Some(format!(
                        "The object takes no more {}s (at most {}).",
                        name,
                        kind.limit()
                    ));
                }
            }
            TreeAction::AddRange(index) => {
                let Some(item) = self.plate.items.get(index) else {
                    return;
                };
                let height = item.model.size[2] * item.placement.scale;
                let range = HeightRange::new(height / 2.0, height.max(0.2));
                if self.plate.add_range(index, range) {
                    let range = self.plate.items[index].ranges.len() - 1;
                    self.tree = Some(TreeChoice::Range {
                        object: index,
                        range,
                    });
                    self.reset_drafts(self.tree);
                    self.sliced = None;
                }
            }
            TreeAction::RemovePart { object, part } => {
                if self.plate.remove_part(object, part) {
                    self.sliced = None;
                }
                self.tree = None;
                self.reset_drafts(None);
            }
            TreeAction::RemoveVolume { object, volume } => {
                if self.plate.remove_volume(object, volume) {
                    self.sliced = None;
                }
                self.tree = None;
                self.reset_drafts(None);
            }
            TreeAction::RemoveRange { object, range } => {
                if self.plate.remove_range(object, range) {
                    self.sliced = None;
                }
                self.tree = None;
                self.reset_drafts(None);
            }
        }
    }

    /// Reads the meshes chosen in a file dialog, in their own coordinates;
    /// empty if none is chosen.
    fn load_meshes(&mut self, ctx: &egui::Context) -> Vec<(String, Mesh)> {
        let mut meshes = Vec::new();
        for path in platform::pick_files(ctx, "Models", &MODEL_EXTENSIONS, true) {
            let name = file_name(&path);
            let bytes = match platform::read(&path) {
                Ok(bytes) => bytes,
                Err(e) => {
                    self.note(Level::Error, format!("{}: {e}", path.display()));
                    continue;
                }
            };
            match load_volume(&bytes) {
                Ok((mesh, warnings)) => {
                    self.notes
                        .extend(warnings.as_slice().iter().map(Note::from));
                    meshes.push((name, mesh));
                }
                Err(error) => self.note(Level::Error, format!("{name}: {}", error.message)),
            }
        }
        meshes
    }

    /// Clears what is typed and starts afresh for `choice`.
    fn reset_drafts(&mut self, choice: Option<TreeChoice>) {
        self.drafts.clear();
        self.new_key.clear();
        self.draft_for = choice;
        self.tree_error = None;
    }

    /// The editor of the part, volume or range the tree has selected.
    fn child_editor(&mut self, ui: &mut egui::Ui, settings: &Settings) {
        let Some(choice) = self.tree else {
            return;
        };
        if self.draft_for != Some(choice) {
            self.reset_drafts(Some(choice));
        }
        let object = choice.object();
        if object >= self.plate.items.len() {
            self.tree = None;
            return;
        }
        ui.separator();
        match choice {
            TreeChoice::Part { part, .. } => self.part_editor(ui, object, part, settings),
            TreeChoice::Volume { volume, .. } => self.volume_editor(ui, object, volume, settings),
            TreeChoice::Range { range, .. } => self.range_editor(ui, object, range, settings),
        }
        if let Some(error) = self.tree_error.clone() {
            ui.colored_label(ui.visuals().error_fg_color, error);
        }
    }

    /// The settings the selected model sets for itself, folded away until
    /// opened.
    /// The extruder and size of a part, and its button to remove it.
    fn part_editor(&mut self, ui: &mut egui::Ui, object: usize, part: usize, settings: &Settings) {
        let Some((name, extruder, triangles, last, object_slot, mut transform)) =
            self.plate.items.get(object).and_then(|item| {
                let name = item.part_name(part)?.to_owned();
                // Only the part's own slot; without one it follows the
                // object and the mesh, which the menu names as "Object's or
                // the file's".
                Some((
                    name,
                    item.parts.get(part).and_then(|part| part.extruder),
                    item.parts
                        .get(part)
                        .map_or(item.model.mesh.triangles.len(), |p| p.mesh.triangles.len()),
                    item.part_count() < 2,
                    item.extruder,
                    item.part_transform(part).unwrap_or_default(),
                ))
            })
        else {
            self.tree = None;
            return;
        };
        ui.label(RichText::new(format!("Part: {name}")).strong());
        let count = settings.extruder_count.max(1);
        ui.horizontal(|ui| {
            ui.label(tr("Prints with"));
            let shown = extruder.map_or_else(
                || tr("Object's or the file's").to_owned(),
                |slot| slot_label(settings, slot as usize),
            );
            egui::ComboBox::from_id_salt("part_extruder")
                .selected_text(shown)
                .show_ui(ui, |ui| {
                    if ui
                        .selectable_label(extruder.is_none(), tr("Object's or the file's filament"))
                        .clicked()
                        && extruder.is_some()
                    {
                        self.plate.set_part_extruder(object, part, None);
                    }
                    for slot in 0..count {
                        if ui
                            .selectable_label(
                                extruder == Some(slot),
                                slot_label(settings, slot as usize),
                            )
                            .clicked()
                            && extruder != Some(slot)
                        {
                            self.plate.set_part_extruder(object, part, Some(slot));
                        }
                    }
                });
            if let Some(slot) = object_slot {
                ui.weak(format!("object: T{}", slot + 1));
            }
        });
        ui.label(
            RichText::new(format!("{triangles} triangles"))
                .small()
                .color(theme::TEXT_WEAK),
        );
        ui.separator();
        if transform_editor(ui, "part_transform", &mut transform) {
            self.plate.set_part_transform(object, part, transform);
        }
        if !last
            && ui
                .button(tr("Remove part"))
                .on_hover_text(tr("Removes its triangles from the object"))
                .clicked()
        {
            self.plate.remove_part(object, part);
            self.tree = None;
            self.reset_drafts(None);
        }
    }

    /// The settings inside a modifier, and its button to remove it.
    fn volume_editor(
        &mut self,
        ui: &mut egui::Ui,
        object: usize,
        volume: usize,
        settings: &Settings,
    ) {
        let Some(entry) = self
            .plate
            .items
            .get(object)
            .and_then(|item| item.volumes.get(volume))
        else {
            self.tree = None;
            return;
        };
        let (name, kind, values, mut transform) = (
            entry.name.clone(),
            entry.kind,
            entry.values.clone(),
            entry.transform,
        );
        ui.label(RichText::new(format!("{}: {name}", tr(kind.label()))).strong());
        ui.separator();
        if transform_editor(ui, "volume_transform", &mut transform) {
            self.plate.set_volume_transform(object, volume, transform);
        }
        ui.separator();
        if slicer_ui::settings_list::volume_keys(kind).is_empty() {
            ui.label(
                RichText::new(tr(
                    "Its volume is taken out of the object, or keeps supports away from it.",
                ))
                .small()
                .color(theme::TEXT_WEAK),
            );
        } else {
            let defaults = settings.values();
            if let Some(next) = values_editor(
                ui,
                "volume",
                slicer_ui::settings_list::volume_keys(kind),
                &values,
                &defaults,
                &mut self.drafts,
                &mut self.new_key,
            ) {
                match self.plate.set_volume_values(object, volume, next, settings) {
                    Ok(_) => self.tree_error = None,
                    Err(error) => self.tree_error = Some(error.message),
                }
            }
        }
        if ui
            .button(tr("Remove volume"))
            .on_hover_text(tr("The object is printed without it"))
            .clicked()
        {
            self.plate.remove_volume(object, volume);
            self.tree = None;
            self.reset_drafts(None);
        }
    }

    /// The bounds and settings of a height range, and its button to remove
    /// it.
    fn range_editor(
        &mut self,
        ui: &mut egui::Ui,
        object: usize,
        range: usize,
        settings: &Settings,
    ) {
        let Some(entry) = self
            .plate
            .items
            .get(object)
            .and_then(|item| item.ranges.get(range))
        else {
            self.tree = None;
            return;
        };
        let height = self
            .plate
            .items
            .get(object)
            .map_or(0.0, |item| item.model.size[2] * item.placement.scale);
        let (mut from, mut to, values) = (entry.from, entry.to, entry.values.clone());
        ui.label(RichText::new(tr("Height range")).strong());
        let mut moved = false;
        ui.horizontal(|ui| {
            ui.label(tr("From"));
            moved |= ui
                .add(
                    egui::DragValue::new(&mut from)
                        .speed(0.1)
                        .range(0.0..=height)
                        .suffix(" mm"),
                )
                .changed();
            ui.label(tr("To"));
            moved |= ui
                .add(
                    egui::DragValue::new(&mut to)
                        .speed(0.1)
                        .range(0.0..=height)
                        .suffix(" mm"),
                )
                .changed();
        });
        let defaults = settings.values();
        let edited = values_editor(
            ui,
            "range",
            slicer_ui::settings_list::range_keys(),
            &values,
            &defaults,
            &mut self.drafts,
            &mut self.new_key,
        );
        if moved || edited.is_some() {
            let next = edited.unwrap_or(values);
            match self
                .plate
                .set_range(object, range, from, to, next, settings)
            {
                Ok(_) => self.tree_error = None,
                Err(error) => self.tree_error = Some(error.message),
            }
        }
        if ui
            .button(tr("Remove range"))
            .on_hover_text(tr("Its layers print with the object's settings"))
            .clicked()
        {
            self.plate.remove_range(object, range);
            self.tree = None;
            self.reset_drafts(None);
        }
    }

    fn object_settings(&mut self, ui: &mut egui::Ui) {
        let (Some(index), Ok(plate)) = (self.plate.selected, &self.current) else {
            return;
        };
        let Some(item) = self.plate.items.get(index) else {
            return;
        };
        // Typing for another model is dropped.
        if self.object_editor.0 != Some(index) {
            self.object_editor = (Some(index), SettingsEditor::default());
        }
        let title = match item.overrides.len() {
            0 => tr("Object settings").to_owned(),
            n => format!("Object settings ({n} own)"),
        };
        let mut changed = None;
        egui::CollapsingHeader::new(title)
            .id_salt("object_settings")
            .show(ui, |ui| {
                ui.label(
                    RichText::new(tr(
                        "Values for this model only; the rest come from the plate.",
                    ))
                    .small()
                    .color(theme::TEXT_WEAK),
                );
                changed = crate::settings_ui::object_settings(
                    ui,
                    &mut self.object_editor.1,
                    plate,
                    &item.overrides,
                );
            });
        if let Some(overrides) = changed {
            self.plate.set_overrides(index, overrides);
        }
    }

    /// The bar at the top: file menu, Prepare and Preview, and on the
    /// right slicing and exporting.
    fn top_bar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            ui.menu_button(RichText::new(tr("  File  ")).color(theme::TEXT), |ui| {
                ui.menu_button(tr("Language"), |ui| {
                    for (choice, name) in Language::ALL {
                        if ui.radio(language() == choice, name).clicked() {
                            set_language(choice);
                            ui.close();
                        }
                    }
                });
                ui.separator();
                if ui.button(tr("New project")).clicked() {
                    self.request_new_project();
                }
                if ui
                    .add(egui::Button::new(tr("Open project…")).shortcut_text("Ctrl+O"))
                    .on_hover_text(tr(
                        "Replace the plate and the settings with a saved project",
                    ))
                    .clicked()
                {
                    self.pick_project(ui.ctx());
                }
                if ui
                    .add(egui::Button::new(tr("Save project")).shortcut_text("Ctrl+S"))
                    .on_hover_text(tr(
                        "Save to the project opened or saved last; asks where the first time",
                    ))
                    .clicked()
                {
                    self.save_project_now();
                }
                if ui
                    .add(egui::Button::new(tr("Save project as…")).shortcut_text("Ctrl+Shift+S"))
                    .on_hover_text(tr("Models, placements and settings in one 3MF file"))
                    .clicked()
                {
                    self.save_project_as();
                }
                ui.separator();
                if ui.button(tr("Add models…")).clicked() {
                    self.pick_models(ui.ctx());
                }
                if ui.button(tr("Add settings file…")).clicked() {
                    self.pick_settings_files(ui.ctx());
                }
                if ui
                    .button(tr("Setup assistant…"))
                    .on_hover_text(tr("Choose your printers and filaments"))
                    .clicked()
                {
                    self.wizard = Some(Wizard::new(&self.setup));
                }
                ui.separator();
                let sliced = self.sliced.is_some();
                if ui
                    .add_enabled(sliced, egui::Button::new(tr("Export G-code…")))
                    .clicked()
                {
                    self.save(false);
                }
                if ui
                    .add_enabled(sliced, egui::Button::new(tr("Export .gcode.3mf…")))
                    .clicked()
                {
                    self.save(true);
                }
            });
            ui.menu_button(tr("View"), |ui| {
                if ui.button(tr("Whole bed (double-click)")).clicked() {
                    self.view3d.fit();
                    ui.close();
                }
                ui.separator();
                for view in CameraView::ALL {
                    if ui
                        .add(egui::Button::new(tr(view.name())).shortcut_text(view.shortcut()))
                        .on_hover_text(tr(view.tip()))
                        .clicked()
                    {
                        self.view3d.look(view);
                        ui.close();
                    }
                }
            });
            self.calibration_menu(ui);
            ui.add_space(8.0);
            for (tab, icon, name) in [
                (Tab::Home, Icon::Home, ""),
                (Tab::Plate, Icon::Prepare, "Prepare"),
                (Tab::Preview, Icon::Preview, "Preview"),
                (Tab::Device, Icon::Printer, "Device"),
                (Tab::Project, Icon::Project, "Project"),
            ] {
                let mut response = main_tab(ui, icon, name, self.tab == tab);
                if tab == Tab::Home {
                    response = response.on_hover_text(tr("Home"));
                }
                if response.clicked() {
                    self.tab = tab;
                    // A file that was missing may be back.
                    self.recent_entries.retain(|_, entry| entry.exists);
                }
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 10.0;
                ui.add_space(8.0);
                // Nothing to slice on the start page; a running slice can
                // still be cancelled there.
                if self.tab != Tab::Home || self.job.is_some() {
                    self.slice_controls(ui);
                }
            });
        });
    }

    /// Slice and export buttons, or the progress of a running slice. Laid
    /// out from right to left.
    fn slice_controls(&mut self, ui: &mut egui::Ui) {
        if let Some(job) = &self.job {
            if ui
                .add_enabled(!job.is_cancelling(), egui::Button::new(tr("Cancel")))
                .clicked()
            {
                job.cancel();
            }
            if job.is_cancelling() {
                ui.label(tr("Cancelling"));
                ui.spinner();
            } else {
                let (step, fraction) = job.progress();
                progress_bar(ui, step, fraction, job.elapsed().as_secs_f64());
                if !self.queue.is_empty() {
                    ui.label(format!(
                        "Plate {}, {} more",
                        self.plates.current() + 1,
                        self.queue.len()
                    ));
                }
            }
            return;
        }
        let current = self.slice_is_current();
        let exported = pill(ui, "Export G-code", current, self.sliced.is_some());
        if exported.main.clicked() {
            self.save(false);
        }
        egui::Popup::menu(&exported.chevron).show(|ui| {
            if ui.button(tr("G-code (.gcode)")).clicked() {
                self.save(false);
            }
            if ui
                .button(tr("Bambu Lab project (.gcode.3mf)"))
                .on_hover_text(tr("Not yet tested on a printer"))
                .clicked()
            {
                self.save(true);
            }
        });
        let blocker = self.slice_blocker();
        let label = if self.plates.count() > 1 {
            format!("Slice plate {}", self.plates.current() + 1)
        } else {
            tr("Slice plate").to_owned()
        };
        let several = self.plates.count() > 1;
        let slice = pill(ui, &label, !current, blocker.is_none() || several);
        if slice.main.clicked() && blocker.is_none() {
            self.start_slice(ui.ctx());
        }
        if several {
            egui::Popup::menu(&slice.chevron).show(|ui| {
                if ui
                    .add_enabled(blocker.is_none(), egui::Button::new(&label))
                    .clicked()
                {
                    self.start_slice(ui.ctx());
                }
                if ui.button(tr("Slice all plates")).clicked() {
                    self.slice_all(ui.ctx());
                }
            });
        } else if slice.chevron.clicked() && blocker.is_none() {
            self.start_slice(ui.ctx());
        }
        if let Some(text) = blocker {
            ui.add(
                egui::Label::new(RichText::new(text).color(ui.visuals().warn_fg_color)).truncate(),
            );
        } else if let Some(Ok(warnings)) = self.check_outcome()
            && let Some(first) = warnings.first()
        {
            let mut text = first.message.clone();
            if warnings.len() > 1 {
                text.push_str(&format!(" (+{})", warnings.len() - 1));
            }
            let all: Vec<&str> = warnings.iter().map(|w| w.message.as_str()).collect();
            ui.add(
                egui::Label::new(RichText::new(text).color(ui.visuals().warn_fg_color)).truncate(),
            )
            .on_hover_text(all.join("\n"));
        }
    }

    /// The toolbar over the plate: add, arrange, centre, turn, delete.
    fn toolbar(&mut self, ctx: &egui::Context, canvas: Rect) {
        let selected = self.plate.selected.is_some();
        let any = !self.plate.items.is_empty();
        egui::Area::new(egui::Id::unique("toolbar"))
            .pivot(Align2::CENTER_TOP)
            .fixed_pos(canvas.center_top() + Vec2::new(0.0, 8.0))
            .show(ctx, |ui| {
                egui::Frame::new()
                    .fill(theme::TOOLBAR)
                    .corner_radius(4)
                    .inner_margin(4)
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 4.0;
                            if icons::button(ui, Icon::Add, 34.0, "Add models", false).clicked() {
                                self.pick_models(ui.ctx());
                            }
                            let arrange = ui
                                .add_enabled_ui(any, |ui| {
                                    icons::button(ui, Icon::Arrange, 34.0, "Arrange all", false)
                                })
                                .inner;
                            if arrange.clicked() {
                                self.plate
                                    .arrange(self.current.as_ref().unwrap_or(&self.base));
                            }
                            ui.separator();
                            let undo = ui
                                .add_enabled_ui(self.plates.can_undo(), |ui| {
                                    icons::button(ui, Icon::Undo, 34.0, "Undo (Ctrl+Z)", false)
                                })
                                .inner;
                            if undo.clicked() {
                                self.undo();
                            }
                            let redo = ui
                                .add_enabled_ui(self.plates.can_redo(), |ui| {
                                    icons::button(ui, Icon::Redo, 34.0, "Redo (Ctrl+Y)", false)
                                })
                                .inner;
                            if redo.clicked() {
                                self.redo();
                            }
                            ui.separator();
                            let duplicate = ui
                                .add_enabled_ui(selected, |ui| {
                                    icons::button(
                                        ui,
                                        Icon::Duplicate,
                                        34.0,
                                        "Duplicate (Ctrl+D)",
                                        false,
                                    )
                                })
                                .inner;
                            if duplicate.clicked()
                                && let Some(item) = self
                                    .plate
                                    .selected
                                    .and_then(|i| self.plate.items.get(i))
                                    .cloned()
                            {
                                let settings = self.current.as_ref().unwrap_or(&self.base).clone();
                                self.plate.add_copy(&item, &settings);
                            }
                            ui.separator();
                            let move_only = ui
                                .add_enabled_ui(any, |ui| {
                                    icons::button(
                                        ui,
                                        Icon::Move,
                                        34.0,
                                        "Move only: drag models to move them, never turn or scale (M or Esc to stop)",
                                        self.mode == Mode::Move,
                                    )
                                })
                                .inner;
                            if move_only.clicked() {
                                self.toggle_mode(Mode::Move);
                            }
                            let rotate = ui
                                .add_enabled_ui(any, |ui| {
                                    icons::button(
                                        ui,
                                        Icon::Rotate,
                                        34.0,
                                        "Rotate: turn and tip a model with its rings, no scaling (R or Esc to stop)",
                                        self.mode == Mode::Rotate,
                                    )
                                })
                                .inner;
                            if rotate.clicked() {
                                self.toggle_mode(Mode::Rotate);
                            }
                            let lay = ui
                                .add_enabled_ui(any, |ui| {
                                    icons::button(
                                        ui,
                                        Icon::LayOnFace,
                                        34.0,
                                        "Lay on face: click the face that goes onto the bed (Esc to stop)",
                                        self.face_mode,
                                    )
                                })
                                .inner;
                            if lay.clicked() {
                                self.face_mode = !self.face_mode;
                                self.paint = None;
                                self.measure = None;
                            }
                            let paint = ui
                                .add_enabled_ui(any, |ui| {
                                    icons::button(
                                        ui,
                                        Icon::Brush,
                                        34.0,
                                        "Paint seams, supports and colours (Esc to stop)",
                                        self.paint.is_some(),
                                    )
                                })
                                .inner;
                            if paint.clicked() {
                                self.paint = match self.paint {
                                    Some(_) => None,
                                    None => Some(PaintState::default()),
                                };
                                // The two panels share their place.
                                self.layers = None;
                                self.face_mode = false;
                                self.cut = None;
                                self.measure = None;
                            }
                            let ruler = ui
                                .add_enabled_ui(any, |ui| {
                                    icons::button(
                                        ui,
                                        Icon::Ruler,
                                        34.0,
                                        "Measure: click two points on the models, a third for the angle, Shift-click for the wall thickness (Esc to stop)",
                                        self.measure.is_some(),
                                    )
                                })
                                .inner;
                            if ruler.clicked() {
                                self.measure = match self.measure {
                                    Some(_) => None,
                                    None => Some(Vec::new()),
                                };
                                self.face_mode = false;
                                self.paint = None;
                                self.cut = None;
                            }
                            let heights = ui
                                .add_enabled_ui(any, |ui| {
                                    icons::button(
                                        ui,
                                        Icon::Layers,
                                        34.0,
                                        "Layer heights",
                                        self.layers.is_some(),
                                    )
                                })
                                .inner;
                            if heights.clicked() {
                                self.layers = match self.layers {
                                    Some(_) => None,
                                    None => Some(LayerPanel::default()),
                                };
                                self.paint = None;
                            }
                            let orient = ui
                                .add_enabled_ui(selected, |ui| {
                                    icons::button(
                                        ui,
                                        Icon::AutoOrient,
                                        34.0,
                                        "Auto orient: least overhang, most contact",
                                        false,
                                    )
                                })
                                .inner;
                            if orient.clicked() {
                                self.orient_selected();
                            }
                            let mirror = ui
                                .add_enabled_ui(selected, |ui| {
                                    icons::button(ui, Icon::Mirror, 34.0, "Mirror along X", false)
                                })
                                .inner;
                            if mirror.clicked() {
                                self.mirror_selected(0);
                            }
                            let cut = ui
                                .add_enabled_ui(selected, |ui| {
                                    icons::button(
                                        ui,
                                        Icon::Cut,
                                        34.0,
                                        "Cut at a height",
                                        self.cut.is_some(),
                                    )
                                })
                                .inner;
                            if cut.clicked() {
                                if self.cut.is_some() {
                                    self.cut = None;
                                } else {
                                    self.open_cut();
                                }
                            }
                            ui.separator();
                            let bed = self.bed();
                            let tools = [
                                (Icon::Center, "Move to the middle of the bed"),
                                (Icon::TurnLeft, "Turn left by 90°"),
                                (Icon::TurnRight, "Turn right by 90°"),
                                (Icon::Delete, "Delete"),
                            ];
                            for (icon, tip) in tools {
                                let clicked = ui
                                    .add_enabled_ui(selected, |ui| {
                                        icons::button(ui, icon, 34.0, tip, false)
                                    })
                                    .inner
                                    .clicked();
                                if !clicked {
                                    continue;
                                }
                                if icon == Icon::Delete {
                                    self.plate.remove_selected_all();
                                } else if let Some(item) = self.plate.selected_mut() {
                                    let placement = &mut item.placement;
                                    match icon {
                                        Icon::Center => {
                                            placement.center = [bed[0] / 2.0, bed[1] / 2.0];
                                        }
                                        Icon::TurnLeft => {
                                            placement.rotation_deg =
                                                (placement.rotation_deg + 90.0) % 360.0;
                                        }
                                        _ => {
                                            placement.rotation_deg =
                                                (placement.rotation_deg - 90.0) % 360.0;
                                        }
                                    }
                                }
                            }
                        });
                    });
            });
    }

    /// The most recent messages at the bottom right of the plate, each with
    /// a coloured edge and a button to dismiss it.
    fn notifications(&mut self, ctx: &egui::Context, canvas: Rect, lift: f32) {
        // Information goes away by itself after a while; warnings and
        // errors stay until dismissed.
        let now = ctx.input(|i| i.time);
        for note in &mut self.notes {
            note.shown_at.get_or_insert(now);
        }
        self.notes.retain(|note| {
            note.level != Level::Info || note.shown_at.is_none_or(|at| now - at < INFO_SECONDS)
        });
        if self.notes.iter().any(|note| note.level == Level::Info) {
            ctx.request_repaint_after(std::time::Duration::from_millis(500));
        }
        if self.notes.is_empty() && self.loading.is_none() {
            return;
        }
        let mut dismiss = None;
        let mut clear = false;
        egui::Area::new(egui::Id::unique("notifications"))
            .pivot(Align2::RIGHT_BOTTOM)
            .fixed_pos(canvas.right_bottom() - Vec2::new(12.0, 12.0 + lift))
            .show(ctx, |ui| {
                ui.set_max_width(380.0);
                let shown = self.notes.len().min(4);
                let first = self.notes.len() - shown;
                for (index, note) in self.notes.iter().enumerate().skip(first) {
                    let edge = match note.level {
                        Level::Info => theme::ACCENT,
                        Level::Warning => ui.visuals().warn_fg_color,
                        Level::Error => ui.visuals().error_fg_color,
                    };
                    let frame = egui::Frame::new()
                        .fill(theme::POPUP)
                        .corner_radius(3)
                        .inner_margin(egui::Margin {
                            left: 12,
                            right: 6,
                            top: 6,
                            bottom: 6,
                        })
                        .show(ui, |ui| {
                            ui.set_width(360.0);
                            ui.horizontal(|ui| {
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(&note.text).small().color(theme::TEXT),
                                    )
                                    .wrap(),
                                );
                                ui.with_layout(Layout::right_to_left(Align::TOP), |ui| {
                                    if ui.small_button("✖").clicked() {
                                        dismiss = Some(index);
                                    }
                                });
                            });
                        });
                    let r = frame.response.rect;
                    ui.painter().rect_filled(
                        Rect::from_min_size(r.min, Vec2::new(4.0, r.height())),
                        2.0,
                        edge,
                    );
                }
                if self.notes.len() > 1 && ui.small_button(tr("Clear all")).clicked() {
                    clear = true;
                }
                if let Some(name) = self.opening() {
                    let text = format!("{} {name}…", tr("Opening"));
                    egui::Frame::new()
                        .fill(theme::POPUP)
                        .corner_radius(3)
                        .inner_margin(egui::Margin::symmetric(12, 6))
                        .show(ui, |ui| {
                            ui.set_width(354.0);
                            // No spinner: it would redraw the whole plate
                            // all the time.
                            let text = RichText::new(text).small().color(theme::TEXT);
                            ui.add(egui::Label::new(text).truncate());
                        });
                }
            });
        if let Some(index) = dismiss {
            self.notes.remove(index);
        }
        if clear {
            self.notes.clear();
        }
    }

    /// The last layer of the shown slice, where the layer slider starts so
    /// that the whole print is seen, as in Orca Slicer; 0 without a slice.
    fn top_layer(&self) -> usize {
        self.sliced.as_ref().map_or(0, |sliced| {
            sliced.result.toolpaths.layers.len().saturating_sub(1)
        })
    }

    /// The upright layer slider at the right of the preview; the arrow keys
    /// move it too.
    fn layer_slider(&mut self, ui: &mut egui::Ui) {
        let Some(sliced) = &self.sliced else {
            return;
        };
        let layers = &sliced.result.toolpaths.layers;
        if layers.is_empty() {
            return;
        }
        let last = layers.len() - 1;
        let (up, down) = ui.input(|i| {
            (
                i.key_pressed(egui::Key::ArrowUp),
                i.key_pressed(egui::Key::ArrowDown),
            )
        });
        if !ui.ctx().egui_wants_keyboard_input() {
            if up {
                self.layer = (self.layer + 1).min(last);
            }
            if down {
                self.layer = self.layer.saturating_sub(1);
            }
        }
        self.layer = self.layer.min(last);
        let mut number = self.layer + 1;
        ui.vertical_centered(|ui| {
            ui.add_space(8.0);
            let label = format!("{}\n{:.2}", number, layers[self.layer].z);
            egui::Frame::new()
                .fill(theme::POPUP)
                .stroke(Stroke::new(1.0, theme::LINE))
                .corner_radius(3)
                .inner_margin(egui::Margin::symmetric(6, 2))
                .show(ui, |ui| {
                    ui.label(RichText::new(label).small().color(theme::ACCENT));
                })
                .response
                .on_hover_text(tr("Layer and its height in mm"));
            ui.spacing_mut().slider_width = (ui.available_height() - 24.0).max(80.0);
            ui.add(
                egui::Slider::new(&mut number, 1..=layers.len())
                    .vertical()
                    .show_value(false),
            )
            .on_hover_text(tr("Layer; arrow keys up and down"));
        });
        if number - 1 != self.layer {
            // The label above the slider belongs to the new layer, which
            // is shown whole.
            ui.ctx().request_repaint();
            self.moves = None;
        }
        self.layer = number - 1;
    }

    /// The slider along the bottom of the preview that draws the shown
    /// layer only up to a number of segments, in printing order.
    fn moves_slider(&mut self, ctx: &egui::Context, canvas: Rect) {
        let Some(&count) = self.segments.get(self.layer) else {
            return;
        };
        if count == 0 {
            return;
        }
        let mut shown = self.moves.unwrap_or(count).min(count);
        egui::Area::new(egui::Id::unique("moves"))
            .pivot(Align2::CENTER_BOTTOM)
            .fixed_pos(canvas.center_bottom() - Vec2::new(0.0, 10.0))
            .show(ctx, |ui| {
                ui.spacing_mut().slider_width = (canvas.width() * 0.6).max(120.0);
                ui.add(egui::Slider::new(&mut shown, 0..=count).show_value(true))
                    .on_hover_text(tr("Segments of this layer shown, in printing order"));
            });
        self.moves = (shown < count).then_some(shown);
    }

    /// Sends the toolpaths of the slice to the 3D view in the colours of
    /// the chosen view, without the hidden line types.
    fn upload_paths(&mut self) {
        let Some(sliced) = &self.sliced else {
            return;
        };
        let (by, settings) = (self.color_by, &sliced.settings);
        let toolpaths = &sliced.result.toolpaths;
        let map = sliced.result.map.as_ref();
        let range = by.range(toolpaths, settings, map);
        self.segments = self.view3d.set_toolpaths(
            toolpaths,
            settings.line_width,
            &self.hidden,
            |path, index, layer, number| {
                let own = toolpaths.settings_on(path, layer, settings);
                let preview = map
                    .and_then(|m| m.find(index, number))
                    .map(|record| &record.preview);
                by.color(path, index, layer, own, preview, range)
            },
        );
    }

    /// The legend at the top right of the preview. For line types: colour,
    /// estimated time, share of the time and length of every type, with a
    /// switch to hide it, and the travel time; for the other views a colour
    /// scale. Below are the totals. Types not in the shown layer are
    /// dimmed.
    fn legend(&mut self, ctx: &egui::Context, canvas: Rect) {
        let Some(sliced) = &self.sliced else {
            return;
        };
        // Modes with the values of the writer need its map, which a
        // calibration does not keep.
        let has_map = sliced.result.map.is_some();
        let stats = &sliced.result.output.stats;
        let total_time = stats.print_time_s.max(1e-9);
        let time_of = |kind: Option<PathKind>| {
            stats
                .times
                .iter()
                .find(|(k, _)| *k == kind)
                .map_or(0.0, |(_, t)| *t)
        };
        let in_layer = sliced
            .result
            .toolpaths
            .layers
            .get(self.layer)
            .map(kinds_in)
            .unwrap_or_default();
        let range = self.color_by.range(
            &sliced.result.toolpaths,
            &sliced.settings,
            sliced.result.map.as_ref(),
        );
        let current = self.slice_is_current();
        let layer_usage = stats.layer_stats.get(self.layer);
        let names: Vec<String> = self
            .plate
            .items
            .iter()
            .map(|item| item.model.name.clone())
            .collect();
        let object_rows = object_usage_rows(&stats.objects, &names, tr("Skirt, supports, tower"));
        let mut toggled = None;
        let mut color_by = self.color_by;
        egui::Area::new(egui::Id::unique("legend"))
            .pivot(Align2::RIGHT_TOP)
            .fixed_pos(canvas.right_top() + Vec2::new(-12.0, 12.0))
            .show(ctx, |ui| {
                egui::Frame::new()
                    .fill(theme::POPUP)
                    .corner_radius(4)
                    .inner_margin(10)
                    .show(ui, |ui| {
                        let name = ColorBy::ALL
                            .iter()
                            .find(|(by, _)| *by == color_by)
                            .map_or("", |(_, name)| name);
                        egui::ComboBox::from_id_salt("color_by")
                            .selected_text(name)
                            .show_ui(ui, |ui| {
                                for (by, name) in ColorBy::ALL {
                                    if has_map || !by.needs_map() {
                                        ui.selectable_value(&mut color_by, by, name);
                                    }
                                }
                            });
                        ui.add_space(4.0);
                        if self.color_by == ColorBy::LineType {
                            egui::Grid::new("legend_rows")
                                .num_columns(6)
                                .spacing([10.0, 3.0])
                                .show(ui, |ui| {
                                    ui.label("");
                                    for title in ["Line type", "Time", "%", "Length"] {
                                        ui.label(RichText::new(tr(title)).strong());
                                    }
                                    ui.label("");
                                    ui.end_row();
                                    for &(kind, length) in &sliced.lengths {
                                        let [r, g, b] = path_color(kind);
                                        let (swatch, _) = ui
                                            .allocate_exact_size(Vec2::splat(11.0), Sense::hover());
                                        ui.painter().rect_filled(
                                            swatch,
                                            1.0,
                                            Color32::from_rgb(r, g, b),
                                        );
                                        let name = RichText::new(tr(&kind_name(kind)));
                                        ui.label(if in_layer.contains(&kind) {
                                            name
                                        } else {
                                            name.color(theme::TEXT_WEAK)
                                        });
                                        let time = time_of(Some(kind));
                                        ui.label(format_duration(time));
                                        ui.label(format!("{:.1}", time / total_time * 100.0));
                                        ui.label(format!("{:.2} m", length / 1000.0));
                                        let hidden = self.hidden.contains(&kind);
                                        let (icon, tip) = if hidden {
                                            (Icon::EyeClosed, "Show")
                                        } else {
                                            (Icon::Eye, "Hide")
                                        };
                                        if icons::button(ui, icon, 20.0, tip, false).clicked() {
                                            toggled = Some(kind);
                                        }
                                        ui.end_row();
                                    }
                                    let travel = time_of(None);
                                    ui.label("");
                                    ui.label(
                                        RichText::new(tr("Travel and retraction"))
                                            .color(theme::TEXT_WEAK),
                                    );
                                    ui.label(format_duration(travel));
                                    ui.label(format!("{:.1}", travel / total_time * 100.0));
                                    ui.end_row();
                                });
                        } else if self.color_by == ColorBy::Filament {
                            legend_filaments(ui, stats, &sliced.settings);
                        } else if let Some((lo, hi)) = range {
                            color_scale(ui, lo, hi, self.color_by.unit());
                        }
                        ui.add_space(6.0);
                        ui.label(RichText::new(tr("Total estimation")).strong());
                        ui.separator();
                        egui::Grid::new("legend_totals")
                            .num_columns(2)
                            .spacing([12.0, 2.0])
                            .show(ui, |ui| {
                                ui.label(tr("Filament:"));
                                ui.label(format!(
                                    "{:.2} m   {:.2} g",
                                    stats.filament_length_mm / 1000.0,
                                    stats.filament_weight_g
                                ));
                                ui.end_row();
                                ui.label(tr("Layers:"));
                                ui.label(stats.layers.to_string());
                                ui.end_row();
                                ui.label(tr("Total time:"));
                                ui.label(format_duration(stats.print_time_s));
                                ui.end_row();
                            });
                        legend_layer_usage(ui, self.layer, layer_usage);
                        legend_object_usage(ui, &object_rows);
                        if !current {
                            ui.colored_label(
                                ui.visuals().warn_fg_color,
                                "Changed since this slice",
                            );
                        }
                    });
            });
        if color_by.needs_map() && !has_map {
            color_by = ColorBy::LineType;
        }
        let mut changed = color_by != self.color_by;
        self.color_by = color_by;
        if let Some(kind) = toggled {
            if let Some(at) = self.hidden.iter().position(|&k| k == kind) {
                self.hidden.remove(at);
            } else {
                self.hidden.push(kind);
            }
            changed = true;
        }
        if changed {
            self.upload_paths();
        }
    }

    /// Runs `change` on the plates and, if it shows another plate, stops a
    /// running slice (it belongs to the plate left) and shows the new
    /// plate's slice.
    fn change_plates(
        &mut self,
        change: impl FnOnce(&mut Plates<Sliced>, &mut Plate, &mut Option<Sliced>),
    ) {
        let before = self.plates.current_id();
        change(&mut self.plates, &mut self.plate, &mut self.sliced);
        if self.plates.current_id() == before {
            return;
        }
        if self.job.take().is_some() {
            self.queue.clear();
            self.note(Level::Info, tr("Slicing cancelled"));
        }
        self.cut = None;
        self.face_mode = false;
        self.layer = self.top_layer();
        self.moves = None;
        self.view3d.forget_models();
        self.view3d.clear_toolpaths();
        self.upload_paths();
    }

    /// Shows plate `index`.
    fn show_plate(&mut self, index: usize) {
        self.change_plates(|plates, plate, sliced| plates.switch(index, plate, sliced));
    }

    /// Takes all plates back one step.
    fn undo(&mut self) {
        self.change_plates(Plates::undo);
    }

    /// Takes all plates forward one undone step.
    fn redo(&mut self) {
        self.change_plates(Plates::redo);
    }

    /// Moves the selected model to plate `to`, or to a new plate.
    fn move_selected_to(&mut self, to: Option<usize>) {
        let Some(index) = self.plate.selected else {
            return;
        };
        let to = to.unwrap_or_else(|| self.plates.push());
        if self.plates.move_item(index, to, &mut self.plate) {
            self.cut = None;
            self.note(Level::Info, format!("Moved to plate {}", to + 1));
        }
    }

    /// The row of plates above the 3D view: a button for every plate, which
    /// shows it, with a menu to remove it on a right click, and a button
    /// to add a plate.
    fn plate_bar(&mut self, ui: &mut egui::Ui) {
        let counts = self.plates.model_counts(&self.plate);
        let current = self.plates.current();
        let many = counts.len() > 1;
        ui.horizontal_centered(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            for (index, count) in counts.iter().enumerate() {
                let color = if index == current {
                    Color32::WHITE
                } else {
                    theme::TEXT
                };
                let text = RichText::new(format!(" {} ", index + 1)).color(color);
                let models = if *count == 1 { "model" } else { "models" };
                let button = ui
                    .add(egui::Button::selectable(index == current, text))
                    .on_hover_text(match self.plates.name(index, &self.plate) {
                        "" => format!("Plate {}: {count} {models}", index + 1),
                        name => format!("Plate {} ({name}): {count} {models}", index + 1),
                    });
                if button.clicked() {
                    self.show_plate(index);
                }
                button.context_menu(|ui| {
                    if ui.button(tr("Show")).clicked() {
                        self.show_plate(index);
                        ui.close();
                    }
                    if ui
                        .add_enabled(many, egui::Button::new(tr("Remove plate")))
                        .on_hover_text(tr("Removes the plate with its models"))
                        .clicked()
                    {
                        self.change_plates(|plates, plate, sliced| {
                            plates.remove(index, plate, sliced);
                        });
                        ui.close();
                    }
                });
            }
            if ui
                .button(RichText::new(" + ").color(theme::TEXT))
                .on_hover_text(tr("Add a plate"))
                .clicked()
            {
                let index = self.plates.push();
                self.show_plate(index);
            }
            if many {
                ui.add_space(8.0);
                ui.label(
                    RichText::new(format!("Plate {} of {}", current + 1, counts.len()))
                        .small()
                        .color(theme::TEXT_WEAK),
                );
            }
        });
    }

    /// The selected model's name, size, volume and triangle count at the
    /// bottom left of the plate, right of the view buttons.
    fn object_info(&self, ctx: &egui::Context, canvas: Rect) {
        let Some(item) = self.plate.selected.and_then(|i| self.plate.items.get(i)) else {
            return;
        };
        let (s, size) = (item.placement.scale, item.model.size);
        let selected = self.plate.selected_indices().len();
        let count = if selected > 1 {
            format!("{selected} {}\n", tr("objects selected"))
        } else {
            String::new()
        };
        egui::Area::new(egui::Id::unique("object_info"))
            .pivot(Align2::LEFT_BOTTOM)
            .fixed_pos(canvas.left_bottom() + Vec2::new(72.0, -12.0))
            .interactable(false)
            .show(ctx, |ui| {
                egui::Frame::new()
                    .fill(theme::POPUP)
                    .corner_radius(3)
                    .inner_margin(egui::Margin {
                        left: 12,
                        right: 10,
                        top: 6,
                        bottom: 6,
                    })
                    .show(ui, |ui| {
                        let text = format!(
                            "{count}{}: {}\n{}: {:.2} × {:.2} × {:.2} mm\n{}: {:.2} mm³\n{}: {}",
                            tr("Object name"),
                            item.model.name,
                            tr("Size"),
                            size[0] * s,
                            size[1] * s,
                            size[2] * s,
                            tr("Volume"),
                            item.model.volume * s * s * s,
                            tr("Triangles"),
                            item.model.mesh.triangles.len()
                        );
                        ui.label(RichText::new(text).small().color(theme::TEXT));
                    });
            });
    }

    /// The actions on the selected model, for its context menu.
    fn object_menu(&mut self, ui: &mut egui::Ui) {
        let bed = self.bed();
        let settings = self.current.as_ref().unwrap_or(&self.base).clone();
        if ui
            .add(egui::Button::new(tr("Duplicate")).shortcut_text("Ctrl+D"))
            .clicked()
        {
            if let Some(item) = self
                .plate
                .selected
                .and_then(|i| self.plate.items.get(i))
                .cloned()
            {
                self.plate.add_copy(&item, &settings);
            }
            ui.close();
        }
        if ui
            .add(egui::Button::new(tr("Copy")).shortcut_text("Ctrl+C"))
            .clicked()
        {
            self.clipboard = self
                .plate
                .selected
                .and_then(|i| self.plate.items.get(i))
                .cloned();
            ui.close();
        }
        if ui
            .add(egui::Button::new(tr("Delete")).shortcut_text("Del"))
            .clicked()
        {
            self.plate.remove_selected_all();
            ui.close();
        }
        ui.menu_button(tr("Move to plate"), |ui| {
            let shown = self.plates.current();
            for index in (0..self.plates.count()).filter(|&i| i != shown) {
                if ui.button(format!("Plate {}", index + 1)).clicked() {
                    self.move_selected_to(Some(index));
                    ui.close();
                }
            }
            if ui.button(tr("New plate")).clicked() {
                self.move_selected_to(None);
                ui.close();
            }
        });
        ui.separator();
        let mut placement_action =
            |ui: &mut egui::Ui, label: &str, change: &dyn Fn(&mut Placement)| {
                if ui.button(tr(label)).clicked() {
                    if let Some(item) = self.plate.selected_mut() {
                        change(&mut item.placement);
                    }
                    ui.close();
                }
            };
        placement_action(ui, "Move to the middle", &|p| {
            p.center = [bed[0] / 2.0, bed[1] / 2.0]
        });
        placement_action(ui, "Turn left by 90°", &|p| {
            p.rotation_deg = (p.rotation_deg + 90.0) % 360.0;
        });
        placement_action(ui, "Turn right by 90°", &|p| {
            p.rotation_deg = (p.rotation_deg - 90.0) % 360.0;
        });
        placement_action(ui, "Reset rotation and scale", &|p| {
            p.rotation_deg = 0.0;
            p.scale = 1.0;
        });
        ui.separator();
        ui.menu_button(tr("Mirror"), |ui| {
            for (axis, name) in ["Along X", "Along Y", "Along Z"].into_iter().enumerate() {
                if ui.button(name).clicked() {
                    self.mirror_selected(axis);
                    ui.close();
                }
            }
        });
        if ui.button(tr("Lay on face")).clicked() {
            self.face_mode = true;
            self.paint = None;
            ui.close();
        }
        if ui.button(tr("Auto orient")).clicked() {
            self.orient_selected();
            ui.close();
        }
        if ui.button(tr("Cut…")).clicked() {
            self.open_cut();
            ui.close();
        }
        ui.separator();
        let several = self.plate.selected_indices().len() >= 2;
        ui.add_enabled_ui(several, |ui| {
            ui.menu_button(tr("Combine"), |ui| {
                for (how, label) in [
                    (Combine::Union, "Join"),
                    (Combine::Subtract, "Subtract the others from the first"),
                    (Combine::Intersect, "Keep what they have in common"),
                ] {
                    if ui.button(tr(label)).clicked() {
                        self.combine_selected(how);
                        ui.close();
                    }
                }
            });
        });
        let exactly_two = self.plate.selected_indices().len() == 2;
        ui.add_enabled_ui(exactly_two, |ui| {
            if ui.button(tr("Distance between the two")).clicked() {
                self.distance_between_selected();
                ui.close();
            }
        });
        if ui.button(tr("Split into pieces")).clicked() {
            self.split_selected();
            ui.close();
        }
    }

    /// Takes a point picked with the measuring tool: the first and the
    /// second give a distance, a third the angle at the second point, a
    /// fourth starts again.
    fn measure_point(&mut self, point: [f64; 3]) {
        let Some(points) = &mut self.measure else {
            return;
        };
        if points.len() >= 3 {
            points.clear();
        }
        points.push(point);
        let message = match points[..] {
            [a, b] => {
                let m = slicer_ui::scene::measure(a, b);
                format!(
                    "Distance {:.2} mm (X {:+.2}, Y {:+.2}, Z {:+.2})",
                    m.distance, m.delta[0], m.delta[1], m.delta[2]
                )
            }
            [a, vertex, b] => {
                let m = slicer_ui::scene::measure(a, b);
                match slicer_ui::scene::angle_between(a, vertex, b) {
                    Some(angle) => format!(
                        "Distance {:.2} mm, angle {:.1}° at the second point",
                        m.distance, angle
                    ),
                    None => format!("Distance {:.2} mm", m.distance),
                }
            }
            _ => return,
        };
        self.note(Level::Info, message);
    }

    /// Measures the shortest distance between the two selected models and
    /// draws it as a measurement in the 3D window.
    fn distance_between_selected(&mut self) {
        let indices = self.plate.selected_indices();
        let &[first, second] = indices.as_slice() else {
            return;
        };
        let placed = |index: usize| {
            self.plate
                .items
                .get(index)
                .map(|item| placed_mesh(&item.model, &item.placement))
        };
        let (Some(a), Some(b)) = (placed(first), placed(second)) else {
            return;
        };
        match slicer_ui::distance::closest_points(&a, &b) {
            Some(closest) => {
                self.note(
                    Level::Info,
                    format!(
                        "Closest distance {:.2} mm between the two models",
                        closest.distance
                    ),
                );
                self.measure = Some(vec![closest.on_a, closest.on_b]);
            }
            None => self.note(
                Level::Warning,
                "No distance between the two models: one of them has no surface",
            ),
        }
    }

    /// Measures how thick the wall behind `point` is on triangle `triangle`
    /// of model `model` (a Shift-click with the measuring tool) and draws
    /// the measured stretch from the point inwards.
    fn wall_thickness_at(&mut self, model: usize, triangle: usize, point: [f64; 3]) {
        let Some(item) = self.plate.items.get(model) else {
            return;
        };
        let mesh = placed_mesh(&item.model, &item.placement);
        let corners = mesh.triangles.get(triangle).and_then(|corners| {
            let [a, b, c] = corners.map(|index| mesh.vertices.get(index as usize).copied());
            Some([a?, b?, c?])
        });
        let Some([a, b, c]) = corners else {
            return;
        };
        // Cross product of the edges; on a mesh that is wound correctly it
        // points outwards, so the wall lies behind the point along -normal.
        let u = [0, 1, 2].map(|i| b[i] - a[i]);
        let v = [0, 1, 2].map(|i| c[i] - a[i]);
        let normal = [
            u[1] * v[2] - u[2] * v[1],
            u[2] * v[0] - u[0] * v[2],
            u[0] * v[1] - u[1] * v[0],
        ];
        let length = (normal[0] * normal[0] + normal[1] * normal[1] + normal[2] * normal[2]).sqrt();
        if length < 1e-12 {
            self.note(Level::Warning, "The clicked triangle has no area");
            return;
        }
        match slicer_ui::distance::wall_thickness(&mesh, point, normal) {
            Some(thickness) => {
                self.note(Level::Info, format!("Wall thickness {:.2} mm", thickness));
                let n = [normal[0] / length, normal[1] / length, normal[2] / length];
                self.measure = Some(vec![
                    point,
                    [
                        point[0] - n[0] * thickness,
                        point[1] - n[1] * thickness,
                        point[2] - n[2] * thickness,
                    ],
                ]);
            }
            None => self.note(Level::Warning, "No wall found behind this point"),
        }
    }

    /// Joins, subtracts or intersects the selected models (see
    /// [`Plate::combine`]) and says what came of it.
    fn combine_selected(&mut self, how: Combine) {
        match self.plate.combine(how) {
            Ok(triangles) => self.note(
                Level::Info,
                format!("Combined the models ({triangles} triangles)"),
            ),
            Err(error) => self.note(Level::Error, error.message),
        }
    }

    /// Splits the selected model into its unconnected pieces (see
    /// [`Plate::split_selected`]) and says what came of it.
    fn split_selected(&mut self) {
        match self.plate.split_selected() {
            Ok(pieces) => self.note(Level::Info, format!("Split into {pieces} models")),
            Err(error) => self.note(Level::Warning, error.message),
        }
    }

    /// Keyboard shortcuts, when no text field has the keyboard: open and
    /// save a project, undo and redo, copy and paste, duplicate, delete,
    /// select all, arrange, move the selected model with the arrow keys
    /// (Shift for 10 mm), camera views with 1–6, Escape to deselect.
    fn shortcuts(&mut self, ctx: &egui::Context) {
        if ctx.egui_wants_keyboard_input() {
            return;
        }
        let settings = self.current.as_ref().unwrap_or(&self.base).clone();
        let (command, shift) = ctx.input(|i| (i.modifiers.command, i.modifiers.shift));
        let pressed = |key: egui::Key| ctx.input(|i| i.key_pressed(key));
        if command && pressed(egui::Key::Z) {
            if shift {
                self.redo();
            } else {
                self.undo();
            }
            return;
        }
        if command && pressed(egui::Key::Y) {
            self.redo();
            return;
        }
        if command && pressed(egui::Key::O) {
            self.pick_project(ctx);
            return;
        }
        if command && pressed(egui::Key::S) {
            if shift {
                self.save_project_as();
            } else {
                self.save_project_now();
            }
            return;
        }
        // The Home, Device and Project tabs have no plate to edit.
        if matches!(self.tab, Tab::Home | Tab::Device | Tab::Project) {
            return;
        }
        if command && self.tab == Tab::Plate && pressed(egui::Key::A) {
            self.plate.select_all();
            self.tree = None;
            self.reset_drafts(None);
            return;
        }
        for (key, view) in [
            (egui::Key::Num1, CameraView::Top),
            (egui::Key::Num2, CameraView::Bottom),
            (egui::Key::Num3, CameraView::Front),
            (egui::Key::Num4, CameraView::Back),
            (egui::Key::Num5, CameraView::Left),
            (egui::Key::Num6, CameraView::Right),
        ] {
            if pressed(key) {
                self.view3d.look(view);
                return;
            }
        }
        // Copy and paste arrive as events; Ctrl+C and Ctrl+V are not keys.
        let (copy, paste) = ctx.input(|i| {
            (
                i.events.iter().any(|e| matches!(e, egui::Event::Copy)),
                i.events.iter().any(|e| matches!(e, egui::Event::Paste(_))),
            )
        });
        let selected = self
            .plate
            .selected
            .and_then(|i| self.plate.items.get(i))
            .cloned();
        if copy {
            self.clipboard = selected.clone();
        }
        if paste && let Some(item) = self.clipboard.clone() {
            self.plate.add_copy(&item, &settings);
        }
        if command
            && pressed(egui::Key::D)
            && let Some(item) = &selected
        {
            self.plate.add_copy(item, &settings);
        }
        if self.tab != Tab::Plate {
            return;
        }
        if pressed(egui::Key::Delete) || pressed(egui::Key::Backspace) {
            self.plate.remove_selected_all();
        }
        if pressed(egui::Key::Escape) {
            if self.measure.is_some() {
                self.measure = None;
            } else if self.cut.is_some() {
                self.cut = None;
            } else if self.face_mode {
                self.face_mode = false;
            } else if self.mode != Mode::All {
                self.mode = Mode::All;
            } else if self.paint.is_some() {
                self.paint = None;
            } else {
                self.plate.clear_selection();
                self.tree = None;
                self.reset_drafts(None);
            }
        }
        if !command && pressed(egui::Key::M) && !self.plate.items.is_empty() {
            self.toggle_mode(Mode::Move);
        }
        if !command && pressed(egui::Key::R) && !self.plate.items.is_empty() {
            self.toggle_mode(Mode::Rotate);
        }
        if !command && pressed(egui::Key::A) && !self.plate.items.is_empty() {
            self.plate.arrange(&settings);
        }
        let step = if shift { 10.0 } else { 1.0 };
        let bed = self.bed();
        for (key, d) in [
            (egui::Key::ArrowLeft, [-step, 0.0]),
            (egui::Key::ArrowRight, [step, 0.0]),
            (egui::Key::ArrowUp, [0.0, step]),
            (egui::Key::ArrowDown, [0.0, -step]),
        ] {
            if pressed(key)
                && let Some(item) = self.plate.selected_mut()
            {
                let center = &mut item.placement.center;
                center[0] = (center[0] + d[0]).clamp(0.0, bed[0]);
                center[1] = (center[1] + d[1]).clamp(0.0, bed[1]);
            }
        }
    }

    /// The Device tab: sends the G-code of the shown plate to a printer.
    fn device_page(&mut self, ui: &mut egui::Ui) {
        self.ensure_gcode_text();
        let model_name = self
            .plate
            .items
            .first()
            .map_or("model", |item| &item.model.name);
        let file = plates::output_name(
            model_name,
            self.plates.current() + 1,
            self.plates.count(),
            false,
        );
        let gcode = self
            .sliced
            .as_ref()
            .map(|sliced| (sliced.result.output.gcode.as_bytes(), file));
        let current = self.slice_is_current();
        let messages = self.device.show(ui, gcode, current);
        for message in messages {
            match message {
                device::Message::Info(text) => self.note(Level::Info, text),
                device::Message::Warning(text) => self.note(Level::Warning, text),
                device::Message::Error(text) => self.note(Level::Error, text),
            }
        }
    }

    /// The 3D view: the models on the plate, or the toolpaths up to the
    /// chosen layer in the preview.
    fn show_3d(&mut self, ui: &mut egui::Ui) {
        let settings = self.current.as_ref().unwrap_or(&self.base);
        let bed = [settings.bed_size_x, settings.bed_size_y];
        let models = self
            .plate
            .items
            .iter()
            .enumerate()
            .map(|(index, item)| {
                let fits = check_placement(&item.model, &item.placement, settings).is_ok();
                let selected = self.plate.is_selected(index);
                (&*item.model, item.placement, selected, fits)
            })
            .collect();
        let layer = (self.tab == Tab::Preview && self.sliced.is_some()).then_some(self.layer);
        let chosen = match self.tree {
            Some(TreeChoice::Volume { object, volume }) => Some((object, volume)),
            _ => None,
        };
        // The object and volume of every entry of `volumes`.
        let owners: Vec<(usize, usize)> = self
            .plate
            .items
            .iter()
            .enumerate()
            .flat_map(|(index, item)| (0..item.volumes.len()).map(move |v| (index, v)))
            .collect();
        let volumes = self
            .plate
            .items
            .iter()
            .enumerate()
            .flat_map(|(index, item)| {
                item.volumes.iter().enumerate().map(move |(volume, mesh)| {
                    let selected = chosen == Some((index, volume));
                    (
                        index,
                        &mesh.mesh,
                        mesh_matrix(&mesh.transform, &mesh.mesh),
                        volume_color(mesh.kind, selected),
                    )
                })
            })
            .collect();
        // Where the prime tower will stand and its wall, as tall as the
        // tallest object; the preview shows the one that was sliced.
        let tower_settings = Some(self.plate.apply(settings))
            .filter(|s| self.tab == Tab::Plate && s.extruder_count > 1);
        let tower_height = (self.plate.items.iter())
            .map(|item| item.model.size[2] * item.placement.scale)
            .fold(0.0, f64::max);
        let scene = Scene {
            bed,
            bed_round: settings.bed_round,
            tower: tower_settings
                .as_ref()
                .map(|s| [s.prime_tower_x, s.prime_tower_y, s.prime_tower_width]),
            tower_shape: tower_settings
                .as_ref()
                .map(|s| slicer_fdm::tower_footprint(s, tower_height))
                .unwrap_or_default(),
            height: settings.max_print_height,
            serial: self.plate.serial,
            models,
            volumes,
            layer,
            moves: self.moves,
            face_mode: self.face_mode && self.tab == Tab::Plate,
            measure: self.measure.clone().filter(|_| self.tab == Tab::Plate),
            handles: self.tab == Tab::Plate
                && self.cut.is_none()
                && self.paint.is_none()
                && self.measure.is_none(),
            mode: self.mode,
            lift: chosen.and_then(|chosen| owners.iter().position(|&o| o == chosen)),
            cut: self
                .cut
                .filter(|_| self.tab == Tab::Plate)
                .map(|c| (c.index, c.height, c.tilt)),
            paint: self
                .paint
                .filter(|_| self.tab == Tab::Plate)
                .map(|paint| (paint.brush, self.filament_colours())),
            colours: self.filament_colours(),
            brush_ring: self
                .paint
                .filter(|p| {
                    self.tab == Tab::Plate
                        && matches!(
                            p.tool,
                            slicer_ui::paint::Tool::Brush | slicer_ui::paint::Tool::Circle
                        )
                })
                .map(|p| p.radius),
        };
        let tower = scene.tower;
        let (event, response) = self.view3d.show(ui, &scene);
        if self.face_mode
            || ((self.paint.is_some() || self.measure.is_some()) && self.tab == Tab::Plate)
        {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Crosshair);
        }
        if self.tab == Tab::Plate && self.plate.selected.is_some() {
            response.context_menu(|ui| self.object_menu(ui));
        }
        match event {
            Event::None => {}
            Event::Select(index) => {
                let (command, shift) =
                    ui.input(|i| (i.modifiers.command || i.modifiers.ctrl, i.modifiers.shift));
                match index {
                    Some(index) if command || shift => self.plate.toggle_selected(index),
                    Some(index) => {
                        self.plate.select_only(index);
                        self.last_row = Some(index);
                    }
                    None => self.plate.clear_selection(),
                }
                self.tree = None;
                self.reset_drafts(None);
            }
            Event::Face(index, triangle) => self.lay_on_face(index, triangle),
            Event::Measure(point) => self.measure_point(point),
            Event::Wall {
                model,
                triangle,
                point,
            } => self.wall_thickness_at(model, triangle, point),
            Event::Paint(index, triangle, point) => {
                if let Some(state) = self.paint {
                    // The panel's hints are about the selected object.
                    if self.plate.selected != Some(index) {
                        self.plate.select_only(index);
                        self.tree = None;
                        self.reset_drafts(None);
                    }
                    // The whole stroke is one undo step: the plate settles
                    // once the pointer is let go.
                    stroke(
                        &mut self.plate,
                        index,
                        triangle,
                        point,
                        slicer_ui::paint::Pick {
                            tool: state.tool,
                            radius: state.radius,
                            fill_angle: state.fill_angle,
                            fill_same: state.fill_same,
                            band: state.band,
                            gap_area: state.gap_area,
                        },
                        state.brush,
                    );
                }
            }
            Event::Lift(entry, mm) => {
                if let Some(&(object, volume)) = owners.get(entry)
                    && let Some(item) = self.plate.items.get(object)
                    && let Some(entry) = item.volumes.get(volume)
                {
                    let mut transform = entry.transform;
                    transform.offset[2] += mm / item.placement.scale.max(1e-6);
                    self.plate.set_volume_transform(object, volume, transform);
                }
            }
            Event::Tilt(index, axis, degrees) => {
                self.plate.select_only(index);
                if let Some(item) = self.plate.items.get(index) {
                    let model = item
                        .model
                        .tilted(axis, degrees, item.placement.rotation_deg);
                    self.note_shape_change(index);
                    self.plate.set_model(index, model);
                }
            }
            Event::Turn(index, degrees) => {
                self.plate.select_only(index);
                if let Some(item) = self.plate.items.get_mut(index) {
                    item.placement.rotation_deg = degrees;
                }
            }
            Event::Scale(index, scale) => {
                self.plate.select_only(index);
                if let Some(item) = self.plate.items.get_mut(index) {
                    let (min, max) = SCALE_RANGE;
                    item.placement.scale = scale.clamp(min, max);
                }
            }
            Event::MoveTower(delta) => {
                if let Some(tower) = tower {
                    self.move_tower(tower, bed, delta);
                }
            }
            Event::Move(index, [dx, dy]) => {
                self.plate.select_only(index);
                if let Some(item) = self.plate.items.get_mut(index) {
                    let center = &mut item.placement.center;
                    center[0] = (center[0] + dx).clamp(0.0, bed[0]);
                    center[1] = (center[1] + dy).clamp(0.0, bed[1]);
                }
            }
        }
    }
}

/// The colour a volume is drawn in: by its kind, or white while the object
/// tree edits it.
fn volume_color(kind: VolumeKind, selected: bool) -> [u8; 3] {
    if selected {
        return theme::VOLUME_SELECTED;
    }
    match kind {
        VolumeKind::Modifier => theme::VOLUME_MODIFIER,
        VolumeKind::Negative => theme::VOLUME_NEGATIVE,
        VolumeKind::SupportBlocker => theme::VOLUME_BLOCKER,
        VolumeKind::SupportEnforcer => theme::VOLUME_ENFORCER,
    }
}

/// The filaments of the print with their colour, length, weight and time.
fn legend_filaments(ui: &mut egui::Ui, stats: &slicer_gcode::Stats, settings: &Settings) {
    // With one extruder the print has no list of them: it is the totals.
    let rows: Vec<(u32, f64, f64, f64)> = if stats.extruders.is_empty() {
        vec![(
            0,
            stats.filament_length_mm,
            stats.filament_weight_g,
            stats.print_time_s,
        )]
    } else {
        stats
            .extruders
            .iter()
            .map(|e| {
                (
                    e.extruder,
                    e.filament_length_mm,
                    e.filament_weight_g,
                    e.print_time_s,
                )
            })
            .collect()
    };
    egui::Grid::new("legend_filaments")
        .num_columns(5)
        .spacing([10.0, 3.0])
        .show(ui, |ui| {
            ui.label("");
            for title in ["Filament", "Length", "Weight", "Time"] {
                ui.label(RichText::new(tr(title)).strong());
            }
            ui.end_row();
            for (extruder, length, weight, time) in rows {
                let [r, g, b] = filaments::slot_colour(settings, extruder as usize);
                let (swatch, _) = ui.allocate_exact_size(Vec2::splat(11.0), Sense::hover());
                ui.painter()
                    .rect_filled(swatch, 1.0, Color32::from_rgb(r, g, b));
                ui.label((extruder + 1).to_string());
                ui.label(format!("{:.2} m", length / 1000.0));
                ui.label(format!("{weight:.2} g"));
                ui.label(format_duration(time));
                ui.end_row();
            }
        });
}

/// Shows time and filament usage for the currently shown layer.
fn legend_layer_usage(ui: &mut egui::Ui, layer: usize, usage: Option<&Usage>) {
    let Some(u) = usage else { return };
    ui.add_space(6.0);
    ui.label(RichText::new(tr("Shown layer")).strong());
    egui::Grid::new("legend_layer")
        .num_columns(2)
        .spacing([12.0, 2.0])
        .show(ui, |ui| {
            ui.label(tr("Layer:"));
            ui.label((layer + 1).to_string());
            ui.end_row();
            ui.label(tr("Time:"));
            ui.label(format_duration(u.print_time_s));
            ui.end_row();
            ui.label(tr("Filament:"));
            ui.label(format!(
                "{:.2} m   {:.2} g",
                u.filament_length_mm / 1000.0,
                u.filament_weight_g
            ));
            ui.end_row();
        });
}

/// Shows per-object time and filament usage when more than one object exists.
fn legend_object_usage(ui: &mut egui::Ui, rows: &[(String, Usage)]) {
    if rows.len() < 2 {
        return;
    }
    ui.add_space(6.0);
    ui.label(RichText::new(tr("Per object")).strong());
    ui.separator();
    egui::Grid::new("legend_objects")
        .num_columns(3)
        .spacing([12.0, 2.0])
        .show(ui, |ui| {
            ui.label(RichText::new(tr("Object")).strong());
            ui.label(RichText::new(tr("Time")).strong());
            ui.label(RichText::new(tr("Filament")).strong());
            ui.end_row();
            for (name, u) in rows {
                let short = if name.chars().count() > 24 {
                    let mut s: String = name.chars().take(24).collect();
                    s.push('…');
                    s
                } else {
                    name.clone()
                };
                ui.label(short).on_hover_text(name);
                ui.label(format_duration(u.print_time_s));
                ui.label(format!(
                    "{:.2} m  {:.2} g",
                    u.filament_length_mm / 1000.0,
                    u.filament_weight_g
                ));
                ui.end_row();
            }
        });
}

/// A colour bar from `lo` to `hi` with its ends and middle labelled.
fn color_scale(ui: &mut egui::Ui, lo: f64, hi: f64, unit: &str) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(240.0, 14.0), Sense::hover());
    let steps = 48;
    for i in 0..steps {
        let t = i as f32 / steps as f32;
        let [r, g, b] = gradient(f64::from(t));
        let x0 = rect.left() + rect.width() * t;
        let x1 = rect.left() + rect.width() * (i + 1) as f32 / steps as f32;
        ui.painter().rect_filled(
            Rect::from_min_max(
                Pos2::new(x0, rect.top()),
                Pos2::new(x1 + 0.5, rect.bottom()),
            ),
            0.0,
            Color32::from_rgb(r, g, b),
        );
    }
    ui.horizontal(|ui| {
        ui.set_width(240.0);
        let label = |v: f64| format!("{} {unit}", (v * 100.0).round() / 100.0);
        ui.label(RichText::new(label(lo)).small());
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.label(RichText::new(label(hi)).small());
            ui.with_layout(
                Layout::centered_and_justified(egui::Direction::LeftToRight),
                |ui| {
                    ui.label(RichText::new(label((lo + hi) / 2.0)).small());
                },
            );
        });
    });
}

/// The fields that move, turn and scale a part or volume inside its object;
/// returns whether one of them changed.
fn transform_editor(ui: &mut egui::Ui, id: &str, transform: &mut MeshTransform) -> bool {
    let mut changed = false;
    egui::Grid::new(id)
        .num_columns(4)
        .spacing([8.0, 3.0])
        .show(ui, |ui| {
            ui.label(RichText::new(tr("Offset")).small().color(theme::TEXT_WEAK));
            for axis in 0..3 {
                changed |= ui
                    .add(
                        egui::DragValue::new(&mut transform.offset[axis])
                            .speed(0.2)
                            .suffix(" mm"),
                    )
                    .on_hover_text(["X in mm", "Y in mm", "Z in mm"][axis])
                    .changed();
            }
            ui.end_row();
            ui.label(RichText::new(tr("Rotate")).small().color(theme::TEXT_WEAK));
            for axis in 0..3 {
                changed |= ui
                    .add(
                        egui::DragValue::new(&mut transform.rotation_deg[axis])
                            .speed(1.0)
                            .suffix("°"),
                    )
                    .on_hover_text(["Around X", "Around Y", "Around Z"][axis])
                    .changed();
            }
            ui.end_row();
            ui.label(RichText::new(tr("Scale")).small().color(theme::TEXT_WEAK));
            let (min, max) = SCALE_RANGE;
            let mut percent = transform.scale * 100.0;
            if ui
                .add(
                    egui::DragValue::new(&mut percent)
                        .speed(1.0)
                        .range(min * 100.0..=max * 100.0)
                        .suffix(" %"),
                )
                .changed()
            {
                transform.scale = percent / 100.0;
                changed = true;
            }
            ui.end_row();
        });
    if ui
        .small_button(tr("Reset transform"))
        .on_hover_text(tr("Back to where the part or volume came from"))
        .clicked()
    {
        *transform = MeshTransform::default();
        changed = true;
    }
    changed
}

/// The parts of a pill-shaped button: the label and the round chevron on
/// its left.
struct Pill {
    main: egui::Response,
    chevron: egui::Response,
}

/// A rounded button with a round chevron at its left end, as the slice and
/// export buttons; `primary` fills it with the accent colour.
fn pill(ui: &mut egui::Ui, label: &str, primary: bool, enabled: bool) -> Pill {
    let font = FontId::proportional(13.0);
    let text_width = ui
        .painter()
        .layout_no_wrap(label.to_owned(), font.clone(), theme::TEXT)
        .size()
        .x;
    let size = Vec2::new(text_width + 48.0, 26.0);
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, main) = ui.allocate_exact_size(size, sense);
    let chevron_rect = Rect::from_min_size(rect.min, Vec2::splat(rect.height()));
    let chevron = ui.interact(chevron_rect, main.id.with("chevron"), sense);
    let (fill, text) = match (enabled, primary) {
        (false, _) => (theme::WIDGET, theme::TEXT_WEAK),
        (true, true) => (theme::ACCENT, Color32::WHITE),
        (true, false) => (theme::WIDGET, theme::TEXT),
    };
    let fill = if enabled && main.hovered() {
        fill.gamma_multiply(1.15)
    } else {
        fill
    };
    let painter = ui.painter();
    painter.rect_filled(rect, 13.0, fill);
    painter.circle_filled(chevron_rect.center(), 10.0, theme::ACCENT_DARK);
    icons::paint(
        painter,
        chevron_rect.shrink(7.0),
        Icon::Chevron,
        Color32::WHITE,
    );
    painter.text(
        Pos2::new(chevron_rect.right() + 6.0, rect.center().y),
        Align2::LEFT_CENTER,
        label,
        font,
        text,
    );
    Pill { main, chevron }
}

/// A main tab in the top bar: icon and name, filled with the dark accent
/// when open.
fn main_tab(ui: &mut egui::Ui, icon: Icon, name: &str, open: bool) -> egui::Response {
    // A tab without a name is its icon alone.
    let (name, width, icon_x) = if name.is_empty() {
        ("", 40.0, 20.0)
    } else {
        (tr(name), 128.0, 28.0)
    };
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width, 36.0), Sense::click());
    let painter = ui.painter();
    if open {
        painter.rect_filled(rect, 0.0, theme::ACCENT_DARK);
    } else if response.hovered() {
        painter.rect_filled(rect, 0.0, theme::WIDGET_HOVER);
    }
    let icon_rect = Rect::from_center_size(
        Pos2::new(rect.left() + icon_x, rect.center().y),
        Vec2::splat(16.0),
    );
    icons::paint(painter, icon_rect, icon, theme::TEXT);
    painter.text(
        Pos2::new(rect.left() + 44.0, rect.center().y),
        Align2::LEFT_CENTER,
        name,
        FontId::proportional(14.0),
        if open { Color32::WHITE } else { theme::TEXT },
    );
    response
}

/// How many projects the list of recent ones keeps.
const RECENT_MAX: usize = 18;

/// Puts `path` at the front of the recent projects.
fn remember(recent: &mut Vec<PathBuf>, path: &Path) {
    recent.retain(|other| other != path);
    recent.insert(0, path.to_path_buf());
    recent.truncate(RECENT_MAX);
}

/// The text of a settings file or built-in profile, or what went wrong.
fn read_text(path: &Path) -> Result<String, String> {
    builtin_text(path).unwrap_or_else(|| {
        platform::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))
    })
}

fn file_name(path: &Path) -> String {
    // A preset's name is in its path; building its settings text is not
    // needed to show it.
    if preset_name(path).is_some() || builtin_text(path).is_some() {
        return profile_name(path);
    }
    path.file_name().map_or_else(
        || path.display().to_string(),
        |name| name.to_string_lossy().into_owned(),
    )
}

impl eframe::App for App {
    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        self.store(storage);
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        if !self.themed {
            theme::apply(&ctx);
            self.themed = true;
        }
        self.poll_job(&ctx);
        self.handle_dropped_files(&ctx);
        self.current = self.editor.build(&self.base, &self.common, &self.overrides);
        self.poll_check(&ctx);
        self.shortcuts(&ctx);

        egui::Panel::top("top")
            .frame(egui::Frame::new().fill(theme::PANEL))
            .show(ui, |ui| self.top_bar(ui));
        if self.tab != Tab::Home {
            egui::Panel::left("side")
                .resizable(true)
                .default_size(350.0)
                .min_size(300.0)
                .frame(egui::Frame::new().fill(theme::PANEL).inner_margin(8))
                .show(ui, |ui| {
                    egui::ScrollArea::vertical().show(ui, |ui| self.side_panel(ui));
                });
        }
        let usage = self.plate.extruder_usage();
        filament_window(
            &ctx,
            &mut self.filament_window,
            &mut self.editor,
            &self.base,
            &mut self.common,
            &self.overrides,
            self.current.as_ref().ok(),
            &usage,
            &mut self.filament_drafts,
        );
        let save = profile_window(
            &ctx,
            &mut self.profile_dialog,
            &mut self.editor,
            &self.base,
            &mut self.common,
            &self.overrides,
            self.current.as_ref().ok(),
        );
        if save {
            self.save_profile();
        }
        settings_window(
            &ctx,
            &mut self.all_settings,
            &mut self.editor,
            &self.base,
            &mut self.common,
            &self.overrides,
            self.current.as_ref().ok(),
        );
        self.calibration_window(&ctx);
        self.printer_picker(&ctx);
        self.confirm_new_window(&ctx);
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(theme::CANVAS))
            .show(ui, |ui| {
                if self.tab == Tab::Home {
                    let canvas = ui.available_rect_before_wrap();
                    self.load_recent_entry(&ctx);
                    match home_page::show(ui, &self.recent, &self.recent_entries) {
                        Some(HomeAction::New) => self.request_new_project(),
                        Some(HomeAction::Open) => self.pick_project(&ctx),
                        Some(HomeAction::Recent(path)) => self.open_paths(&[path]),
                        Some(HomeAction::Forget(path)) => {
                            self.recent.retain(|other| *other != path);
                        }
                        Some(HomeAction::ClearAll) => {
                            self.recent.clear();
                            self.recent_entries.clear();
                        }
                        None => {}
                    }
                    self.notifications(&ctx, canvas, 0.0);
                    return;
                }
                if self.tab == Tab::Device {
                    let canvas = ui.available_rect_before_wrap();
                    self.device_page(ui);
                    self.notifications(&ctx, canvas, 0.0);
                    return;
                }
                if self.tab == Tab::Project {
                    let canvas = ui.available_rect_before_wrap();
                    let plates = self.plates.all(&self.plate);
                    project_page::show(ui, &mut self.info, self.project_path.as_deref(), &plates);
                    self.notifications(&ctx, canvas, 0.0);
                    return;
                }
                egui::Panel::top("plates")
                    .resizable(false)
                    .exact_size(30.0)
                    .frame(egui::Frame::new().fill(theme::PANEL).inner_margin(3))
                    .show(ui, |ui| self.plate_bar(ui));
                let preview = self.tab == Tab::Preview;
                if preview && self.sliced.is_some() {
                    egui::Panel::right("layers")
                        .resizable(false)
                        .exact_size(64.0)
                        .frame(egui::Frame::new().fill(theme::CANVAS))
                        .show(ui, |ui| self.layer_slider(ui));
                }
                let canvas = ui.available_rect_before_wrap();
                self.show_3d(ui);
                if preview {
                    if self.sliced.is_some() {
                        self.legend(&ctx, canvas);
                        self.moves_slider(&ctx, canvas);
                        self.gcode_view(&ctx, canvas);
                    } else {
                        egui::Area::new(egui::Id::unique("no_slice"))
                            .pivot(Align2::CENTER_TOP)
                            .fixed_pos(canvas.center_top() + Vec2::new(0.0, 16.0))
                            .show(&ctx, |ui| {
                                ui.label(
                                    RichText::new(tr("Slice the plate to see the layers."))
                                        .color(theme::TEXT),
                                );
                            });
                    }
                } else {
                    self.toolbar(&ctx, canvas);
                    self.paint_panel(&ctx, canvas);
                    self.layer_panel(&ctx, canvas);
                    self.object_info(&ctx, canvas);
                    self.cut_window(&ctx, canvas);
                }
                // Above the slider along the bottom of the preview.
                let lift = if preview && self.sliced.is_some() {
                    40.0
                } else {
                    0.0
                };
                self.notifications(&ctx, canvas, lift);
            });
        if let Some(wizard) = &mut self.wizard
            && let Some(end) = wizard.show(&ctx)
        {
            self.wizard = None;
            self.finish_setup(end);
        }
        self.poll_load(&ctx);
        // A change is one step once the mouse is let go, and a text once it
        // is left.
        if !ctx.input(|i| i.pointer.any_down()) && !ctx.egui_wants_keyboard_input() {
            self.plates.settle(&self.plate);
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use slicer_ui::plate::Model;
    use slicer_ui::project::{is_project, load_project};

    #[test]
    fn toggle_mode_switches_modes_and_puts_tools_away() {
        let mut app = App::new(&[], None);
        let model = Model::from_mesh("cube", Mesh::cuboid(10.0, 10.0, 2.0)).unwrap();
        app.plate.add(model, &app.base);
        app.plate.select_only(0);
        app.open_cut();
        assert!(app.cut.is_some());

        app.toggle_mode(Mode::Move);
        assert_eq!(app.mode, Mode::Move);
        assert!(app.cut.is_none());
        app.measure = Some(Vec::new());
        app.toggle_mode(Mode::Rotate);
        assert_eq!(app.mode, Mode::Rotate);
        assert!(app.measure.is_none());
        app.toggle_mode(Mode::Rotate);
        assert_eq!(app.mode, Mode::All);
    }

    /// A symbol the built-in fonts lack shows as a box on the desktop; the
    /// browser draws it itself, which can stop the page for 0.4 s.
    #[test]
    fn the_fonts_have_every_symbol_in_the_source() {
        fn sources(folder: &Path, found: &mut Vec<PathBuf>) {
            for entry in std::fs::read_dir(folder).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    sources(&path, found);
                } else {
                    found.push(path);
                }
            }
        }
        let mut files = Vec::new();
        let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        sources(&folder, &mut files);
        assert!(files.len() > 20);

        let ctx = egui::Context::default();
        // The fonts are loaded in the first frame.
        let mut output = ctx.run_ui(egui::RawInput::default(), |_| {});
        output.textures_delta.clear();
        let font = FontId::proportional(12.0);
        for path in files {
            let text = std::fs::read_to_string(&path).unwrap();
            let code = text
                .lines()
                .filter(|line| !line.trim_start().starts_with("//"));
            for symbol in code.flat_map(str::chars).filter(|c| !c.is_ascii()) {
                let known = ctx.fonts_mut(|fonts| fonts.has_glyph(&font, symbol));
                assert!(known, "{symbol:?} in {}", path.display());
            }
        }
    }

    /// Files for the tests below, in a folder of their own.
    fn files(test: &str, files: &[(&str, Vec<u8>)]) -> (PathBuf, Vec<PathBuf>) {
        let folder = std::env::temp_dir().join(format!("spaghetti-{test}-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let paths = files.iter().map(|(name, bytes)| {
            let path = folder.join(name);
            std::fs::write(&path, bytes).unwrap();
            path
        });
        let paths = paths.collect();
        (folder, paths)
    }

    fn cube_stl(size: f64) -> Vec<u8> {
        slicer_formats::write_stl_binary(&Mesh::cuboid(size, size, size))
    }

    #[test]
    fn files_open_in_the_background_in_their_order() {
        let (folder, paths) = files(
            "open",
            &[
                ("large.stl", cube_stl(20.0)),
                ("broken.stl", b"no model".to_vec()),
                ("small.stl", cube_stl(5.0)),
            ],
        );
        let mut app = App::new(&paths, None);
        let ctx = egui::Context::default();
        app.poll_load(&ctx);
        assert_eq!(app.opening().as_deref(), Some("large.stl"));
        assert!(app.slice_blocker().unwrap().contains("large.stl"));

        let started = std::time::Instant::now();
        while app.opening().is_some() && started.elapsed().as_secs() < 60 {
            std::thread::sleep(std::time::Duration::from_millis(5));
            app.poll_load(&ctx);
        }
        let names: Vec<&str> = (app.plate.items.iter())
            .map(|item| item.model.name.as_str())
            .collect();
        assert_eq!(names, ["large.stl", "small.stl"]);
        let errors: Vec<&Note> = (app.notes.iter())
            .filter(|note| note.level == Level::Error)
            .collect();
        assert_eq!(errors.len(), 1, "{:?}", app.notes);
        assert!(errors[0].text.starts_with("broken.stl: "));
        assert!(app.slice_blocker().is_none());
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn slicing_all_plates_waits_for_a_file_being_opened() {
        let (folder, paths) = files("plates", &[("a.stl", cube_stl(20.0))]);
        let mut app = App::new(&[], None);
        let ctx = egui::Context::default();
        let cube = || Model::from_mesh("cube", Mesh::cuboid(10.0, 10.0, 2.0)).unwrap();
        app.plate.add(cube(), &app.base);
        app.change_plates(|plates, plate, sliced| {
            let index = plates.push();
            plates.switch(index, plate, sliced);
        });
        app.plate.add(cube(), &app.base);
        app.show_plate(0);

        app.open_paths(&paths);
        app.poll_load(&ctx);
        assert!(app.opening().is_some());
        app.slice_all(&ctx);
        assert!(app.job.is_none() && app.queue.is_empty());
        assert_eq!(app.plates.current(), 0);
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn a_new_project_drops_files_still_being_opened() {
        let (folder, paths) = files(
            "drop",
            &[("a.stl", cube_stl(20.0)), ("b.stl", cube_stl(5.0))],
        );
        let mut app = App::new(&paths, None);
        let ctx = egui::Context::default();
        app.poll_load(&ctx);
        app.new_project();
        std::thread::sleep(std::time::Duration::from_millis(50));
        app.poll_load(&ctx);
        assert!(app.opening().is_none());
        assert!(app.plate.items.is_empty());
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn a_new_slice_shows_its_top_layer() {
        let mut app = App::new(&[], None);
        let model = Model::from_mesh("cube", Mesh::cuboid(10.0, 10.0, 2.0)).unwrap();
        app.plate.add(model, &app.base);
        let ctx = egui::Context::default();
        app.start_slice(&ctx);
        assert!(app.job.is_some(), "{:?}", app.notes);
        let started = std::time::Instant::now();
        let limit = std::time::Duration::from_secs(120);
        while app.sliced.is_none() && started.elapsed() < limit {
            std::thread::sleep(std::time::Duration::from_millis(20));
            app.poll_job(&ctx);
        }

        let layers = app.sliced.as_ref().unwrap().result.toolpaths.layers.len();
        assert!(layers > 1);
        assert_eq!(app.layer, layers - 1);
        assert_eq!(app.top_layer(), layers - 1);
    }

    #[test]
    fn a_slice_brings_the_text_only_for_the_open_gcode_view() {
        let mut app = App::new(&[], None);
        let model = Model::from_mesh("cube", Mesh::cuboid(10.0, 10.0, 2.0)).unwrap();
        app.plate.add(model, &app.base);
        let ctx = egui::Context::default();
        let mut slice = |open: bool| {
            app.gcode_open = open;
            app.sliced = None;
            app.start_slice(&ctx);
            let started = std::time::Instant::now();
            while app.sliced.is_none() && started.elapsed().as_secs() < 120 {
                std::thread::sleep(std::time::Duration::from_millis(20));
                app.poll_job(&ctx);
            }
            let brought = app.sliced.as_ref().unwrap().result.output.gcode.clone();
            let lines = app.sliced.as_ref().unwrap().gcode.len();
            app.ensure_gcode_text();
            let sliced = app.sliced.as_ref().unwrap();
            (brought, lines, sliced.result.output.gcode.clone())
        };
        let (brought, lines, text) = slice(true);
        assert_eq!(brought, text);
        assert_eq!(lines, text.lines().count());
        // With the view closed the text is written when it is needed, and
        // is the same.
        let (brought, _, later) = slice(false);
        assert!(brought.is_empty());
        assert_eq!(later, text);
        // Nor does a plate with others to slice after it bring it.
        app.gcode_open = true;
        app.queue = vec![0];
        app.start_slice(&ctx);
        assert!(!app.job_request.as_ref().unwrap().keep_text);
    }

    #[test]
    fn quick_save_writes_to_the_project_it_remembered() {
        let mut app = App::new(&[], None);
        let model = Model::from_mesh("cube", Mesh::cuboid(10.0, 10.0, 2.0)).unwrap();
        app.plate.add(model, &app.base);
        let path =
            std::env::temp_dir().join(format!("spaghetti-quick-save-{}.3mf", std::process::id()));
        let _ = std::fs::remove_file(&path);

        app.write_project(&path);
        assert!(
            app.notes.iter().all(|note| note.level != Level::Error),
            "{:?}",
            app.notes
        );
        assert_eq!(app.project_path.as_deref(), Some(path.as_path()));
        // It is listed as recent, with the picture the file carries.
        assert_eq!(app.recent, std::slice::from_ref(&path));
        let entry = project_picture::read(&egui::Context::default(), &path);
        assert!(entry.exists && entry.picture.is_some() && entry.date.is_some());
        let bytes = platform::read(&path).unwrap();
        assert!(is_project(&bytes));
        assert_eq!(load_project(&bytes).unwrap().0.plates[0].items.len(), 1);

        // Ctrl+S goes to the same file again, without a dialog.
        std::fs::remove_file(&path).unwrap();
        app.save_project_now();
        assert!(path.exists());
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn remember_keeps_the_newest_first_without_duplicates() {
        let project = |index: usize| PathBuf::from(format!("project-{index}.3mf"));
        let mut recent = Vec::new();
        for index in 0..RECENT_MAX + 2 {
            remember(&mut recent, &project(index));
        }
        assert_eq!(recent.len(), RECENT_MAX);
        assert_eq!(recent[0], project(RECENT_MAX + 1));
        assert_eq!(recent[RECENT_MAX - 1], project(2));

        // One already in the list moves to the front instead of repeating.
        remember(&mut recent, &project(5));
        assert_eq!(recent.len(), RECENT_MAX);
        assert_eq!(recent[0], project(5));
        assert_eq!(recent[1], project(RECENT_MAX + 1));
        assert_eq!(recent.iter().filter(|path| **path == project(5)).count(), 1);
    }

    #[test]
    fn new_project_empties_the_plate() {
        let mut app = App::new(&[], None);
        let model = Model::from_mesh("cube", Mesh::cuboid(10.0, 10.0, 2.0)).unwrap();
        app.plate.add(model, &app.base);
        app.project_path = Some(PathBuf::from("a.3mf"));
        app.project_printer = Some("Bambu Lab X1 Carbon 0.4 nozzle".into());

        // Models on the plate are only discarded after asking.
        app.request_new_project();
        assert!(app.confirm_new);
        assert_eq!(app.plate.items.len(), 1);

        app.new_project();
        assert!(app.plate.items.is_empty());
        assert!(app.project_path.is_none());
        assert!(app.project_printer.is_none());
        assert!(!app.confirm_new);
    }

    #[test]
    fn distance_between_the_two_selected_models_is_measured() {
        let mut app = App::new(&[], None);
        let cube = || Model::from_mesh("cube", Mesh::cuboid(10.0, 10.0, 10.0)).unwrap();
        app.plate.add(cube(), &app.base);
        app.plate.add(cube(), &app.base);
        // 10 mm either side of the bed's middle puts the centres of two
        // cubes of 10 mm 20 mm apart, which leaves a gap of 10 mm.
        let middle = app.base.bed_size_x / 2.0;
        for (index, offset) in [(0, -10.0), (1, 10.0)] {
            if let Some(item) = app.plate.items.get_mut(index) {
                item.placement.center[0] = middle + offset;
            }
        }

        // With a single model selected the command does nothing.
        app.plate.select_only(0);
        app.measure = Some(Vec::new());
        let before = app.notes.len();
        app.distance_between_selected();
        assert_eq!(app.notes.len(), before);

        app.plate.toggle_selected(1);
        app.distance_between_selected();

        let last = app.notes.last().unwrap();
        assert_eq!(last.level, Level::Info);
        assert!(
            last.text.starts_with("Closest distance 10.00 mm"),
            "{}",
            last.text
        );
        // The measurement is drawn between the two closest points.
        let points = app.measure.clone().unwrap();
        assert_eq!(points.len(), 2);
        let drawn = slicer_ui::scene::measure(points[0], points[1]);
        assert!((drawn.distance - 10.0).abs() < 1e-6, "{drawn:?}");
    }

    #[test]
    fn shift_click_measures_the_thickness_of_the_wall() {
        let mut app = App::new(&[], None);
        let cube = Model::from_mesh("cube", Mesh::cuboid(10.0, 10.0, 10.0)).unwrap();
        app.plate.add(cube, &app.base);
        let placed = {
            let item = app.plate.items.first().unwrap();
            placed_mesh(&item.model, &item.placement)
        };
        // The cube stands on the bed, from z = 0 to z = 10.
        let (low, high) = placed.bounds().unwrap();
        assert!(low[2].abs() < 1e-9, "{low:?}");
        assert!((high[2] - 10.0).abs() < 1e-9, "{high:?}");

        // A triangle of the top face: all three corners lie at z = 10.
        let top = placed
            .triangles
            .iter()
            .position(|corners| {
                corners
                    .iter()
                    .all(|&index| (placed.vertices[index as usize][2] - 10.0).abs() < 1e-9)
            })
            .unwrap();
        let [a, b, c] = placed.triangles[top].map(|index| placed.vertices[index as usize]);
        let point = [0, 1, 2].map(|axis| (a[axis] + b[axis] + c[axis]) / 3.0);

        app.measure = Some(Vec::new());
        app.wall_thickness_at(0, top, point);

        let last = app.notes.last().unwrap();
        assert_eq!(last.level, Level::Info);
        assert_eq!(last.text, "Wall thickness 10.00 mm");
        // The measured stretch runs from the click down through the model.
        let points = app.measure.clone().unwrap();
        assert_eq!(points.len(), 2);
        let drawn = slicer_ui::scene::measure(points[0], points[1]);
        assert!((drawn.distance - 10.0).abs() < 1e-6, "{drawn:?}");
    }
}
