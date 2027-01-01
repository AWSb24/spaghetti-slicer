//! Slicing and opening files in the background, and saving the result.
//!
//! On the desktop a slice runs in a thread of its own; in the browser, which
//! has no threads, in a Web Worker (see `worker.rs`).

use std::borrow::Cow;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::Duration;

use web_time::Instant;

use slicer_core::{Diagnose, Diagnostic, Diagnostics, Mesh};
use slicer_fdm::{Progress, Step, Toolpaths};
use slicer_gcode::{GcodeMap, ObjectUsage, Output, Usage};
use slicer_profiles::Settings;

use crate::plate::{PlateOwnSettings, toolpath_bounds};
use crate::project::Opened;

/// Everything a slice needs. Owned, so it can move to another thread.
#[derive(Debug, Clone)]
pub struct SliceRequest {
    /// The models, rotated, scaled and placed in bed coordinates.
    pub objects: Vec<Mesh>,
    /// Settings to slice with.
    pub settings: Settings,
    /// The settings, height ranges, modifiers, negative volumes and
    /// support volumes of every object of its own, in the order of
    /// `objects` (see [`crate::plate::Plate::own_settings`]).
    pub own: PlateOwnSettings,
    /// Whether the result carries the G-code text; `false` for a preview
    /// only, whose text is written again by [`gcode_text`] when it is
    /// needed.
    pub keep_text: bool,
}

/// A finished slice.
#[derive(Debug, Clone)]
pub struct SliceResult {
    /// Paths of every layer, in bed coordinates.
    pub toolpaths: Toolpaths,
    /// The G-code and its statistics.
    pub output: Output,
    /// Where every path of `toolpaths` is in `output.gcode`, and the values
    /// it prints with. `None` once the G-code was changed after writing (by
    /// a calibration), so that the lines no longer match.
    pub map: Option<GcodeMap>,
    /// Warnings about the mesh and the print.
    pub warnings: Vec<Diagnostic>,
}

/// Slices `request` in the calling thread. Gives up with the
/// `slicing.cancelled` error soon after `stop` is set. `progress` follows
/// the steps.
pub fn slice(
    request: &SliceRequest,
    stop: &AtomicBool,
    progress: &Progress,
) -> Result<SliceResult, Diagnostic> {
    let settings = &request.settings;
    let mut warnings = Diagnostics::new();
    let toolpaths = slicer_fdm::generate_plate_with_own_settings(
        &request.objects,
        request.own.borrowed(),
        slicer_fdm::Placement::AsGiven,
        settings,
        &mut warnings,
        stop,
        progress,
    )
    .map_err(|e| e.diagnostic())?;
    let mut warnings = warnings.as_slice().to_vec();
    if let Some((lo, hi)) = toolpath_bounds(&toolpaths) {
        let bed = [settings.bed_size_x, settings.bed_size_y];
        if (0..2).any(|a| lo[a] < 0.0 || hi[a] > bed[a]) {
            warnings.push(Diagnostic::warning(
                "ui.paths_off_bed",
                "skirt or brim reach over the edge of the bed; move the model inwards",
            ));
        }
    }
    if stop.load(Ordering::Relaxed) {
        return Err(slicer_fdm::FdmError::Cancelled.diagnostic());
    }
    let (output, map) = if request.keep_text {
        write(&toolpaths, request, stop, progress)?
    } else {
        preview(&toolpaths, request, stop, progress)?
    };
    Ok(SliceResult {
        toolpaths,
        output,
        map: Some(map),
        warnings,
    })
}

/// The statistics of the G-code of `toolpaths` and where every path is in
/// it, with the pictures of the plate counted in, but without keeping the
/// text (see [`SliceRequest::keep_text`]). `stop` and `progress` are as in
/// [`write`]; the pictures cannot be stopped, so they are left out when
/// `stop` is set by then.
fn preview(
    toolpaths: &Toolpaths,
    request: &SliceRequest,
    stop: &AtomicBool,
    progress: &Progress,
) -> Result<(Output, GcodeMap), Diagnostic> {
    let settings = &request.settings;
    let (stats, mut map) = slicer_gcode::preview_gcode(toolpaths, settings, stop, progress)
        .map_err(|e| e.diagnostic())?;
    if stop.load(Ordering::Relaxed) {
        return Err(slicer_fdm::FdmError::Cancelled.diagnostic());
    }
    let pictures = slicer_gcode::thumbnails::pictures(
        &request.objects,
        slicer_fdm::Placement::AsGiven,
        settings,
    )
    .map_err(|e| Diagnostic::error("thumbnail.encode", e.to_string()))?;
    // The pictures go in above the paths.
    map.shift(slicer_gcode::thumbnails::lines_of(&pictures));
    let output = Output {
        gcode: String::new(),
        stats,
    };
    Ok((output, map))
}

/// The G-code of `toolpaths` as [`slice`] writes it, with the pictures of
/// the plate: for a slice made with [`SliceRequest::keep_text`] `false`,
/// which carries no text. `stop` and `progress` are as in [`slice`].
pub fn gcode_text(
    toolpaths: &Toolpaths,
    request: &SliceRequest,
    stop: &AtomicBool,
    progress: &Progress,
) -> Result<String, Diagnostic> {
    write(toolpaths, request, stop, progress).map(|(output, _)| output.gcode)
}

/// Streams the G-code that [`gcode_text`] returns into `sink`, one layer in
/// memory at a time: the same bytes, but no complete text.
pub fn write_gcode_stream(
    toolpaths: &Toolpaths,
    request: &SliceRequest,
    stop: &AtomicBool,
    progress: &Progress,
    sink: &mut dyn std::io::Write,
) -> Result<(), Diagnostic> {
    let settings = &request.settings;
    let pictures = slicer_gcode::thumbnails::pictures(
        &request.objects,
        slicer_fdm::Placement::AsGiven,
        settings,
    )
    .map_err(|e| Diagnostic::error("thumbnail.encode", e.to_string()))?;
    slicer_gcode::write_gcode_with_pictures_to(toolpaths, settings, stop, progress, &pictures, sink)
        .map(|_| ())
        .map_err(|e| e.diagnostic())
}

/// Writes the G-code of `toolpaths` with the pictures of the plate, and
/// where every path is in it. The writer gives up with `slicing.cancelled`
/// once `stop` is set; the pictures cannot be stopped, so they are left out
/// when it is set by then.
fn write(
    toolpaths: &Toolpaths,
    request: &SliceRequest,
    stop: &AtomicBool,
    progress: &Progress,
) -> Result<(Output, GcodeMap), Diagnostic> {
    let settings = &request.settings;
    let (mut output, mut map) =
        slicer_gcode::write_gcode_mapped(toolpaths, settings, stop, progress)
            .map_err(|e| e.diagnostic())?;
    if stop.load(Ordering::Relaxed) {
        return Err(slicer_fdm::FdmError::Cancelled.diagnostic());
    }
    let lines = line_count(&output.gcode);
    slicer_gcode::thumbnails::add_thumbnails(
        &mut output.gcode,
        &request.objects,
        slicer_fdm::Placement::AsGiven,
        settings,
    )
    .map_err(|e| Diagnostic::error("thumbnail.encode", e.to_string()))?;
    // The pictures go in above the paths.
    map.shift(line_count(&output.gcode).saturating_sub(lines));
    Ok((output, map))
}

/// The number of lines of `text`.
fn line_count(text: &str) -> usize {
    text.lines().count()
}

/// A slice running in the background: in a thread on the desktop, in a
/// Web Worker in the browser.
///
/// Dropping the job asks the slice to stop; its result is then discarded.
#[derive(Debug)]
pub struct SliceJob {
    stop: Arc<AtomicBool>,
    progress: Arc<Progress>,
    started: Instant,
    result: Receiver<Result<SliceResult, Diagnostic>>,
    /// The worker that slices; it posts progress and the result back.
    #[cfg(target_arch = "wasm32")]
    worker: crate::worker::WorkerJob<SliceResult>,
}

impl SliceJob {
    /// Starts slicing. `notify` is called when the result is ready, for
    /// example to wake up the window: on the desktop from the background
    /// thread.
    pub fn start(request: SliceRequest, notify: impl FnOnce() + Send + 'static) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let progress = Arc::new(Progress::new());
        let (sender, result) = mpsc::channel();
        #[cfg(not(target_arch = "wasm32"))]
        {
            let (thread_stop, thread_progress) = (Arc::clone(&stop), Arc::clone(&progress));
            std::thread::spawn(move || {
                let outcome = slice(&request, &thread_stop, &thread_progress);
                // The receiver is gone if the job was dropped; nobody waits
                // then.
                let _ = sender.send(outcome);
                notify();
            });
        }
        #[cfg(target_arch = "wasm32")]
        let worker = crate::worker::WorkerJob::start(
            &crate::worker::Work::slice(&request),
            sender,
            Arc::clone(&progress),
            notify,
        );
        Self {
            stop,
            progress,
            started: Instant::now(),
            result,
            #[cfg(target_arch = "wasm32")]
            worker,
        }
    }

    /// Asks the slice to stop. The result then is the `slicing.cancelled`
    /// error, or the finished slice if it was already done. In the browser
    /// the worker is stopped at once.
    pub fn cancel(&self) {
        self.stop.store(true, Ordering::Relaxed);
        #[cfg(target_arch = "wasm32")]
        self.worker.cancel();
    }

    /// Whether [`SliceJob::cancel`] was called.
    pub fn is_cancelling(&self) -> bool {
        self.stop.load(Ordering::Relaxed)
    }

    /// The step the slice is in and the share of the whole that is done,
    /// from 0 to 1.
    pub fn progress(&self) -> (Step, f64) {
        (self.progress.step(), self.progress.fraction())
    }

    /// Time since the slice started.
    pub fn elapsed(&self) -> Duration {
        self.started.elapsed()
    }

    /// The result once the slice has ended, `None` while it runs.
    pub fn try_result(&self) -> Option<Result<SliceResult, Diagnostic>> {
        match self.result.try_recv() {
            Ok(outcome) => Some(outcome),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => Some(Err(Diagnostic::error(
                "ui.slice_failed",
                "slicing stopped unexpectedly",
            ))),
        }
    }

    /// Waits for the result. For tests and command line use.
    pub fn wait(self) -> Result<SliceResult, Diagnostic> {
        self.result.recv().unwrap_or_else(|_| {
            Err(Diagnostic::error(
                "ui.slice_failed",
                "slicing stopped unexpectedly",
            ))
        })
    }
}

impl Drop for SliceJob {
    fn drop(&mut self) {
        self.cancel();
    }
}

/// A model or project file being read in the background: in a Web Worker in
/// the browser, where reading a large one would freeze the page, and in a
/// thread elsewhere. Dropping the job discards what is read.
#[derive(Debug)]
pub struct LoadJob {
    result: Receiver<OpenedFile>,
    #[cfg(target_arch = "wasm32")]
    _worker: crate::worker::WorkerJob<(Opened, Diagnostics)>,
}

/// What [`open_file`](crate::project::open_file) returns.
pub type OpenedFile = Result<(Opened, Diagnostics), Diagnostic>;

impl LoadJob {
    /// Starts reading the file `bytes` called `name`, as
    /// [`open_file`](crate::project::open_file) does. `notify` is called when
    /// the result is ready.
    pub fn start(name: String, bytes: Vec<u8>, notify: impl FnOnce() + Send + 'static) -> Self {
        let (sender, result) = mpsc::channel();
        #[cfg(not(target_arch = "wasm32"))]
        std::thread::spawn(move || {
            // The receiver is gone if the job was dropped; nobody waits
            // then.
            let _ = sender.send(crate::project::open_file(&name, &bytes));
            notify();
        });
        Self {
            result,
            #[cfg(target_arch = "wasm32")]
            _worker: crate::worker::WorkerJob::start(
                &crate::worker::Work::open(&name, &bytes),
                sender,
                Arc::new(Progress::new()),
                notify,
            ),
        }
    }

    /// The file once it has been read, `None` while that runs.
    pub fn try_result(&self) -> Option<OpenedFile> {
        match self.result.try_recv() {
            Ok(outcome) => Some(outcome),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => Some(Err(Diagnostic::error(
                "ui.load_failed",
                "opening stopped unexpectedly",
            ))),
        }
    }
}

/// Checks `request` as slicing it would, without making paths
/// ([`slicer_fdm::check_plate`]): the warnings, such as repaired meshes, or
/// the error that would stop the slice.
pub fn check(request: &SliceRequest) -> Result<Vec<Diagnostic>, Diagnostic> {
    let mut diagnostics = Diagnostics::new();
    slicer_fdm::check_plate(
        &request.objects,
        request.own.borrowed(),
        slicer_fdm::Placement::AsGiven,
        &request.settings,
        &mut diagnostics,
    )
    .map_err(|error| error.diagnostic())?;
    Ok(diagnostics.as_slice().to_vec())
}

/// A check of a plate running in the background, so that a large model
/// does not hold up the window.
#[derive(Debug)]
pub struct CheckJob {
    result: Receiver<Result<Vec<Diagnostic>, Diagnostic>>,
}

impl CheckJob {
    /// Whether checks run at all: not in the browser (see [`Self::start`]).
    pub const AVAILABLE: bool = cfg!(not(target_arch = "wasm32"));

    /// Starts checking `request` in a thread of its own; `notify` is called
    /// when the result is ready. `None` in the browser, which has no
    /// threads: there the slice reports the same problems.
    pub fn start(request: SliceRequest, notify: impl FnOnce() + Send + 'static) -> Option<Self> {
        #[cfg(target_arch = "wasm32")]
        {
            let _ = (request, notify);
            None
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let (sender, result) = mpsc::channel();
            std::thread::spawn(move || {
                // The receiver is gone if the job was dropped; nobody waits
                // then.
                let _ = sender.send(check(&request));
                notify();
            });
            Some(Self { result })
        }
    }

    /// The result once the check has ended, `None` while it runs. A thread
    /// that ended without a result gives the error `ui.check_failed`.
    pub fn try_result(&self) -> Option<Result<Vec<Diagnostic>, Diagnostic>> {
        match self.result.try_recv() {
            Ok(result) => Some(result),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => Some(Err(Diagnostic::error(
                "ui.check_failed",
                "checking stopped unexpectedly",
            ))),
        }
    }
}

/// Whether a file name asks for the `.gcode.3mf` container of Bambu Lab
/// printers instead of plain G-code.
pub fn is_gcode_3mf(name: &str) -> bool {
    name.to_lowercase().ends_with(".gcode.3mf")
}

/// The file content to save for `name`: plain G-code, or the G-code in a
/// `.gcode.3mf` container if the name ends that way. `objects` are the
/// meshes the slice was made from, for the pictures of the plate in the
/// container. Plain G-code is borrowed from `output`, so saving it makes no
/// second copy of the text.
pub fn encode_output<'a>(
    output: &'a Output,
    settings: &Settings,
    objects: &[Mesh],
    name: &str,
) -> Result<Cow<'a, [u8]>, Diagnostic> {
    if !is_gcode_3mf(name) {
        return Ok(Cow::Borrowed(output.gcode.as_bytes()));
    }
    let [large, small] = [
        slicer_formats::PLATE_THUMBNAIL_SIZE,
        slicer_formats::PLATE_THUMBNAIL_SMALL_SIZE,
    ];
    let mut pictures = slicer_gcode::thumbnails::render_thumbnails(
        objects,
        slicer_fdm::Placement::AsGiven,
        &[[large, large], [small, small]],
        settings,
    )
    .map_err(|e| Diagnostic::error("thumbnail.encode", e.to_string()))?
    .into_iter()
    .map(|picture| picture.png);
    let info = slicer_formats::PrintInfo {
        seconds: output.stats.print_time_s,
        weight_g: output.stats.filament_weight_g,
        filament_m: output.stats.filament_length_mm / 1000.0,
        layers: output.stats.layers,
        nozzle_diameter: settings.nozzle_diameter,
        thumbnail: pictures.next().unwrap_or_default(),
        thumbnail_small: pictures.next().unwrap_or_default(),
        filaments: slicer_gcode::filaments(&output.stats, settings),
        layer_filaments: output.stats.layer_filaments.clone(),
        machine: slicer_gcode::machine(settings),
    };
    slicer_formats::write_gcode_3mf(&output.gcode, &info)
        .map(Cow::Owned)
        .map_err(|e| e.diagnostic())
}

/// Suggested name of the G-code file for a model file: its stem with the
/// new extension, e.g. `benchy.stl` becomes `benchy.gcode`.
pub fn output_name(model_name: &str, gcode_3mf: bool) -> String {
    let lower = model_name.to_lowercase();
    let stem = [".gcode.3mf", ".3mf", ".stl", ".obj", ".amf", ".svg"]
        .iter()
        .find(|ext| lower.ends_with(*ext))
        .map_or(model_name, |ext| {
            &model_name[..model_name.len() - ext.len()]
        });
    let stem = if stem.is_empty() { "model" } else { stem };
    let extension = if gcode_3mf { "gcode.3mf" } else { "gcode" };
    format!("{stem}.{extension}")
}

/// `name` with the extension for the chosen format added unless it is
/// there already. File dialogs do not always add it.
pub fn with_output_extension(name: &str, gcode_3mf: bool) -> String {
    let lower = name.to_lowercase();
    match (gcode_3mf, lower.ends_with(".gcode"), is_gcode_3mf(&lower)) {
        (true, _, true) | (false, true, _) => name.to_owned(),
        (true, true, _) => format!("{name}.3mf"),
        (true, false, _) => format!("{name}.gcode.3mf"),
        (false, false, _) => format!("{name}.gcode"),
    }
}

/// A duration in seconds as `1h 02m 03s`.
pub fn format_duration(seconds: f64) -> String {
    let seconds = seconds.max(0.0).round() as u64;
    format!(
        "{}h {:02}m {:02}s",
        seconds / 3600,
        seconds / 60 % 60,
        seconds % 60
    )
}

/// The rows of the legend's per-object table: the name of every object
/// that has a share of the print (`names[i]` for object `i`, "Object n"
/// where there is none), and what belongs to no object (skirt, brim,
/// supports, prime tower) as `other`.
pub fn object_usage_rows(
    objects: &[ObjectUsage],
    names: &[String],
    other: &str,
) -> Vec<(String, Usage)> {
    objects
        .iter()
        .map(|entry| {
            let name = match entry.object {
                Some(index) => names
                    .get(index as usize)
                    .cloned()
                    .unwrap_or_else(|| format!("Object {}", index + 1)),
                None => other.to_owned(),
            };
            (name, entry.usage)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    /// A 10 mm cube centred at `center`.
    fn cube_at(center: [f64; 2]) -> Mesh {
        let mut mesh = Mesh::cuboid(10.0, 10.0, 2.0);
        mesh.translate([center[0] - 5.0, center[1] - 5.0, 0.0]);
        mesh
    }

    fn request() -> SliceRequest {
        SliceRequest {
            objects: vec![cube_at([60.0, 130.0])],
            settings: Settings::default(),
            own: PlateOwnSettings::default(),
            keep_text: true,
        }
    }

    #[test]
    fn legend_rows_name_the_objects_and_the_rest() {
        let usage = |seconds: f64| Usage {
            print_time_s: seconds,
            filament_length_mm: seconds * 10.0,
            filament_weight_g: seconds / 10.0,
        };
        let objects = [
            ObjectUsage {
                object: Some(1),
                usage: usage(60.0),
            },
            ObjectUsage {
                object: Some(3),
                usage: usage(30.0),
            },
            ObjectUsage {
                object: None,
                usage: usage(5.0),
            },
        ];
        let names = vec!["Cube".to_owned(), "Benchy".to_owned()];
        let rows = object_usage_rows(&objects, &names, "Other");
        let named: Vec<&str> = rows.iter().map(|(name, _)| name.as_str()).collect();
        assert_eq!(named, ["Benchy", "Object 4", "Other"]);
        assert_eq!(rows[0].1.print_time_s, 60.0);
    }

    #[test]
    fn checking_finds_what_slicing_would() {
        assert!(check(&request()).is_ok());

        let too_tall = SliceRequest {
            objects: vec![Mesh::cuboid(10.0, 10.0, 300.0)],
            ..request()
        };
        assert_eq!(check(&too_tall).unwrap_err().code, "slicing.too_large");
        let sliced = slice(&too_tall, &AtomicBool::new(false), &Progress::new());
        assert_eq!(sliced.err().unwrap().code, "slicing.too_large");
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_check_runs_in_the_background() {
        let (tx, rx) = mpsc::channel();
        let job = CheckJob::start(request(), move || {
            let _ = tx.send(());
        })
        .unwrap();
        rx.recv_timeout(Duration::from_secs(60)).unwrap();
        assert!(matches!(job.try_result(), Some(Ok(_))));
    }

    #[test]
    fn background_slice_delivers_gcode() {
        let (tx, rx) = mpsc::channel();
        let job = SliceJob::start(request(), move || {
            let _ = tx.send(());
        });
        rx.recv_timeout(Duration::from_secs(60)).unwrap();
        let result = job.try_result().unwrap().unwrap();
        assert_eq!(result.output.stats.layers, 10);
        assert_eq!(result.toolpaths.layers.len(), 10);
        assert!(result.output.gcode.contains(";LAYER_CHANGE"));
        // The model sits 50 mm left of and 20 mm behind the bed centre.
        let (lo, hi) = toolpath_bounds(&result.toolpaths).unwrap();
        let center = [(lo[0] + hi[0]) / 2.0, (lo[1] + hi[1]) / 2.0];
        assert!((center[0] - 60.0).abs() < 0.01 && (center[1] - 130.0).abs() < 0.01);
        assert!(result.warnings.is_empty());
    }

    #[test]
    fn thumbnails_leave_the_layers_of_the_gcode_view() {
        let plain = SliceJob::start(request(), || {}).wait().unwrap();
        let mut pictured = request();
        pictured.settings.thumbnails = "32x32".into();
        let pictured = SliceJob::start(pictured, || {}).wait().unwrap();
        let gcode = &pictured.output.gcode;
        assert!(gcode.contains("\n; thumbnail begin 32x32 "));
        assert_eq!(pictured.output.stats, plain.output.stats);
        let (before, after) = (
            crate::view::GcodeIndex::new(&plain.output.gcode),
            crate::view::GcodeIndex::new(gcode),
        );
        let lines = |index: &crate::view::GcodeIndex, layer| index.layer(layer).len();
        for layer in 0..10 {
            assert_eq!(lines(&before, layer), lines(&after, layer), "layer {layer}");
            let first = after.layer(layer).start;
            assert_eq!(after.line(gcode, first), ";LAYER_CHANGE");
        }
        assert!(after.layer(10).is_empty());
    }

    #[test]
    fn the_map_points_at_the_moves_of_the_final_gcode() {
        let mut pictured = request();
        pictured.settings.thumbnails = "32x32".into();
        let result = SliceJob::start(pictured, || {}).wait().unwrap();
        let gcode = &result.output.gcode;
        assert!(gcode.contains("\n; thumbnail begin 32x32 "));
        let map = result.map.unwrap();
        let printing =
            |layer: &slicer_fdm::Layer| layer.paths.iter().filter(|p| !p.points.is_empty()).count();
        assert!(!map.paths.is_empty());
        assert!(map.paths.len() <= result.toolpaths.layers.iter().map(printing).sum());
        let lines: Vec<&str> = gcode.lines().collect();
        let is_move = |number: usize| {
            let line = lines[number - 1];
            ["G1 ", "G2 ", "G3 "].iter().any(|g| line.starts_with(g))
        };
        for record in &map.paths {
            assert!(record.first_line <= record.last_line);
            assert!(
                is_move(record.first_line) && is_move(record.last_line),
                "layer {} path {}: lines {} and {} after the pictures",
                record.layer,
                record.path,
                record.first_line,
                record.last_line
            );
            // The lines lie in the layer of the path.
            let layer_start = lines[..record.first_line]
                .iter()
                .filter(|line| **line == ";LAYER_CHANGE")
                .count();
            assert_eq!(layer_start, record.layer + 1);
        }
    }

    #[test]
    fn a_preview_keeps_no_text_and_gives_it_again_when_needed() {
        let mut full = request();
        full.settings.thumbnails = "32x32".into();
        let preview = SliceRequest {
            keep_text: false,
            ..full.clone()
        };
        let stop = AtomicBool::new(false);
        let written = slice(&full, &stop, &Progress::new()).unwrap();
        let kept = slice(&preview, &stop, &Progress::new()).unwrap();
        // The statistics and the map are those of the whole G-code.
        assert_eq!(kept.output.stats, written.output.stats);
        assert_eq!(kept.map, written.map);
        assert!(written.output.gcode.contains("\n; thumbnail begin 32x32 "));
        assert!(kept.output.gcode.is_empty());
        let text = gcode_text(&kept.toolpaths, &preview, &stop, &Progress::new()).unwrap();
        assert_eq!(text, written.output.gcode);
        let mut streamed = Vec::new();
        write_gcode_stream(
            &kept.toolpaths,
            &preview,
            &stop,
            &Progress::new(),
            &mut streamed,
        )
        .unwrap();
        assert_eq!(streamed, written.output.gcode.as_bytes());
    }

    /// Peak memory of a slice with and without the G-code text, for the
    /// browser benchmark F8 on the desktop: run twice, as separate
    /// processes, with `SLICE_MODE` set to `text` and to `preview`, and
    /// `SLICE_MODEL` to a model file:
    /// `cargo test -p slicer-ui --release peak_memory -- --ignored --nocapture`.
    #[test]
    #[ignore = "a benchmark, run by hand"]
    fn peak_memory_of_a_slice_with_and_without_text() {
        let (Ok(mode), Ok(path)) = (std::env::var("SLICE_MODE"), std::env::var("SLICE_MODEL"))
        else {
            return;
        };
        let bytes = std::fs::read(&path).unwrap();
        let (model, _) = crate::plate::load_model(&path, &bytes).unwrap();
        let mut request = request();
        let mut mesh = model.mesh.clone();
        mesh.translate([110.0, 110.0, 0.0]);
        request.objects = vec![mesh];
        request.keep_text = mode == "text";
        let result = slice(&request, &AtomicBool::new(false), &Progress::new()).unwrap();
        let peak = std::fs::read_to_string("/proc/self/status")
            .unwrap()
            .lines()
            .find(|line| line.starts_with("VmHWM"))
            .unwrap_or_default()
            .to_owned();
        println!(
            "{mode}: {peak}, text {} bytes, {} layers",
            result.output.gcode.len(),
            result.output.stats.layers
        );
    }

    #[test]
    fn writing_stops_with_the_flag_of_the_job() {
        let request = request();
        let toolpaths = slicer_fdm::generate_plate_with_own_settings(
            &request.objects,
            request.own.borrowed(),
            slicer_fdm::Placement::AsGiven,
            &request.settings,
            &mut Diagnostics::new(),
            &AtomicBool::new(false),
            &Progress::new(),
        )
        .unwrap();
        let stop = AtomicBool::new(true);
        let error = write(&toolpaths, &request, &stop, &Progress::new()).unwrap_err();
        assert_eq!(error.code, "slicing.cancelled");
    }

    #[test]
    fn same_gcode_as_the_command_line_when_centred() {
        let mut centred = request();
        centred.objects = vec![cube_at([110.0, 110.0])];
        let job = SliceJob::start(centred.clone(), || {});
        let progress = Arc::clone(&job.progress);
        let result = job.wait().unwrap();
        // The progress bar of the window ends full.
        assert_eq!((progress.step(), progress.fraction()), (Step::Done, 1.0));
        let cube = Mesh::cuboid(10.0, 10.0, 2.0);
        let toolpaths = slicer_fdm::generate(&cube, &centred.settings).unwrap();
        let direct = slicer_gcode::write_gcode(&toolpaths, &centred.settings).unwrap();
        assert_eq!(result.output.gcode, direct.gcode);
    }

    #[test]
    fn objects_slice_with_their_own_settings() {
        let mut two = request();
        two.objects.push(cube_at([160.0, 130.0]));
        let plain = SliceJob::start(two.clone(), || {}).wait().unwrap();
        let solid = Settings {
            infill_density: 100.0,
            ..Settings::default()
        };
        two.own.object_settings = vec![None, Some(solid)];
        let own = SliceJob::start(two, || {}).wait().unwrap();
        let sparse = |result: &SliceResult, x: std::ops::Range<f64>| {
            result.toolpaths.layers.iter().any(|layer| {
                layer.paths.iter().any(|p| {
                    p.kind == slicer_fdm::PathKind::SparseInfill && x.contains(&p.points[0][0])
                })
            })
        };
        assert!(sparse(&plain, 100.0..200.0) && sparse(&own, 0.0..100.0));
        assert!(!sparse(&own, 100.0..200.0));
    }

    #[test]
    fn cancelled_slice_reports_cancellation() {
        let stop = AtomicBool::new(true);
        let error = slice(&request(), &stop, &Progress::new()).unwrap_err();
        assert_eq!(error.code, "slicing.cancelled");

        let job = SliceJob::start(request(), || {});
        job.cancel();
        assert!(job.is_cancelling());
        // Either it noticed in time or it was already done.
        match job.wait() {
            Ok(result) => assert_eq!(result.output.stats.layers, 10),
            Err(error) => assert_eq!(error.code, "slicing.cancelled"),
        }
    }

    #[test]
    fn paths_over_the_edge_are_reported() {
        let mut near_edge = request();
        // The 10 mm cube touches the bed edge; the brim reaches beyond. (A
        // skirt that would leave the bed is not printed.)
        near_edge.objects = vec![cube_at([215.0, 110.0])];
        near_edge.settings.skirt_loops = 0;
        near_edge.settings.brim_width = 5.0;
        let result = SliceJob::start(near_edge, || {}).wait().unwrap();
        assert_eq!(result.warnings[0].code, "ui.paths_off_bed");
    }

    #[test]
    fn errors_come_back_as_diagnostics() {
        let mut empty = request();
        empty.objects = vec![Mesh::default()];
        assert_eq!(
            SliceJob::start(empty, || {}).wait().unwrap_err().code,
            "slicing.empty_model"
        );
    }

    #[test]
    fn a_modifier_changes_the_infill_of_its_object() {
        use crate::plate::{Model, Plate, VolumeKind};

        let settings = Settings::default();
        let mut plate = Plate::default();
        plate.add(
            Model::from_mesh("cube", Mesh::cuboid(20.0, 20.0, 4.0)).unwrap(),
            &settings,
        );
        plate.items[0].placement.center = [110.0, 110.0];
        let request = |plate: &Plate| SliceRequest {
            objects: plate.meshes(),
            settings: settings.clone(),
            own: plate.own_settings(&settings).unwrap(),
            keep_text: true,
        };
        let plain = SliceJob::start(request(&plate), || {}).wait().unwrap();
        let mut solid = Mesh::cuboid(40.0, 40.0, 10.0);
        solid.translate([-20.0, -20.0, -1.0]);
        assert!(plate.add_volume(0, VolumeKind::Modifier, "solid", solid));
        assert!(
            plate
                .set_volume_values(
                    0,
                    0,
                    vec![("infill_density".to_owned(), "100".to_owned())],
                    &settings,
                )
                .unwrap()
        );
        let filled = SliceJob::start(request(&plate), || {}).wait().unwrap();
        let sparse = |result: &SliceResult| {
            result
                .toolpaths
                .layers
                .iter()
                .flat_map(|layer| &layer.paths)
                .filter(|path| path.kind == slicer_fdm::PathKind::SparseInfill)
                .count()
        };
        assert!(sparse(&plain) > 0);
        assert_eq!(sparse(&filled), 0);
    }

    #[test]
    fn output_formats() {
        let settings = Settings::default();
        let result = SliceJob::start(request(), || {}).wait().unwrap();
        let objects = vec![cube_at([60.0, 130.0])];
        let plain = encode_output(&result.output, &settings, &objects, "cube.gcode").unwrap();
        assert_eq!(plain, result.output.gcode.as_bytes());
        let container =
            encode_output(&result.output, &settings, &objects, "Cube.GCODE.3MF").unwrap();
        assert!(container.starts_with(b"PK"));
        let png = |name: &str| {
            let file = slicer_formats::read_file(&container, name)
                .unwrap()
                .unwrap();
            assert!(file.starts_with(b"\x89PNG"), "{name} is not a PNG");
        };
        png("Metadata/plate_1.png");
        png("Metadata/plate_1_small.png");
        assert!(is_gcode_3mf("a.gcode.3mf") && !is_gcode_3mf("a.3mf"));
    }

    #[test]
    fn names_and_durations() {
        assert_eq!(output_name("Benchy.STL", false), "Benchy.gcode");
        assert_eq!(output_name("plate.3mf", true), "plate.gcode.3mf");
        assert_eq!(output_name("part", false), "part.gcode");
        assert_eq!(output_name(".stl", false), "model.gcode");
        assert_eq!(output_name("Part.OBJ", false), "Part.gcode");
        assert_eq!(output_name("logo.svg", true), "logo.gcode.3mf");
        assert_eq!(with_output_extension("a", false), "a.gcode");
        assert_eq!(with_output_extension("a.GCODE", false), "a.GCODE");
        assert_eq!(with_output_extension("a", true), "a.gcode.3mf");
        assert_eq!(with_output_extension("a.gcode", true), "a.gcode.3mf");
        assert_eq!(with_output_extension("a.gcode.3mf", true), "a.gcode.3mf");
        assert_eq!(format_duration(3723.4), "1h 02m 03s");
        assert_eq!(format_duration(-5.0), "0h 00m 00s");
    }
}
