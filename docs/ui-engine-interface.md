# Interface from the UI to the slicer engine

Status: **Phase 1 closed on the engine side, 13 December 2026**, with the
follow-ups listed in [section 9](#9-closure-of-phase-1). Wiring the new calls
into the UI is Phase 2. The draft of 12 December was reviewed at commit
`714f360`; the closure was reviewed at commit `e3e0f89`. Both code reviews
were static. On 13 December 2026 `cargo test --workspace` then ran on that
commit plus the uncommitted UI changes (Rust 1.100.1, Linux): 724 passed,
0 failed, 6 ignored (corpus tests that need private or downloaded models);
`cargo fmt --check` and `cargo clippy -D warnings` were clean.

This document is written from the consumer side: what `crates/slicer-ui` needs
from `slicer-core`, `slicer-fdm`, `slicer-gcode`, `slicer-formats` and
`slicer-profiles`, what it gets today, and which additions or guarantees the
next UI phases require. It started as a contract proposal; sections 4, 5 and 9
now also record what the engine delivered. The status table uses
**implemented**, **available**, **partial** and **missing** (see section 4).

Related documents:

- [UI comparison with Orca Slicer and Bambu Studio](ui-vergleich-orca-bambu.md)
  for the user-visible workflows and the remaining UI gaps.
- [Comparison with Orca Slicer and Bambu Studio](vergleich-orca-bambu.md) for
  settings and slicer behaviour.
- [Settings](settings.md) for the generated setting reference.
- [Decision 0001](decisions/0001-polygon-library.md) for the geometry and
  coordinate contract, [decision 0002](decisions/0002-ui-clean-room-reference.md)
  for the clean-room UI work, and [decision 0003](decisions/0003-license-agpl.md)
  for the deliberately excluded Bambu network features.

## 1. Scope and terms

**Engine.** The library crates that turn models and settings into toolpaths,
G-code and project files. In this document that means `slicer-core`,
`slicer-fdm`, `slicer-gcode`, `slicer-formats` and `slicer-profiles`.
`slicer-send` is a separate service boundary and is only mentioned where the
Device tab touches it.

**UI.** `crates/slicer-ui`: the egui window in `app.rs` and its logic modules
(`plate.rs`, `job.rs`, `project.rs`, `view.rs`, `scene.rs`, `wire.rs` and
`worker.rs`). The UI owns interaction, selection, undo history, file dialogs,
translation and drawing. It does not own slicing geometry or G-code rules.

**Consumer-driven.** The engine crates remain independent of the UI. They must
not depend on `slicer-ui`, `egui`, `eframe` or browser APIs. The UI adapts at
the boundary, for example by turning its `Plate` into a `SliceRequest`; the
engine does not learn about `Plate`.

**Out of scope.** egui layout and styling, translations, native file dialogs,
undo policy, printer firmware, Bambu Cloud, the AGPL plugin boundary, resin
slicing and the HTTP server. The existing project format is in scope because
the UI and the engine share it.

## 2. Contract rules every engine call must follow

These rules are requirements, not observations. They apply to every new engine
entry point that the UI calls.

| ID | Rule | Why the UI needs it |
|---|---|---|
| E01 | **Dependency direction:** no engine crate depends on `slicer-ui` or a GUI/browser crate. | Keeps the command line tool, server and browser build usable without egui and keeps the engine testable headlessly. |
| E02 | **Units and axes:** millimetres, `f64`, degrees for angles; X to the right, Y to the back, Z up, origin at the front-left corner of the bed; the bed lies at Z = 0. | Placement, camera coordinates, bed checks and G-code preview must agree without conversion tables. |
| E03 | **Coordinate spaces are explicit:** model-local coordinates for parts and volumes, bed coordinates for meshes that are sliced with `Placement::AsGiven`. | The UI stores models centred on Z and volumes in model-local coordinates; a silent space change moves geometry twice. |
| E04 | **No UI types cross the boundary:** engine APIs take meshes, settings, numbers, paths and engine-owned structs, never `egui` types, screen rectangles or translation keys. | The same call must work from the CLI, server, tests and Web Worker. |
| E05 | **Settings authority:** the engine owns keys, defaults, limits, value kinds, choices and validation. The UI may display them but must not duplicate a limit or silently repair a value. | `docs/settings.md`, the settings list and the slicer must not disagree, and the CLI must reject the same values. |
| E06 | **Diagnostics:** expected user mistakes return `Diagnostic` (or an error implementing `Diagnose`) with a stable code, an English message and structured context. No panic, `unwrap` or process exit at the boundary. | The UI shows the message and can key behaviour or tests on the code; the CLI and server expose the same codes. |
| E07 | **Warnings are data:** return every warning in a deterministic order; do not print to stdout/stderr or log from an engine call. | The UI owns the message list and decides which warnings to show, group or suppress. |
| E08 | **Cancellation:** every long operation accepts a shared stop flag and checks it in every phase, including G-code writing and thumbnail rendering. Cancellation returns `slicing.cancelled` promptly, without a partial result being treated as success. | The Cancel button must work for the whole slice, not only for the slicing phases. |
| E09 | **Progress:** progress is monotonic from 0 to 1, names the current phase, and may be written from a worker thread. The step shares are engine-owned. | The progress bar and Web Worker messages must not jump backwards or invent percentages. |
| E10 | **Determinism:** the same inputs produce the same toolpaths, warnings, statistics and file bytes, independent of thread scheduling or hash-map iteration. | The UI compares slices to decide whether the preview is current, and tests compare output files byte for byte. |
| E11 | **Thread safety:** a slice request is owned and `Send`; progress and stop flags are shared cheaply; no engine call retains a UI reference or a global mutable state. | Desktop slicing runs in a thread, browser slicing in a Web Worker. |
| E12 | **Resource bounds:** document the memory cost of a result and avoid unnecessary full copies; large results must not make the page unresponsive or exhaust a browser tab. | `Output` contains the complete G-code and is transferred between page and worker. |
| E13 | **Compatibility:** public fields or wire formats that the UI serialises are versioned or additive; adding a field is a deliberate change in `wire.rs`, project data and tests. | The browser page and worker must always be built together, but project files outlive a run. |

## 3. Current call path

The current path is deliberately small. The UI turns its editable scene into
plain meshes, settings and per-object data, and the engine returns toolpaths,
G-code and warnings.

```text
model bytes
  -> slicer_formats::parse_model                 (Mesh, warnings)
  -> slicer_ui::plate::Model::from_mesh          (centre on Z, stand on bed)
  -> slicer_ui::plate::Placement                 (centre, rotation, scale)

Plate + Settings
  -> slicer_fdm::project::own_settings            (object settings, ranges, volumes)
  -> slicer_ui::job::SliceRequest { objects, settings, own }
  -> desktop thread or Web Worker
  -> slicer_fdm::generate_plate_with_own_settings
       -> Toolpaths { layers, object_settings, range_settings }
  -> slicer_gcode::write_gcode_with_progress
       -> Output { gcode, stats }
  -> slicer_gcode::thumbnails::add_thumbnails
  -> SliceResult { toolpaths, output, warnings }
  -> slicer_ui::view / scene                      (preview, legend, G-code view)
  -> slicer_ui::job::encode_output                (export)
```

Project files take a parallel path:

```text
UI Plates
  -> slicer_ui::project::save_project
  -> slicer_fdm::project::write_project           (3MF package + project part)
  -> slicer_fdm::project::read_project
  -> UI Plate
```

Orca Slicer and Bambu Studio projects are read by `slicer_formats` and
`slicer_profiles`, then converted by `slicer_ui::project` into the same UI
types. The engine does not know about a window.

### 3.1 Engine surface the UI uses today

| UI area | Engine entry points | Notes |
|---|---|---|
| Import | `slicer_formats::parse_model`, `slicer_formats::looks_like_3mf`, `slicer_formats::read_project_settings` | Warnings from the reader are kept for the message list. |
| Model preparation | `slicer_fdm::project::center_on_axis`, `bounds_2d`; `slicer_core::Mesh` | The UI centres a model and computes its convex outline for picking and arrangement. |
| Plate geometry | `slicer_fdm::project::{Placement, MeshTransform, PlacedObject, Volume, VolumeKind, Part}`, `slicer_fdm::arrange` | `slicer-fdm` already contains the shared project/scene vocabulary. |
| Settings | `slicer_profiles::{Settings, SETTINGS_INFO, catalog, import_orca}`; `slicer_fdm::project::{load_settings, build_edited, check_values}`; `slicer_fdm::{OBJECT_SETTINGS, RANGE_SETTINGS, MODIFIER_SETTINGS}` | The UI builds the settings and asks the engine to validate the result. |
| Own settings | `slicer_fdm::project::own_settings` | Produces `PlateOwnSettings` from every object's overrides, ranges and volumes. |
| Slice | `slicer_fdm::generate_plate_with_own_settings` | `Placement::AsGiven`; the meshes are already in bed coordinates. |
| Progress and cancel | `slicer_fdm::{Progress, Step}`, `std::sync::atomic::AtomicBool` | The UI wraps them in `SliceJob`; the Worker reports progress as byte messages. |
| G-code | `slicer_gcode::{write_gcode_with_progress, Output, Stats, print_speed}` | The UI also indexes the returned string for the G-code panel. |
| Export | `slicer_gcode::thumbnails::{add_thumbnails, render_thumbnails}`, `slicer_formats::write_gcode_3mf` | The UI chooses plain `.gcode` or `.gcode.3mf`. |
| Project I/O | `slicer_fdm::project::{Project, ProjectSettings, ProjectInfo, write_project, read_project, is_project}` | `slicer-ui::project` adds plate conversion and Orca/Bambu import. |
| Preview | `slicer_fdm::{Toolpaths, Path, Layer, PathKind}`, `Toolpaths::settings_on`, `slicer_gcode::print_speed` | The UI colours by line type, speed, layer height or width. |
| Calibration | `slicer_gcode::calibration::{Calibration, Kind}` | The calibration page creates meshes and post-processes the G-code. |
| Profiles | `slicer_profiles::catalog` and the profile files | Printer, material and process profiles are shared with the CLI. |
| Device | `slicer_send::{Target, upload, status}` | Separate service; not part of the slicing contract. |

This table shows the state before Phase 2. Since U1 to U3 (section 9.3,
13 December 2026) the slice job also uses `write_gcode_mapped`, and the
preview uses `GcodeMap` and `PathPreview`; the other entry points added for
Phase 1 are not called yet.

The UI-facing project types live in `slicer-fdm`, not in the UI. That is the
right direction for the project file, but it also means a change there is an
engine API change even when only the window needs it. New UI-only state (for
example a camera preset or a hover tooltip) must stay in `slicer-ui`.

## 4. Operation contracts

The status column uses **implemented** for a call that exists and is used by
the UI, **available** for an engine call that meets the contract but that the
UI does not call yet, **partial** for an existing call that cannot yet express
what the UI needs, and **missing** for no engine call. Status as of
13 December 2026 (commit `e3e0f89`).

| # | Operation | Current call | Status | Contract the UI needs |
|---|---|---|---|---|
| 1 | Read a model | `slicer_formats::parse_model` | implemented | One call returns a `Mesh` plus all reader warnings; the caller chooses whether to centre it. |
| 2 | Validate and repair a model | `slicer_fdm::check_plate`; `slicer_core::repair::MeshRepair` | available | The UI can run the same checks before slicing and show repair warnings in the Prepare tab. |
| 3 | Place, outline and arrange | `slicer_fdm::project::{Placement, placed_mesh}`, `slicer_fdm::arrange` | implemented | Bed bounds, overlap and arrangement use the same geometry as slicing; `Placement::AsGiven` means no second centring. |
| 4 | Build and validate settings | `load_settings`, `build_edited`, `Settings::validate`, `check_values` | implemented | The error code and context name the file, key, object, range or volume; the UI never invents a limit. |
| 5 | Resolve per-object settings | `slicer_fdm::project::own_settings` | implemented | Every object index matches `SliceRequest::objects`; invalid values fail before a background job starts. |
| 6 | Slice a plate | `slicer_fdm::generate_plate_with_own_settings` | implemented | Warn about off-bed paths, unsupported overhangs and missing extruders; return `Toolpaths` with per-object settings where relevant. |
| 7 | Report progress and cancel | `Progress`, `Step`, `AtomicBool`; `slicer_gcode::write_gcode_mapped` with the job's stop flag | implemented (U1; thumbnails not cancellable) | Cancel works in every phase, including G-code and thumbnails; progress is monotonic and survives the thread/worker boundary. |
| 8 | Preview toolpaths | `Toolpaths`; `slicer_gcode::write_gcode_mapped` / `preview_gcode` with `GcodeMap` and `PathPreview`; `slicer_ui::view::ColorBy` | implemented (U3; values per path) | The UI can colour by exact speed, flow, temperature, fan and acceleration without reimplementing writer rules; it can highlight the matching G-code line. |
| 9 | Show G-code | `GcodeMap::find`, `GcodeMap::shift`; `slicer_ui::view::mapped_line` | implemented (U2) | The engine or a supported indexing function maps a path/segment to the exact final G-code line. |
| 10 | Export G-code | `write_gcode_with_progress`, `encode_output`, `write_gcode_3mf`; `write_gcode_to` (sink) | implemented | Plain G-code and `.gcode.3mf` use the same output and statistics; no second thumbnail render with different colours. |
| 11 | Save and open a project | `slicer_fdm::project::{write_project, read_project}` | implemented | Unknown fields are ignored, newer versions warn, and a round trip preserves placements, parts, volumes, ranges and object settings. |
| 12 | Calibration | `slicer_gcode::calibration` | implemented | Test models and G-code post-processing remain the engine's responsibility; the UI only collects the range. |
| 13 | Describe settings | `slicer_fdm::{scopes, setting_entries}` | available | The UI can discover the allowed scope (plate/object/range/modifier/volume), limits and choices from the engine instead of hard-coded lists. |
| 14 | Paint seams, supports and colours | `Mesh::{seams, supports, extruders}`, `SeamPaint`, `SupportPaint`; 3MF paint import | available | A stable paint model, triangle identity across repair/transform/cut, and import of Orca/Bambu paint. |
| 15 | Variable layer height | `slicer_fdm::plan_layers`; adaptive settings and height ranges | partial (no per-object profile, raft edge case) | The UI can preview and edit the exact layer plan that slicing will use. |
| 16 | Boolean, split and measure | `Mesh::{union, difference, intersection, split_connected, ray_hit, closest_point}` | available | Engine-owned mesh operations for union, difference, intersection and splitting, with deterministic, watertight results. |
| 17 | Read further model formats | `slicer_formats::parse_model` reads STL, 3MF, OBJ, AMF and SVG | available (STEP refused) | STEP, OBJ, AMF and SVG reach the UI through the same mesh-plus-warnings entry point. |

The rest of this section describes the gaps in an order that follows the UI
work: correctness first, then the painting and geometry workbench, then
performance and metadata.

## 5. Gaps and requested contracts

Each gap keeps its original request; code blocks marked "Proposed, not
implemented" are the request of 12 December, not the delivered API. A
**Delivered** paragraph at the end of each gap records what the engine
provides as of commit `e3e0f89` and what remains; section 9 collects the
remainders.

### UI-G01 (P0): cancel during G-code writing

**Today.** `SliceJob::cancel` sets an `AtomicBool`. `slicer_ui::job::slice`
checks it after slicing and before `slicer_gcode::write_gcode_with_progress`,
but the writer has no stop parameter. On the desktop, Cancel during
`Step::Gcode` leaves the job running until the complete string and statistics
are written; the UI shows "Cancelling" and a spinner. In the browser the Worker
is terminated at once, so the two platforms behave differently.

**Request.** Add a cancellable G-code entry point and pass the same flag from
`SliceJob`:

```rust
// Proposed, not implemented.
pub fn write_gcode_cancellable(
    toolpaths: &Toolpaths,
    settings: &Settings,
    stop: &AtomicBool,
    progress: &Progress,
) -> Result<Output, GcodeError>;
```

`GcodeError` gains a `Cancelled` variant with code `slicing.cancelled`, or the
function returns `Diagnostic`; in either case the UI must not have to match on
a message. Check the flag between layers and inside long layers (for example
every few thousand moves), and before and after thumbnail work. Keep the old
`write_gcode_with_progress` as a wrapper with a never-set flag so the CLI and
tests do not change.

**Acceptance.** A test slices a model large enough to spend measurable time in
`Step::Gcode`, sets the flag during that step, and gets `slicing.cancelled`
without a complete `Output`. The desktop and Worker paths produce the same
diagnostic. The cancel latency is bounded by one layer of writer work, not by
the whole file.

**Delivered (commit `7895637`).** `slicer_gcode::write_gcode_cancellable(toolpaths,
settings, stop: &AtomicBool, progress) -> Result<Output, GcodeError>` returns
`GcodeError::Cancelled` with code `slicing.cancelled`; the writer checks the
flag before every path, so latency is at most one path. The old
`write_gcode_with_progress` is unchanged. **Remaining:** `add_thumbnails` and
`render_thumbnails` take no stop flag (follow-up F1). The slice job passes
its flag to the writer since U1 (`82f4378`); in the browser, Cancel still
ends the Worker at once.

### UI-G02 (P0): exact preview-to-G-code mapping

**Today.** `slicer_ui::view::GcodeIndex::line_at` spreads the lines of a layer
evenly over its moves. Its own comment says the highlighted line is near the
move shown, not exactly it. The engine knows where every move is written but
does not return that information.

**Request.** Return a map from a layer and path (or path segment) to a line or
byte range in the final `Output::gcode`. The map must be computed after custom
start/end G-code, thumbnails, arcs, tool changes and any other inserted text,
so it refers to the final file.

```rust
// Proposed, not implemented.
pub struct GcodeMap {
    /// One entry per path, in `Toolpaths` order, or a more compact run list.
    pub lines: Vec<GcodeLineRange>,
}

pub struct GcodeLineRange {
    pub layer: usize,
    pub path: usize,
    pub first_line: usize, // one-based, as shown in editors
    pub last_line: usize,
}

pub fn write_gcode_mapped(
    toolpaths: &Toolpaths,
    settings: &Settings,
    progress: &Progress,
) -> Result<(Output, GcodeMap), GcodeError>;
```

If line numbers make thumbnail insertion fragile, byte offsets are acceptable,
but the UI needs a stable conversion to a displayed line. The map must not
change the G-code bytes compared with the unmapped writer.

**Acceptance.** For a calibrated model with arcs, a tool change, thumbnails and
a vase-mode layer, the first and last line of every path match the actual
`G1`/`G2`/`G3` lines. `line_at` in the UI can be removed or becomes a fallback
for old slices.

**Delivered (commit `7895637`).** `write_gcode_mapped(toolpaths, settings, stop,
progress) -> Result<(Output, GcodeMap), GcodeError>`. `GcodeMap { paths:
Vec<PathRecord> }` has one record per printing path in `Toolpaths` order;
`PathRecord { layer, path, first_line, last_line, preview }` uses one-based
lines from the first to the last move along the path. `GcodeMap::find(layer,
path)` looks a path up; `GcodeMap::shift(lines)` follows lines inserted above
the paths, such as thumbnails. The G-code bytes are identical to the unmapped
writer. **Remaining:** none. The G-code view uses the map since U2
(`fb05e0e`); `GcodeIndex::line_at` is only the fallback for slices without
one.

### UI-G03 (P0): preview values that match the writer

**Today.** `slicer_gcode::print_speed` returns the path speed before the
minimum-layer-time slowdown and is the only public per-path preview value.
Temperature, fan, flow, acceleration and the actual slowed speed are computed
inside the writer. The UI currently offers line type, speed, layer height and
width; flow and temperature views would require copying writer logic into the
UI.

**Request.** Expose a preview record per path, or per move if the writer can
provide it, with the values the G-code actually uses:

```rust
// Proposed, not implemented.
pub struct PathPreview {
    pub speed_mm_s: f64,
    pub flow_mm3_s: f64,
    pub temperature_c: f64,
    pub fan_percent: f64,
    pub acceleration_mm_s2: f64,
    pub extruder: u32,
}
```

The values must include volumetric limits, `min_layer_time`, bridge/ironing
flow, object and range settings, tool changes and first-layer temperatures.
The call must not modify `Output`. The UI can then add preview modes without a
second source of truth.

**Acceptance.** For sampled moves, the preview values equal the values in the
G-code comments or the writer's internal values, including slow layers and a
multi-extruder print.

**Delivered (commit `7895637`).** `PathRecord::preview` is a `PathPreview {
speed_mm_s, flow_mm3_s, temperature_c, fan_percent, acceleration_mm_s2:
Option<f64>, extruder }`, computed by the writer; the speed includes the
volumetric limit and the `min_layer_time` slowdown, and `acceleration_mm_s2` is
`None` where the G-code sets none. **Remaining (accepted limit):** values are
per path. Scarf-joint ends and flow ramps
(`max_volumetric_extrusion_rate_slope`) change the speed along a path; showing
that needs per-move values (F2). The preview colours by these values since U3
(`efa5058`).

### UI-G04 (P1): painting seams, supports and colours

**Today.** `slicer_core::Mesh` already stores per-triangle `SeamPaint` and
per-triangle extruders, and `slicer_fdm` consumes seam painting. There is no UI
painting tool. Support blockers and enforcers are volumes, not painted
surfaces. Orca/Bambu paint attributes are reported as `model.paint_ignored`.
`Mesh` operations that cut, mirror, orient, merge or repair can change
triangle indices, so a future paint tool needs a defined identity rule.

**Request.** Agree on one paint model before adding UI tools:

- **Seam:** keep `Mesh::seam`/`set_seam` and `SeamPaint::{None, Enforce, Block}`.
- **Support:** add a triangle paint, for example
  `SupportPaint::{None, Enforce, Block}`, or define how a painted region
  becomes a `SupportVolume`. A painted support must survive slicing and be
  saved in the project.
- **Colour:** use `Mesh::extruders` as the single source; a paint tool sets the
  extruder of the selected triangles. Do not add a second colour field.
- **Picking:** the UI already ray-picks a triangle in `scene::pick`; the
  engine only needs to keep triangle indices meaningful and document that
  painting is in model-local coordinates.
- **Operations:** `transformed`, `mirrored`, `laid_on`, `cut`, `merge` and
  repair must either preserve paint per triangle or return a mapping. Where
  that is impossible, return a warning such as `mesh.paint_lost` instead of
  silently dropping it. `slicer-formats` must read Orca/Bambu paint into the
  same fields and stop reporting `model.paint_ignored` for the supported types.

**Acceptance.** A seam, support and colour test painted in the UI survives a
slice, a save/reload and a cut or mirror. An Orca project with paint imports
without `model.paint_ignored`; unsupported paint types produce one explicit
warning. Unit tests compare triangle paint before and after each mesh
operation.

**Delivered (commit `c1d4150`).** `Mesh::supports` with `support`/`set_support`
and `SupportPaint` sits next to `Mesh::seams`; colour stays in
`Mesh::extruders`. Painted support triangles block or enforce supports on the
layers they cross, like blocker and enforcer volumes. Support paint survives
cut, merge, repair, project files and the browser boundary. Rotating,
mirroring and laying flat (`slicer_ui::plate::Model::transformed`,
`slicer_fdm::project::placed_mesh`) clone the mesh and move only vertices;
`Mesh::flip` swaps corners inside a triangle, so triangle indices and paint
are kept by construction. 3MF reads the paint of Orca Slicer, Bambu Studio and
PrusaSlicer (`paint_seam`, `paint_supports`, `paint_color` and the `slic3rpe`
names); a triangle takes the state covering most of it, and partly painted
triangles are reported as `model.paint_approximated`. **Remaining:** because
no operation drops paint, `mesh.paint_lost` was not added. Paint types that are
not supported still produce `model.paint_ignored` (accepted). Paint across
mirror, tilt, laying flat and placing is covered by
`crates/slicer-ui/tests/paint_transforms.rs` (F3). The paint tools are UI work
(U5, done, see section 9.3).

### UI-G05 (P1): a public layer plan for variable layer height

**Today.** `adaptive.rs` has the layer planner and height-range logic, but it
is private. The UI can set `adaptive_layers` and a range's `layer_height`; it
cannot show the layers that will result before a full slice. A variable-layer
editor therefore has nothing reliable to draw or drag.

**Request.** Make the planner a public, engine-owned operation that uses the
same code path as `generate_plate_with_own_settings`:

```rust
// Proposed, not implemented.
pub struct PlannedLayer {
    pub z: f64,          // top of the layer, as in `Layer::z`
    pub height: f64,
}

pub fn plan_layers(
    objects: &[Mesh],
    own: OwnSettings<'_>,
    settings: &Settings,
) -> Result<Vec<PlannedLayer>, FdmError>;
```

A per-object profile (for example a list of `(z, height)` points or a curve)
must be accepted by `OwnSettings` or compiled into height ranges before
slicing. Validate `first_layer_height`, `min_layer_height`,
`max_layer_height` and `layer_height_max_change` and report the same
diagnostics as slicing. If the plate must use shared layers (raft with several
extruders, draft shield, overlapping objects), the plan must say so instead of
showing per-object layers that slicing will not use.

**Acceptance.** For every benchmark model, `plan_layers(...)` equals
`Toolpaths::layers` in `z` and `height` exactly, with and without adaptive
layers, height ranges and multiple objects. The UI draws the plan and a
profile round-trips through a project file.

**Delivered (commit `c1d4150`).** `slicer_fdm::plan_layers(objects, own,
placement, settings, diagnostics) -> Result<Vec<PlannedLayer>, FdmError>` runs
the slicing code path up to the layer plan without generating paths, raft
included. Where objects cannot print with their own layers, the plan has the
shared layers and the warning `slicing.object_layer_height_plate`.
Since `1ab0c92` the plan leaves the raft out where slicing does (F4).
Since F5 an object can carry a layer profile (below), which the plan and
slicing both read.

**Layer profile (F5, done).** `slicer_fdm::LayerProfile { points: Vec<(z, height)> }`
is an object's wanted layer height at chosen heights: straight lines between
the points, the first and last height beyond them, the first layer keeps
`first_layer_height`. It is compiled to height ranges with a `layer_height`
each (`LayerProfile::ranges`; a ramp becomes steps of at most 0.01 mm, at
most 64 per segment, equal neighbours merge), put *before* the object's own
ranges, so those override it. This happens in `project::own_settings`, so
`plan_layers` and slicing take the same path and `layer_height_max_change`
smooths the steps. `PlacedObject.layer_profile` is the input;
`LayerProfile::check` rejects non-finite or falling points, more than
`MAX_PROFILE_POINTS` (256) and heights outside `min_layer_height` to
`max_layer_height` (`ui.invalid_layer_profile`, with the object's name). The
profile is saved in the project file (`[[items.layer_profile]]` with `z` and
`height`; `ProjectItem.layer_profile`, `slicer_ui::Item.layer_profile`).
Limit: like any range, the layer height of a profile sets the layers of the
whole plate where objects overlap in height (warning
`slicing.range_layer_height_plate`).

### UI-G06 (P1): boolean, split and measure operations

**Today.** `slicer_core::Mesh::cut` cuts one mesh at a horizontal plane; the UI
tilts the model before cutting and creates two objects. There is no mesh
boolean, no split into connected pieces and no nearest-point/ray query in the
engine. `slicer-core::polygon` has 2D booleans, but they cannot replace a 3D
mesh operation.

**Request.** Provide engine operations, not UI implementations:

```rust
// Proposed, not implemented.
impl Mesh {
    pub fn union(&self, other: &Mesh) -> Mesh;
    pub fn difference(&self, other: &Mesh) -> Mesh;
    pub fn intersection(&self, other: &Mesh) -> Mesh;
    pub fn split_connected(&self) -> Vec<Mesh>;
}
```

The exact return type should carry diagnostics and preserve extruders and paint
where possible. These operations need the same robustness guarantees as
slicing: deterministic, watertight where the input is watertight, and no
platform-dependent results. A measurement tool can be built from a public
raycast/nearest-point query plus mesh bounds; if the UI keeps its own picking,
the engine still needs to guarantee that the triangle index refers to the same
mesh.

**Acceptance.** Boolean tests on the existing corpus produce closed,
manifold results and stable volumes; split pieces preserve material and paint.
The UI can implement assemble/split/boolean tools without a second geometry
kernel.

**Delivered (commit `5ed3f0d`).** `Mesh::union`, `difference` and
`intersection` return `Result<Mesh, Diagnostic>`; the results are closed and
keep extruders and paint. The second mesh is grown by a tiny amount first, so
touching faces join and flush cutters cut through. `split_connected() ->
Vec<Mesh>` keeps hollows with the solid around them. `ray_hit(origin,
direction) -> Option<(triangle, t)>` and `closest_point(point) ->
Option<(triangle, point)>` serve a measuring tool. On the Benchy against a
moved and turned copy (225,000 triangles each) all three operations come out
closed in 3.6 s, with volumes adding up. **Remaining:** none on the engine
side; the tools are UI work (U7).

### UI-G07 (P0): preflight checks before a background slice

**Today.** `Plate::check` checks scale, bed bounds, height and own settings.
Repair, empty-model and too-large failures appear only after `SliceJob` starts,
so the user sees a failed job and a message instead of a disabled Slice button
or a warning in Prepare.

**Request.** Add a headless preflight that runs the same checks and repair as
slicing but stops before path generation:

```rust
// Proposed, not implemented.
pub fn check_plate(
    objects: &[Mesh],
    own: OwnSettings<'_>,
    settings: &Settings,
    diagnostics: &mut Diagnostics,
) -> Result<(), Diagnostic>;
```

It must return the repair warnings (`mesh.repaired`, `mesh.not_repairable`,
`mesh.patch_crosses_mesh`) and the geometry errors (`slicing.empty_model`,
`slicing.too_large`, `slicing.nothing_to_print`) with the same codes as a real
slice. To avoid doing the expensive repair twice, the engine may return
prepared meshes that the UI passes to the slice later; that prepared type must
be engine-owned and `Send`.

**Acceptance.** A model with a hole shows its repair warning before Slice is
pressed; a model that is too large or empty cannot start a job; preflight and
slice report identical codes and contexts for the same input.

**Delivered (commit `1bc085c`).** `slicer_fdm::check_plate(objects, own,
placement, settings, diagnostics) -> Result<(), FdmError>` runs `plan_layers`:
the same `mesh.*` repair warnings and the same errors for empty models, models
too large for the printer and object settings that cannot print, without
paths. Since commit `c73efac` (F6) a plate with nothing to print, too flat
for one layer or cut away whole by its negative volumes, gives
`slicing.nothing_to_print` in the check too; the layers are cut only when
there are negative volumes. **Remaining:** (a) an XY compensation that
shrinks every layer to nothing still passes the check. (b) No prepared meshes
are returned, so slicing repairs the meshes a second time (F7).

### UI-G08 (P2): streaming and memory for large results

**Today.** `SliceResult` holds both `Toolpaths` and the complete `Output`
string. The browser worker encodes toolpaths, G-code, statistics and warnings
into one `Vec<u8>`; the page copies the transferred buffer and decodes another
copy. A large G-code file therefore exists several times at once.

**Request.** Separate the preview result from the export result, or provide a
writer sink:

```rust
// Proposed shape, not implemented.
pub trait GcodeSink {
    fn write(&mut self, text: &str) -> std::io::Result<()>;
}
```

A preview-only slice can omit the G-code text when the UI only needs
toolpaths and statistics; export can stream to a file or a browser download.
If the engine keeps the current `Output` type, document the peak number of
copies and add a benchmark for a large model in the browser.

**Acceptance.** A large benchmark slices in the browser without exceeding the
tab's memory budget, the UI stays responsive, and exporting does not create a
second complete string when a sink is used.

**Delivered (commits `330ce25`, `e3e0f89`).** `write_gcode_to(toolpaths,
settings, stop, progress, sink: &mut dyn io::Write) -> Result<(Stats,
GcodeMap), GcodeError>` writes the same bytes as `write_gcode_mapped`, with
only the layer being written in memory; finished layers wait in a temporary
file until the header is written. `preview_gcode(...) -> Result<(Stats,
GcodeMap), GcodeError>` gives statistics and the path map without the G-code
text. Browser memory is measured (F8, `docs/browser-benchmark.md`). **Remaining:** in the browser,
`write_gcode_to` needs a temporary file; check that it works in the Worker or
use `preview_gcode` there and write the export separately (part of U8).

**U8, small version (15 December 2026).** The full G-code text stays in
`SliceResult` because the G-code view, the line map of the preview and the
calibration edit it. `encode_output` now borrows the text for plain G-code, so
saving a `.gcode` file makes no second copy (it cloned the whole string
before); a `.gcode.3mf` still builds its archive from it. Copies of the text on
the desktop while a result is shown: the one in `SliceResult`. In the browser
(unchanged, not measured): the one in the worker, the encoded buffer, the
page's copy of the transferred buffer and the decoded string. **Preview without text (20 December 2026).** A normal slice now
runs `preview_gcode` (`SliceRequest::keep_text` is `false`): the result has
statistics and the line map, with the lines of the pictures counted in
(`thumbnails::pictures`, `thumbnails::lines_of`), but an empty
`output.gcode`. This also keeps the text out of the worker's encoded buffer and
the page's copies. The UI keeps the request and writes the text again
(`job::gcode_text`, in the calling thread, once per slice) when the G-code
view is opened, a file is saved or the Device page is shown. A calibration slice
keeps the text (`keep_text` is `true`), since it edits it. Saving plain G-code on the desktop streams into the file
(`job::write_gcode_stream`, `write_gcode_with_pictures_to`) without a complete
text; in the browser (no files) and for `.gcode.3mf` the text is written
again whole. **Text with the slice while the view is open (1 January 2027).** The G-code
view is open by default and wrote the text in the page right after the slice,
0.2 s with the 41 MB model. A slice started while the view is open, and not
followed by other plates, now has `keep_text` `true`, so the thread or worker
that slices writes it. **Open:** the text is written whole, not per layer, and
still by the UI thread when it is first needed later: the view opened after the
slice, another plate after "slice all", the Device page, or a save without it.
**Measured on the desktop (20 December 2026, release build, peak resident
memory of the process, `job::tests::peak_memory_of_a_slice_with_and_without_text`,
run by hand once per mode):** 3dbenchy (240 layers, text 2.5 MB) 103 MB with the
text against 102 MB without; the largest corpus model, Tiny_Penguin_Keychain.stl
(40 MB STL, 130 layers, text 3.4 MB) 286 MB against 287 MB. The text is about
1 % of the peak; the toolpaths and the mesh dominate. Dropping the text
therefore changes the peak very little; the gain that remains is the copies of
the text in the browser's worker buffer, and that is small as well. A real
saving needs smaller toolpaths (compact paths per layer), not a missing text.

### UI-G09 (P2): feature and layer statistics

**Today.** `Stats::times` aggregates by `PathKind` and `Stats::layer_filaments`
supports the `.gcode.3mf` data. The legend has enough for the current preview,
but there is no per-object or per-layer time/flow summary and no temperature
or fan summary.

**Request.** Extend `Stats` additively with per-layer and per-object
aggregates (time, filament, maybe flow), or provide a `PreviewStats` calculated
from `Toolpaths` and the writer's actual values. Keep the existing fields for
compatibility.

**Acceptance.** The legend can show per-object usage and a selected layer's
time without parsing G-code; exported 3MF data remains unchanged.

**Delivered (commit `330ce25`).** `Stats::layer_stats: Vec<Usage { print_time_s,
filament_length_mm }>` per layer and `Stats::objects: Vec<ObjectUsage>` per
object, then what belongs to no object (skirt, brim, supports, prime tower).
Both are additive, are not written to the file or to JSON, and `wire.rs`
already carries `layer_stats` across the browser boundary. **Remaining:** none
on the engine side; the legend is UI work (U9).

### UI-G10 (P2): settings metadata for every scope

**Today.** `SETTINGS_INFO` describes key, group, kind, choices, unit and
description. The UI imports `OBJECT_SETTINGS`, `RANGE_SETTINGS`,
`MODIFIER_SETTINGS` and `VolumeKind::settings` directly and builds its tabs from
hard-coded groups. The lists agree today, but a new setting can be added to
`Settings` without a scope and the UI will not know where to show it.

**Request.** Add scope flags or a `scope` field to `SettingInfo` (plate,
object, range, modifier, volume kind) and expose numeric limits in the same
call. Alternatively, generate one table that the UI and `docs/settings.md`
both consume. Keep the existing arrays as compatibility wrappers if other
callers use them.

**Acceptance.** A test enumerates every key in `Settings::default().values()`
and fails if the key has no scope or appears in a scope where `Settings::set`
would reject it. The UI has no hard-coded key list for object, range or volume
settings.

**Delivered (commit `acf3489`).** `slicer_fdm::scopes(key) -> Scopes { plate,
object, range, modifier }` and `setting_entries(settings) -> Vec<SettingEntry
{ info, scopes, limits: Option<(f64, f64)> }>`, with the test
`every_setting_has_its_scopes_and_limits`. The scope lives in `slicer-fdm`, so
`slicer-profiles` does not depend on `VolumeKind`. **Remaining (accepted):** the
scopes are still derived from `OBJECT_SETTINGS`, `RANGE_SETTINGS` and
`MODIFIER_SETTINGS`; the only volume scope is `modifier`, because modifiers are
the only volume kind with settings. Removing the hard-coded lists from the UI
is UI work (U10).

### UI-G11 (P2): further model formats through the same reader

**Today.** `slicer_formats::parse_model` reads STL and 3MF by content; the UI
file picker offers only those extensions. STEP, OBJ, AMF and SVG are listed as
missing in the UI comparison.

**Request.** Add readers behind the existing `parse_model` /
`parse_model_with_filaments` contract, so the UI keeps one import path and one
warning/diagnostic shape. The reader owns unit conversion to millimetres and
returns a triangle `Mesh`; an operation that needs extrusion (for example SVG)
must live in the engine, not in the file dialog. Unsupported features return a
`model.*` diagnostic with context, not a panic.

**Acceptance.** A dropped or opened file of every supported format reaches
`Model::from_mesh` with the same flow as STL/3MF; broken files produce stable
`model.*` codes; existing STL/3MF bytes and warnings do not change.

**Delivered (commit `330ce25`).** `parse_model` reads OBJ, AMF (plain or zipped)
and SVG; SVG drawings are extruded by `slicer_core::primitives::extrude_shapes`
(shapes with holes), so extrusion stays in the engine. STEP files are refused
with `model.unsupported_format`. **Remaining (accepted limit):** STEP needs a
CAD kernel and is out of scope for Phase 1. The file dialogs offer `stl`,
`3mf`, `obj`, `amf` and `svg` since U11 (`MODEL_EXTENSIONS` in
`crates/slicer-ui/src/plate.rs`).

## 6. Acceptance and test plan

The contract should be exercised without egui, because the UI's logic modules
already separate from the window. Add tests under `crates/slicer-ui/tests/`
or as unit tests in `job.rs`, `wire.rs` and `project.rs`.

| Test | What it proves |
|---|---|
| `engine_contract_slices_a_cube` | A `SliceRequest` built from a `Plate` reaches `SliceResult` with toolpaths, G-code, stats and warnings; no UI type leaks into the engine. |
| `cancel_during_gcode` | UI-G01: the stop flag is observed in the writer and returns `slicing.cancelled`. |
| `preview_line_matches_gcode` | UI-G02: the mapped first/last line of a path matches the generated text, including thumbnails and arcs. |
| `preview_values_match_writer` | UI-G03: speed, flow, temperature and fan match the writer on slow and multi-extruder layers. |
| `paint_survives_operations` | UI-G04: seam, support and colour paint survives save/load and the defined mesh operations, or reports `mesh.paint_lost`. |
| `layer_plan_equals_sliced_layers` | UI-G05: `plan_layers` matches `Toolpaths::layers` for adaptive, ranged and mixed-layer plates. |
| `boolean_results_are_closed` | UI-G06: union/difference/intersection/split outputs are watertight on the existing test meshes. |
| `preflight_matches_slice_errors` | UI-G07: preflight and slice produce the same diagnostic codes and context. |
| `project_round_trip` | UI-G10 and project I/O: a project with parts, volumes, ranges, paint and settings opens unchanged. |
| `wire_round_trip` | Browser boundary: a request and a result with every path kind, setting and warning encode and decode without loss. |
| `further_formats_share_warnings` | UI-G11: every reader reaches the same `Mesh` plus `Diagnostics` shape and broken files use `model.*` codes. |
| `slice_is_deterministic` | E10: two runs produce equal toolpaths and identical G-code bytes. |

The commands, once a Rust toolchain is available:

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

## 7. Order of work

As of 13 December 2026 the engine side of steps 1 to 3 is delivered; the
follow-ups and the UI wiring that come next are ordered in section 9. The
original order is kept below for reference.

The engine gaps do not block the current Phase 1 shell work (menus,
preferences, theme, plate thumbnails, shortcut overlay). They block the
painting and geometry workbench that the UI comparison identifies as the
largest remaining product gap.

1. **P0, before the next preview increment:** UI-G01, UI-G02, UI-G03 and
   UI-G07. These are correctness and user-feedback issues in paths that already
   exist.
2. **P1, before painting and variable layer height:** UI-G04, UI-G05 and
   UI-G06. Agree the data model and triangle identity first; do not build UI
   tools on an API that will change underneath them.
3. **P2, after the workbench works:** UI-G08, UI-G09, UI-G10 and UI-G11. These
   improve large prints, the legend, the maintenance of the settings UI and
   the input formats.
4. **Keep stable:** the existing `SliceRequest`/`SliceResult`, project file
   format, `Progress`/`Step` codes and `Diagnostic` codes. Additive changes
   need the corresponding `wire.rs`, project-version and test updates.

## 8. Open decisions

Status on 13 December 2026: four of the six decisions were settled by the
delivered code; **scene ownership** remains open (the layer profile was settled by F5).

- **Scene ownership (open).** `slicer-fdm::project` already owns placement, parts and
  volumes. Should it grow into the single scene model for the UI and CLI, or
  should those types move to a smaller shared crate so that `slicer-fdm`
  remains about toolpaths? The current split works but makes every UI-only
  project change an engine change.
- **Preview source (decided: both).** Should the UI render from `Toolpaths` (fast, already
  available) or from a writer-produced move list (exact, larger)? UI-G02 and
  UI-G03 assume a writer-produced map or preview record; the exact shape is
  open. *Decided by `GcodeMap`:* the UI draws `Toolpaths` and takes lines and
  values per path from the writer. A per-move list stays a possible extension
  (F2).
- **Paint representation (decided: triangle fields).** Triangle fields on `Mesh` are simple but need
  identity rules across repair and boolean operations. A separate paint layer
  keyed by triangle or by surface region may be more robust; it also changes
  the project and 3MF formats. *Decided:* `Mesh::seams`, `Mesh::supports` and
  `Mesh::extruders`; cut, merge, repair, booleans and transforms keep them.
- **Layer profile (decided: points).** A list of `(z, height)` points in millimetres
  above the bed, compiled to height ranges (see UI-G05). It does not follow a
  change of the model's height or scale; a layer editor should rewrite the
  points then. `PlannedLayer` stays the *output* of planning.
- **Streaming (decided: both).** A sink or preview-only result is a larger API change; measure
  the current browser memory first and keep the existing `Output` path as the
  compatibility fallback. *Decided:* `write_gcode_to` (sink) and
  `preview_gcode` (no text), with `Output` kept; the measurement is F8.
- **Scope flags (decided: in `slicer-fdm`).** Moving scope information into `slicer-profiles` is clean,
  but it must not make `slicer-profiles` depend on `slicer-fdm` types such as
  `VolumeKind`. A string or bitmask scope avoids the cycle. *Decided:*
  `slicer_fdm::scopes` and `setting_entries`; `slicer-profiles` is unchanged.

## 9. Closure of Phase 1

### 9.1 Decision

The engine side of this contract is **closed for Phase 1** on
13 December 2026. All eleven gaps have an engine entry point that meets the
request: UI-G02, G06 and G09 fully; UI-G01, G03, G04, G07, G08, G10 and G11
with the limits named in their **Delivered** paragraphs. UI-G05 is
**delivered** with F4 (raft edge case) and F5 (per-object profile) done.
None of the follow-ups blocks the P0 UI wiring (U1 to U4).

The closure was reviewed independently by two further models (omniroute-pro
and omniroute-flash, DeepSeek V4) on the same verified facts. They agreed on
the status of every gap. omniroute-pro supported closing with documented
follow-ups; omniroute-flash argued against a closure while limitations remain.
The limitations are therefore listed as follow-ups below rather than ignored.

**Condition (met).** The closure depended on a passing `cargo test
--workspace`. It passed on 13 December 2026 (724 passed, 0 failed, 6 corpus
tests ignored), including the tests for the delivered gaps:
`writing_gives_up_once_the_stop_flag_is_set` (G01),
`the_map_finds_every_path_with_its_lines_and_values` (G02, G03),
`support_painting_follows_its_triangles`, `painting_of_other_slicers_is_read`
and `paint_and_extruders_carry_over` (G04), `layer_plan_equals_sliced_layers`
(G05), the `boolean::tests` and `rays_and_closest_points_find_the_surface`
(G06), `checking_a_plate_reports_what_slicing_does` (G07),
`a_sink_gets_the_same_gcode_and_a_preview_the_same_map` (G08),
`every_setting_has_its_scopes_and_limits` (G10) and the `obj`, `amf` and `svg`
reader tests (G11). `layer_plan_equals_sliced_layers` covers a raft under
objects that stand on the bed, but not the case of F4 where nothing stands on
the first layer. `cargo fmt --all --check` and `cargo clippy --workspace
--all-targets -- -D warnings` also passed without findings.

### 9.2 Engine follow-ups

| ID | Gap | Follow-up | Priority |
|---|---|---|---|
| F1 | UI-G01 | Stop flag for `add_thumbnails` / `render_thumbnails`. | P2 |
| F2 | UI-G03 | Per-move preview values for scarf-joint ends and flow ramps, if the UI needs them. | P2 (accepted limit) |
| F3 | UI-G04 | Unit test: paint before and after transform, mirror and lay-flat. | P1, **done** (`slicer-ui/tests/paint_transforms.rs`) |
| F4 | UI-G05 | `plan_layers` must leave out the raft where slicing does, so plan and `Toolpaths::layers` agree. | P1, **done** (`1ab0c92`): with supports on or enforcers the plan assumes they reach the bed; an XY compensation that empties the first layer is not seen |
| F5 | UI-G05 | Per-object layer profile as input (decide `(z, height)` points or a curve), round-tripped through the project file. | P1, **done**: `(z, height)` points (`LayerProfile`), compiled to height ranges, saved in the project file |
| F6 | UI-G07 | `check_plate` reports `slicing.nothing_to_print` for plates emptied by negative volumes. | P1, **done** (`c73efac`): also for plates too flat for one layer; a compensation that removes everything still passes |
| F7 | UI-G07 | Prepared meshes from `check_plate`, so slicing does not repair twice. | P2 |
| F8 | UI-G08 | Browser memory benchmark for a large model. | P2 |

Accepted limits that are not follow-ups: STEP stays refused with
`model.unsupported_format`; unsupported paint types stay `model.paint_ignored`;
the only volume scope for settings is `modifier`.

### 9.3 UI wiring (Phase 2)

| ID | Priority | Task | Uses | Status |
|---|---|---|---|---|
| U1 | P0 | `job.rs`: replace `write_gcode_with_progress` by `write_gcode_mapped` with the `SliceJob` stop flag; call `GcodeMap::shift` after `add_thumbnails`; carry the map in `SliceResult` and `wire.rs`. | UI-G01, G02 | **done** (`82f4378`): a calibration result carries no map, because the calibration puts lines in |
| U2 | P0 | `view.rs`: highlight lines with `GcodeMap::find`; keep `GcodeIndex::line_at` only as a fallback. | UI-G02 | **done** (`fb05e0e`): `scene::segment_owner` and `view::mapped_line`; on arcs and wipes the mark is near the move, not exactly on it |
| U3 | P0 | Preview modes for flow, temperature, fan and acceleration; speed from `PathPreview::speed_mm_s` instead of `print_speed`. | UI-G03 | **done** (`efa5058`): paths without a value are grey; a slice without a map (calibration) offers only the old modes |
| U4 | P0 | Prepare tab: run `check_plate`, show `mesh.*` warnings, disable Slice on errors. | UI-G07 | **done** (`c4c0f4a`): the check runs in a thread once plate and settings have stayed unchanged for 0.5 s; the warnings show next to the Slice button. The browser has no threads and skips it; there the slice reports the problems |
| U5 | P1 | Paint tools for seam, support and colour on top of `scene::pick`. | UI-G04 | **done** (`68405b8`): limits below |
| U6 | P1 | Draw `plan_layers` as a layer-height view and edit the profile (`Item.layer_profile`). | UI-G05 | **done**, not yet looked at on a screen: the panel plots the profile of the selected object; click adds, drag moves, right click removes a point, with a list of the points and a reset (`Plate::add_layer_point` and its neighbours) |
| U7 | P1 | Boolean, split and measure tools. | UI-G06 | **done**: join, subtract, keep what they share and split into pieces are in the object menu (`Plate::combine`, `Plate::split_selected`); the ruler button measures between two clicked points (`scene::measure`). **Open:** the shortest distance between two models (`closest_point`) |
| U8 | P2 | Worker: `preview_gcode` for the preview, `write_gcode_to` for export. | UI-G08 | **small version done** (saving plain G-code no longer copies the text); the split into a text-free preview and a streamed export is open, see UI-G08 |
| U9 | P2 | Legend: time and filament per layer and per object. | UI-G09 | **done** (legend: shown layer and per-object table) |
| U10 | P2 | `settings_ui.rs`: build the object, range and modifier lists from `setting_entries` instead of `OBJECT_SETTINGS` / `RANGE_SETTINGS`. | UI-G10 | **done** (`settings_list::object_keys`, `range_keys`, `volume_keys`) |
| U11 | P2 | File dialog: add `obj`, `amf` and `svg`. | UI-G11 | **done** |

U1 to U4 were checked with `cargo test -p slicer-ui` (105 passed after U3,
107 after U4), `cargo fmt --check` and `cargo clippy -D warnings` for the
desktop and the `wasm32-unknown-unknown` build; the window was not started.

U5 and F4 passed `cargo test --workspace` (742 passed, 6 corpus tests
ignored), `cargo fmt --check` and both clippy builds; the window was not
started. Limits of U5: every dab re-uploads all meshes, which may lag on large
models (not measured); a part with its own filament locks colour painting for
the whole object; the brush does not cross edges of 90 degrees or more and has
no preview; if the triangle counts of an object's parts do not add up to the
object's, paint goes to the object only and is lost when it is rebuilt from
its parts.
After U4 and F6 `cargo test --workspace` gave 732 passed, 0 failed,
6 ignored, and workspace clippy was clean.

The rules of section 2 and the "keep stable" list in section 7 still apply to
every task.


