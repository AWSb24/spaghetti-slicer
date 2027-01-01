//! The 3D view: the bed, the model as a shaded mesh and the toolpaths up
//! to a layer, seen through an orbit camera and drawn with OpenGL in an
//! egui paint callback.
//!
//! Vertex buffers are made once per bed, model and slice (see
//! [`slicer_ui::scene`]); a frame only sets a few uniforms and issues a
//! handful of draw calls. The maths lives in [`slicer_ui::camera`] and
//! [`slicer_ui::scene`] with tests; this file is the untested GL glue.

// Every OpenGL call through glow is `unsafe`. The calls here only pass
// buffers and handles this module created itself, on the thread and
// context egui paints with.
#![allow(unsafe_code)]

use slicer_ui::i18n::tr;
use std::sync::{Arc, Mutex};

use eframe::egui::{
    self, Align2, Color32, FontId, PointerButton, Pos2, Rect, Sense, Shape, Stroke, Vec2,
};
use eframe::egui_glow::{self, ShaderVersion};
use eframe::glow::{self, HasContext};
use slicer_fdm::{Layer, Path, PathKind, Toolpaths};
use slicer_ui::camera::{CameraView, Mat4, OrbitCamera, multiply, ray_plane_z, transform_point};
use slicer_ui::paint::{self, Brush};
use slicer_ui::plate::{Model, Placement, bounds_2d, cut_normal, placed_outline};
use slicer_ui::scene::{
    CORNERS_PER_SEGMENT, INDICES_PER_SEGMENT, Lines, SEGMENTS_PER_CHUNK, Strands, Triangles,
    bed_grid, bed_plate, chunks_of, mesh_triangles, model_matrix, pick, strand_indices,
    toolpath_strands, tower_outline,
};

use crate::icons::{self, Icon};
use crate::theme;

/// Brightness of the layers below the chosen one, which is drawn at full
/// colour.
const BELOW_DIM: f32 = 0.45;

/// Which handles a selected model shows.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Mode {
    /// Turn ring, tilt rings and corner scale box.
    #[default]
    All,
    /// No handles: a drag only moves.
    Move,
    /// Turn ring and tilt rings, no corner scale box.
    Rotate,
}

/// What the 3D view shows in this frame.
pub struct Scene<'a> {
    /// Bed size in millimetres.
    pub bed: [f64; 2],
    /// The bed is a circle of the diameter `bed[0]` instead of a rectangle.
    pub bed_round: bool,
    /// The prime tower on the bed as `[x, y, width]` of its square's
    /// centre and side in millimetres; `None` to draw none.
    pub tower: Option<[f64; 3]>,
    /// The outline of the tower's wall in bed coordinates (a rib or cone
    /// wall, turned); empty draws and grabs its square.
    pub tower_shape: Vec<Vec<[f64; 2]>>,
    /// Build height in millimetres, for the first camera position.
    pub height: f64,
    /// A number that changes whenever models are added or removed.
    pub serial: u64,
    /// Every model on the plate, where it sits, whether it is selected and
    /// whether it fits the printer.
    pub models: Vec<(&'a Model, Placement, bool, bool)>,
    /// Meshes that are not printed (modifiers, negative volumes, support
    /// blockers and enforcers): the index of the model they belong to, the
    /// mesh in that model's coordinates, its transform inside the object,
    /// and the colour to draw it in.
    pub volumes: Vec<(usize, &'a slicer_core::Mesh, Mat4, [u8; 3])>,
    /// Show the toolpaths up to and including this layer instead of the
    /// model.
    pub layer: Option<usize>,
    /// How many segments of that layer to show; all if `None`.
    pub moves: Option<usize>,
    /// A click picks a face to lay a model on instead of selecting.
    pub face_mode: bool,
    /// The measuring tool is on: a click picks a point on a model. The
    /// points taken so far, in bed coordinates, at most two.
    pub measure: Option<Vec<[f64; 3]>>,
    /// Show the handles to turn and scale the selected model.
    pub handles: bool,
    /// Which handles a selected model shows.
    pub mode: Mode,
    /// The volume (an index into `volumes`) to show the arrow for that
    /// moves it up and down.
    pub lift: Option<usize>,
    /// Draw the plane a model is about to be cut with: model index and
    /// height above the bed in millimetres.
    pub cut: Option<(usize, f64, [f64; 2])>,
    /// Paint with the pointer instead of moving models: the kind of brush,
    /// for showing what is painted, and the filament colours.
    pub paint: Option<(Brush, Vec<[u8; 3]>)>,
    /// The filament colours. With more than one, the models show the colour
    /// of the filament each part prints with, also without painting.
    pub colours: Vec<[u8; 3]>,
    /// Radius in millimetres of the ring that shows the brush on the surface
    /// under the pointer; `None` shows none.
    pub brush_ring: Option<f64>,
}

/// What the paint overlays on the GPU show: the models, the kind of brush
/// and the colours.
type Overlay = (u64, Option<(std::mem::Discriminant<Brush>, Vec<[u8; 3]>)>);

/// The painted triangles of one model, by colour.
type Painted = Vec<([f32; 3], Triangles)>;

/// How far from a handle, in pixels, a press still grabs it.
const GRAB: f32 = 9.0;

/// A handle being dragged.
#[derive(Debug, Clone, Copy)]
enum Grip {
    /// The ring around the model: turns it. Angle of the pointer on the
    /// bed and rotation of the model when the drag started.
    Turn {
        index: usize,
        angle: f64,
        rotation: f64,
    },
    /// An upright ring: tips the model around axis 0 (X) or 1 (Y) of the
    /// bed through its middle. Angle of the pointer in the ring's plane
    /// when the drag started, and the tilt so far in whole degrees.
    Tilt {
        index: usize,
        axis: usize,
        angle: f64,
        degrees: f64,
    },
    /// The arrow of a volume: moves it up and down. Where the drag
    /// started on screen, the direction and length on screen of one
    /// millimetre up, and the millimetres sent so far.
    Lift {
        volume: usize,
        start: Pos2,
        up: Vec2,
        sent: f64,
    },
    /// The corner box: scales it. Distance of the pointer from the
    /// model's middle on screen and scale when the drag started.
    Scale {
        index: usize,
        distance: f32,
        scale: f64,
        middle: Pos2,
    },
}

/// The handles of the selected model on screen.
struct Handles {
    index: usize,
    center: [f64; 2],
    rotation: f64,
    scale: f64,
    ring: Vec<Pos2>,
    /// The upright rings around X and Y, and the point they turn around.
    tilt: [Vec<Pos2>; 2],
    pivot: [f64; 3],
    knob: Option<Pos2>,
    corner: Option<Pos2>,
    middle: Option<Pos2>,
}

/// Length in millimetres of the arrow that moves a volume up and down.
const ARROW: f32 = 12.0;

/// `p` mapped by `m`, without dividing by w.
fn apply_point(m: &Mat4, p: [f32; 3]) -> [f32; 3] {
    [0, 1, 2].map(|r| m[r] * p[0] + m[4 + r] * p[1] + m[8 + r] * p[2] + m[12 + r])
}

/// The middle of the bounding box of a placed model, which its upright
/// rings turn around.
fn pivot_of(model: &Model, placement: &Placement) -> [f64; 3] {
    let height = model.size[2] * placement.scale;
    [placement.center[0], placement.center[1], height / 2.0]
}

/// The rotation by `degrees` around axis 0 (X) or 1 (Y) through `pivot`.
fn tilt_matrix(axis: usize, degrees: f64, pivot: [f64; 3]) -> Mat4 {
    let (sin, cos) = degrees.to_radians().sin_cos();
    // Columns of the rotation.
    let r = if axis == 0 {
        [[1.0, 0.0, 0.0], [0.0, cos, sin], [0.0, -sin, cos]]
    } else {
        [[cos, 0.0, -sin], [0.0, 1.0, 0.0], [sin, 0.0, cos]]
    };
    // Translation: pivot - R pivot.
    let t =
        [0, 1, 2].map(|row| pivot[row] - (0..3).map(|col| r[col][row] * pivot[col]).sum::<f64>());
    let mut m = [0.0f32; 16];
    for col in 0..3 {
        for row in 0..3 {
            m[col * 4 + row] = r[col][row] as f32;
        }
    }
    m[12] = t[0] as f32;
    m[13] = t[1] as f32;
    m[14] = t[2] as f32;
    m[15] = 1.0;
    m
}

/// The angle of the point where `ray` meets the upright plane of the ring
/// around `axis` (0 X, 1 Y) through `pivot`, counterclockwise looking from
/// the positive end of the axis; `None` if the ray misses the plane.
fn upright_angle((origin, dir): ([f32; 3], [f32; 3]), axis: usize, pivot: [f64; 3]) -> Option<f64> {
    if dir[axis].abs() < 1e-6 {
        return None;
    }
    let t = (pivot[axis] as f32 - origin[axis]) / dir[axis];
    if t <= 0.0 {
        return None;
    }
    let p = [0, 1, 2].map(|k| f64::from(origin[k] + dir[k] * t) - pivot[k]);
    Some(match axis {
        // Around X, Y turns towards Z; around Y, Z turns towards X.
        0 => p[2].atan2(p[1]),
        _ => p[0].atan2(p[2]),
    })
}

/// Distance from `p` to the polyline through `points`.
fn polyline_distance(points: &[Pos2], p: Pos2) -> f32 {
    points
        .windows(2)
        .map(|w| {
            let (a, b) = (w[0], w[1]);
            let ab = b - a;
            let t = ((p - a).dot(ab) / ab.length_sq().max(1e-6)).clamp(0.0, 1.0);
            (a + ab * t).distance(p)
        })
        .fold(f32::INFINITY, f32::min)
}

/// What the user did to the models in the 3D view in this frame.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Event {
    /// The brush touches a triangle of a model, at this point in the
    /// model's coordinates.
    Paint(usize, usize, [f64; 3]),
    /// Nothing.
    None,
    /// Clicked a model, or empty space (`None`).
    Select(Option<usize>),
    /// Dragged a model across the bed by this many millimetres.
    Move(usize, [f64; 2]),
    /// Dragged the prime tower across the bed by this many millimetres.
    MoveTower([f64; 2]),
    /// Turned a model with its ring to this rotation in degrees.
    Turn(usize, f64),
    /// Scaled a model with its corner box to this factor.
    Scale(usize, f64),
    /// Moved volume `.0` (an index into [`Scene::volumes`]) up by `.1`
    /// millimetres with its arrow.
    Lift(usize, f64),
    /// Tipped a model with an upright ring around axis `.1` (0 X, 1 Y) of
    /// the bed by `.2` degrees; sent when the ring is let go.
    Tilt(usize, usize, f64),
    /// Clicked triangle `.1` of model `.0` to lay the model on.
    Face(usize, usize),
    /// Picked this point on a model for the measuring tool, in bed
    /// coordinates.
    Measure([f64; 3]),
    /// Shift-clicked triangle `.1` of model `.0` with the measuring tool to
    /// measure the wall thickness there, at `.2` in bed coordinates.
    Wall {
        /// Index of the model on the plate.
        model: usize,
        /// Index of the triangle that was clicked.
        triangle: usize,
        /// The clicked point in bed coordinates.
        point: [f64; 3],
    },
}

/// State of the 3D view: camera and GPU buffers.
#[derive(Default)]
pub struct View3d {
    /// `None` until the first frame, which fits it to the bed.
    camera: Option<OrbitCamera>,
    /// A view chosen before the camera existed; applied on the next frame.
    pending_view: Option<CameraView>,
    /// Bed and prime tower the bed buffers were made for.
    bed_sent: Option<BedKey>,
    /// Plate the model buffers were made for.
    models_sent: Option<u64>,
    /// Uploaded again when it changes.
    overlay_sent: Option<Overlay>,
    /// Whether the running drag paints.
    painting: bool,
    /// The model being dragged, the height it was grabbed at and where the
    /// pointer was on that plane last.
    dragging: Option<(usize, f32, [f32; 3])>,
    /// The point on the bed under the pointer while the prime tower is
    /// being dragged.
    tower_drag: Option<[f32; 3]>,
    /// The handle being dragged.
    grip: Option<Grip>,
    gpu: Arc<Mutex<Gpu>>,
}

impl View3d {
    /// Hands the toolpaths of a slice to the GPU on the next frames as
    /// strands `line_width` wide in the colours `color` gives, without the
    /// kinds in `hidden`, and returns the number of segments in every
    /// layer. The strands shown before stay until the new ones are there;
    /// [`View3d::clear_toolpaths`] removes them if they are of another
    /// slice.
    pub fn set_toolpaths(
        &mut self,
        toolpaths: &Toolpaths,
        line_width: f64,
        hidden: &[PathKind],
        color: impl Fn(&Path, usize, &Layer, usize) -> [u8; 3],
    ) -> Vec<usize> {
        let strands = toolpath_strands(toolpaths, line_width, hidden, color);
        let segments = strands.segments_per_layer();
        if let Ok(mut gpu) = self.gpu.lock() {
            gpu.pending_paths = Some(strands);
        }
        segments
    }

    /// Shows no toolpaths from the next frame on, until the ones of a later
    /// [`View3d::set_toolpaths`] are there.
    pub fn clear_toolpaths(&mut self) {
        if let Ok(mut gpu) = self.gpu.lock() {
            gpu.pending_paths = None;
            gpu.clear_paths = true;
        }
    }

    /// Builds the models again on the next frame, for example after
    /// another plate is shown whose serial may equal the last one's.
    pub fn forget_models(&mut self) {
        self.models_sent = None;
    }

    /// Looks at the plate from `view`, keeping the target and distance. If
    /// the camera has not been fitted yet, the view is applied with that
    /// first frame.
    pub fn look(&mut self, view: CameraView) {
        match &mut self.camera {
            Some(camera) => camera.look(view),
            None => self.pending_view = Some(view),
        }
    }

    /// Fits the whole build volume into the view again on the next frame.
    pub fn fit(&mut self) {
        self.camera = None;
        self.pending_view = None;
    }

    /// Draws the scene into the rest of `ui` and handles the mouse: a
    /// click selects, dragging a model moves it over the bed, dragging
    /// elsewhere turns the view, the right button or Shift pans, the wheel
    /// zooms, a right click selects the model under the pointer. Models can
    /// only be picked while no toolpaths are shown. Returns the event and
    /// the response of the view, for a context menu.
    pub fn show(&mut self, ui: &mut egui::Ui, scene: &Scene) -> (Event, egui::Response) {
        let (response, painter) = ui.allocate_painter(ui.available_size(), Sense::click_and_drag());
        let rect = response.rect;
        // Two quick dabs of the brush are not a double click.
        let refit = response.double_clicked() && scene.paint.is_none();
        if self
            .bed_sent
            .as_ref()
            .is_some_and(|&(bed, round, ..)| (bed, round) != (scene.bed, scene.bed_round))
            || refit
        {
            self.camera = None;
            self.pending_view = None;
        }
        let camera = self
            .camera
            .get_or_insert_with(|| OrbitCamera::fit(scene.bed, scene.height));
        if let Some(view) = self.pending_view.take() {
            camera.look(view);
        }
        let aspect = rect.width() / rect.height().max(1.0);
        let ray_at = |camera: &OrbitCamera, pos: Pos2| {
            let ndc = [
                (pos.x - rect.center().x) / (rect.width() / 2.0).max(1.0),
                -(pos.y - rect.center().y) / (rect.height() / 2.0).max(1.0),
            ];
            camera.ray(ndc, aspect)
        };
        let pickable = scene.layer.is_none();
        let mut matrices: Vec<Mat4> = scene
            .models
            .iter()
            .map(|(model, placement, ..)| model_matrix(model, placement))
            .collect();
        // A model being tipped is drawn tipped until the ring is let go.
        if let Some(Grip::Tilt {
            index,
            axis,
            degrees,
            ..
        }) = self.grip
            && let Some((model, placement, ..)) = scene.models.get(index)
            && let Some(matrix) = matrices.get_mut(index)
        {
            let pivot = pivot_of(model, placement);
            *matrix = multiply(&tilt_matrix(axis, degrees, pivot), matrix);
        }
        let hit = |camera: &OrbitCamera, pos: Pos2| {
            let (origin, dir) = ray_at(camera, pos);
            let models: Vec<(Mat4, &slicer_core::Mesh)> = matrices
                .iter()
                .zip(&scene.models)
                .map(|(m, (model, ..))| (*m, &model.mesh))
                .collect();
            pick(&models, origin, dir).map(|(index, t, triangle)| {
                let point = [
                    origin[0] + dir[0] * t,
                    origin[1] + dir[1] * t,
                    origin[2] + dir[2] * t,
                ];
                (index, point, triangle)
            })
        };

        let view_projection = camera.view_projection(aspect);
        let project = |p: [f64; 3]| {
            let n = transform_point(&view_projection, p.map(|c| c as f32))?;
            Some(Pos2::new(
                rect.center().x + n[0] * rect.width() / 2.0,
                rect.center().y - n[1] * rect.height() / 2.0,
            ))
        };
        // The brush on the surface under the pointer, as a ring on the
        // screen. Finding the surface looks at every triangle, so big models
        // go without.
        let brush_ring: Option<Vec<Pos2>> = scene.brush_ring.and_then(|radius| {
            let pos = response.hover_pos()?;
            if scene
                .models
                .iter()
                .any(|m| m.0.mesh.triangles.len() > RING_TRIANGLES)
            {
                return None;
            }
            let (index, point, triangle) = hit(camera, pos)?;
            let (model, ..) = scene.models.get(index)?;
            let corners = model.mesh.triangles.get(triangle)?;
            let world: Vec<[f64; 3]> = corners
                .iter()
                .map(|&v| {
                    let p = model.mesh.vertices.get(v as usize)?.map(|c| c as f32);
                    transform_point(&matrices[index], p).map(|q| q.map(f64::from))
                })
                .collect::<Option<_>>()?;
            let [a, b, c] = world[..] else {
                return None;
            };
            let (u, v) = (
                [0, 1, 2].map(|i| b[i] - a[i]),
                [0, 1, 2].map(|i| c[i] - a[i]),
            );
            let normal = [
                u[1] * v[2] - u[2] * v[1],
                u[2] * v[0] - u[0] * v[2],
                u[0] * v[1] - u[1] * v[0],
            ];
            let ring = slicer_ui::brush_cursor::ring_points(
                point.map(f64::from),
                normal,
                radius,
                48,
                0.05,
            );
            let screen: Vec<Pos2> = ring.iter().filter_map(|&p| project(p)).collect();
            (!ring.is_empty() && screen.len() == ring.len()).then_some(screen)
        });
        let handles = scene
            .models
            .iter()
            .position(|m| m.2)
            .filter(|_| scene.handles && pickable && !scene.face_mode && scene.mode != Mode::Move)
            .map(|index| {
                let (model, placement, ..) = &scene.models[index];
                let outline = placed_outline(model, placement);
                let c = placement.center;
                let radius = outline
                    .iter()
                    .map(|p| (p[0] - c[0]).hypot(p[1] - c[1]))
                    .fold(0.0, f64::max)
                    + 4.0;
                let on_ring = |a: f64| [c[0] + radius * a.cos(), c[1] + radius * a.sin(), 0.3];
                let ring = (0..=72)
                    .filter_map(|i| project(on_ring(f64::from(i) / 72.0 * std::f64::consts::TAU)))
                    .collect();
                let height = model.size[2] * placement.scale;
                let corner = bounds_2d(outline)
                    .filter(|_| scene.mode != Mode::Rotate)
                    .and_then(|(_, hi)| project([hi[0], hi[1], height]));
                let pivot = pivot_of(model, placement);
                let upright = radius.max(height / 2.0 + 4.0);
                let tilt = [0, 1].map(|axis| {
                    (0..=72)
                        .filter_map(|i| {
                            let a = f64::from(i) / 72.0 * std::f64::consts::TAU;
                            let (along, up) = (upright * a.cos(), upright * a.sin());
                            project(match axis {
                                0 => [pivot[0], pivot[1] + along, pivot[2] + up],
                                _ => [pivot[0] + up, pivot[1], pivot[2] + along],
                            })
                        })
                        .collect()
                });
                Handles {
                    index,
                    center: c,
                    rotation: placement.rotation_deg,
                    scale: placement.scale,
                    ring,
                    tilt,
                    pivot,
                    knob: project(on_ring(placement.rotation_deg.to_radians())),
                    corner,
                    middle: project([c[0], c[1], height / 2.0]),
                }
            });
        // The arrow of the chosen volume: from the top of its bounding box,
        // 12 mm up.
        let arrow = scene
            .lift
            .filter(|_| scene.handles && pickable)
            .and_then(|v| {
                let (item, mesh, transform, _) = scene.volumes.get(v)?;
                let world = multiply(matrices.get(*item)?, transform);
                let (lo, hi) = mesh.bounds()?;
                let middle = [0, 1].map(|a| ((lo[a] + hi[a]) / 2.0) as f32);
                let top = apply_point(&world, [middle[0], middle[1], hi[2] as f32]);
                let tip = [top[0], top[1], top[2] + ARROW];
                let (base, tip) = (project(top.map(f64::from))?, project(tip.map(f64::from))?);
                Some((v, base, tip))
            });
        let bed_angle = |camera: &OrbitCamera, pos: Pos2, center: [f64; 2]| {
            let (origin, dir) = ray_at(camera, pos);
            ray_plane_z(origin, dir, 0.0)
                .map(|p| (f64::from(p[1]) - center[1]).atan2(f64::from(p[0]) - center[0]))
        };

        let mut event = Event::None;
        let shift = ui.input(|i| i.modifiers.shift);
        if response.drag_started_by(PointerButton::Primary)
            && let Some((volume, base, tip)) = arrow
            && let Some(press) = ui.input(|i| i.pointer.press_origin())
            && polyline_distance(&[base, tip], press) < GRAB
        {
            self.grip = Some(Grip::Lift {
                volume,
                start: press,
                up: (tip - base) / ARROW,
                sent: 0.0,
            });
        }
        if response.drag_started_by(PointerButton::Primary)
            && self.grip.is_none()
            && let Some(handles) = &handles
            && let Some(press) = ui.input(|i| i.pointer.press_origin())
        {
            let near_corner = handles
                .corner
                .is_some_and(|c| c.distance(press) < GRAB + 2.0);
            if near_corner && let Some(middle) = handles.middle {
                self.grip = Some(Grip::Scale {
                    index: handles.index,
                    distance: middle.distance(press).max(1.0),
                    scale: handles.scale,
                    middle,
                });
            } else if polyline_distance(&handles.ring, press) < GRAB
                && let Some(angle) = bed_angle(camera, press, handles.center)
            {
                self.grip = Some(Grip::Turn {
                    index: handles.index,
                    angle,
                    rotation: handles.rotation,
                });
            } else if let Some(axis) =
                (0..2).find(|&a| polyline_distance(&handles.tilt[a], press) < GRAB)
                && let Some(angle) = upright_angle(ray_at(camera, press), axis, handles.pivot)
            {
                self.grip = Some(Grip::Tilt {
                    index: handles.index,
                    axis,
                    angle,
                    degrees: 0.0,
                });
            }
        }
        if let Some(grip) = self.grip {
            if let Some(pos) = response.interact_pointer_pos() {
                event = match grip {
                    Grip::Turn {
                        index,
                        angle,
                        rotation,
                    } => {
                        let center = handles.as_ref().map_or([0.0, 0.0], |h| h.center);
                        bed_angle(camera, pos, center).map_or(Event::None, |now| {
                            let turned = rotation + (now - angle).to_degrees();
                            // Whole degrees, between -180 and 180.
                            let turned = (turned + 180.0).rem_euclid(360.0) - 180.0;
                            Event::Turn(index, turned.round())
                        })
                    }
                    Grip::Scale {
                        index,
                        distance,
                        scale,
                        middle,
                    } => {
                        let factor = f64::from(middle.distance(pos) / distance);
                        Event::Scale(index, (scale * factor * 1000.0).round() / 1000.0)
                    }
                    Grip::Lift {
                        volume,
                        start,
                        up,
                        sent,
                    } => {
                        // Along the arrow on screen, in tenths of a millimetre.
                        let mm = f64::from((pos - start).dot(up) / up.length_sq().max(1e-6));
                        let mm = (mm * 10.0).round() / 10.0;
                        self.grip = Some(Grip::Lift {
                            volume,
                            start,
                            up,
                            sent: mm,
                        });
                        if mm == sent {
                            Event::None
                        } else {
                            Event::Lift(volume, mm - sent)
                        }
                    }
                    Grip::Tilt {
                        index, axis, angle, ..
                    } => {
                        let pivot = handles.as_ref().map_or([0.0; 3], |h| h.pivot);
                        if let Some(now) = upright_angle(ray_at(camera, pos), axis, pivot) {
                            // Whole degrees, between -180 and 180.
                            let turned = (now - angle).to_degrees();
                            let turned = ((turned + 180.0).rem_euclid(360.0) - 180.0).round();
                            self.grip = Some(Grip::Tilt {
                                index,
                                axis,
                                angle,
                                degrees: turned,
                            });
                        }
                        Event::None
                    }
                };
            }
            if response.drag_stopped() || !ui.input(|i| i.pointer.primary_down()) {
                if let Some(Grip::Tilt {
                    index,
                    axis,
                    degrees,
                    ..
                }) = self.grip
                    && degrees != 0.0
                {
                    event = Event::Tilt(index, axis, degrees);
                }
                self.grip = None;
            }
        } else if response.drag_started_by(PointerButton::Primary)
            && !shift
            && pickable
            && !scene.face_mode
            && scene.measure.is_none()
        {
            let origin = ui.input(|i| i.pointer.press_origin());
            if let Some((index, point, _)) = origin.and_then(|pos| hit(camera, pos)) {
                if scene.paint.is_some() {
                    self.painting = true;
                } else {
                    self.dragging = Some((index, point[2], point));
                    event = Event::Select(Some(index));
                }
            } else if scene.paint.is_none()
                && let Some(tower) = scene.tower
                && let Some(pos) = origin
            {
                let (from, dir) = ray_at(camera, pos);
                self.tower_drag = ray_plane_z(from, dir, 0.0)
                    .filter(|&point| on_tower(tower, &scene.tower_shape, point));
            }
        }
        let delta = response.drag_delta();
        let dab = |camera: &OrbitCamera, pos: Pos2| {
            let (index, point, triangle) = hit(camera, pos)?;
            let point = paint::to_model(matrices.get(index)?, point);
            Some(Event::Paint(index, triangle, point))
        };
        if self.grip.is_some() {
            // The handle takes the drag.
        } else if self.painting {
            // The brush takes the drag: the view stays where it is.
            if let Some(found) = response
                .interact_pointer_pos()
                .and_then(|pos| dab(camera, pos))
            {
                event = found;
            }
        } else if let Some((index, z, last)) = self.dragging {
            if let Some(pos) = response.interact_pointer_pos() {
                let (origin, dir) = ray_at(camera, pos);
                if let Some(point) = ray_plane_z(origin, dir, z) {
                    let moved = [f64::from(point[0] - last[0]), f64::from(point[1] - last[1])];
                    if moved != [0.0, 0.0] {
                        event = Event::Move(index, moved);
                    }
                    self.dragging = Some((index, z, point));
                }
            }
        } else if let Some(last) = self.tower_drag {
            if let Some(pos) = response.interact_pointer_pos() {
                let (origin, dir) = ray_at(camera, pos);
                if let Some(point) = ray_plane_z(origin, dir, 0.0) {
                    let moved = [f64::from(point[0] - last[0]), f64::from(point[1] - last[1])];
                    if moved != [0.0, 0.0] {
                        event = Event::MoveTower(moved);
                    }
                    self.tower_drag = Some(point);
                }
            }
        } else if response.dragged_by(PointerButton::Primary) && !shift {
            camera.rotate(delta.x, delta.y);
        } else if response.dragged() {
            camera.pan(delta.x, delta.y, rect.height());
        }
        if response.drag_stopped() {
            self.dragging = None;
            self.tower_drag = None;
        }
        // Also when the tool was put away in the middle of a stroke.
        if response.drag_stopped()
            || scene.paint.is_none()
            || !ui.input(|i| i.pointer.primary_down())
        {
            self.painting = false;
        }
        if (response.clicked() || response.secondary_clicked()) && pickable {
            let picked = response
                .interact_pointer_pos()
                .and_then(|pos| hit(camera, pos));
            event = match picked {
                _ if scene.measure.is_some() && response.clicked() => {
                    picked.map_or(Event::None, |(model, point, triangle)| {
                        let point = point.map(f64::from);
                        if shift {
                            Event::Wall {
                                model,
                                triangle,
                                point,
                            }
                        } else {
                            Event::Measure(point)
                        }
                    })
                }
                Some((index, _, triangle)) if scene.face_mode && response.clicked() => {
                    Event::Face(index, triangle)
                }
                _ => Event::Select(picked.map(|(index, ..)| index)),
            };
            if scene.paint.is_some()
                && response.clicked()
                && let Some(found) = response
                    .interact_pointer_pos()
                    .and_then(|pos| dab(camera, pos))
            {
                event = found;
            }
        }
        if response.hovered() {
            let (scroll, zoom) = ui.input(|i| (i.smooth_scroll_delta().y, i.zoom_delta()));
            let factor = (scroll / 200.0).exp() * zoom;
            if (factor - 1.0).abs() > 1e-4 {
                // Towards the point of the bed plane under the cursor.
                let point = response.hover_pos().and_then(|pos| {
                    let (origin, dir) = ray_at(camera, pos);
                    ray_plane_z(origin, dir, 0.0)
                });
                match point {
                    Some(point) => camera.zoom_at(factor, point),
                    None => camera.zoom(factor),
                }
            }
        }

        let frame = Frame {
            view_projection: camera.view_projection(aspect),
            light: camera.light_direction(),
            models: if pickable {
                scene
                    .models
                    .iter()
                    .zip(&matrices)
                    .map(|((_, _, selected, fits), matrix)| {
                        let color = match (fits, selected) {
                            (false, _) => theme::MODEL_OUTSIDE,
                            (true, true) => theme::MODEL_SELECTED,
                            (true, false) => theme::MODEL,
                        };
                        (*matrix, rgb(color))
                    })
                    .collect()
            } else {
                Vec::new()
            },
            // Outside painting, the filament colours shown over a model
            // still say whether it is selected or off the bed.
            marks: scene
                .models
                .iter()
                .map(
                    |(_, _, selected, fits)| match (scene.paint.is_some(), fits, selected) {
                        (true, ..) | (false, true, false) => None,
                        (false, false, _) => Some(rgb(theme::MODEL_OUTSIDE)),
                        (false, true, true) => Some(rgb(theme::MODEL_SELECTED)),
                    },
                )
                .collect(),
            volumes: if pickable {
                scene
                    .volumes
                    .iter()
                    .filter_map(|(item, _, transform, color)| {
                        matrices
                            .get(*item)
                            .map(|model| (multiply(model, transform), rgb(*color)))
                    })
                    .collect()
            } else {
                Vec::new()
            },
            layer: scene.layer,
            moves: scene.moves,
            plate: rgb([theme::BED.r(), theme::BED.g(), theme::BED.b()]),
        };
        self.send(scene);
        // Strands can take several frames to get to the GPU.
        if self.gpu.lock().is_ok_and(|gpu| gpu.sends_paths()) {
            ui.ctx().request_repaint();
        }

        painter.rect_filled(rect, 0.0, theme::CANVAS);
        let gpu = Arc::clone(&self.gpu);
        painter.add(egui::PaintCallback {
            rect,
            callback: Arc::new(egui_glow::CallbackFn::new(move |_info, painter| {
                if let Ok(mut gpu) = gpu.lock() {
                    gpu.paint(painter.gl(), &frame);
                }
            })),
        });
        if let Some(error) = self.gpu.lock().ok().and_then(|gpu| gpu.error.clone()) {
            painter.text(
                rect.left_bottom() + Vec2::new(8.0, -8.0),
                Align2::LEFT_BOTTOM,
                format!("3D view unavailable: {error}"),
                FontId::proportional(12.0),
                ui.visuals().error_fg_color,
            );
        }
        if let Some(handles) = &handles {
            let hover = response.hover_pos();
            let hot = |near: bool| {
                if near {
                    theme::ACCENT
                } else {
                    theme::ACCENT_DARK
                }
            };
            let on_ring = hover.is_some_and(|p| polyline_distance(&handles.ring, p) < GRAB)
                || matches!(self.grip, Some(Grip::Turn { .. }));
            painter.add(Shape::line(
                handles.ring.clone(),
                Stroke::new(2.5, hot(on_ring)),
            ));
            if let Some(knob) = handles.knob {
                painter.circle_filled(knob, 5.0, hot(on_ring));
            }
            if let Some(corner) = handles.corner {
                let on_corner = hover.is_some_and(|p| p.distance(corner) < GRAB + 2.0)
                    || matches!(self.grip, Some(Grip::Scale { .. }));
                let square = Rect::from_center_size(corner, Vec2::splat(10.0));
                painter.rect_filled(square, 1.0, hot(on_corner));
                painter.rect_stroke(
                    square,
                    1.0,
                    Stroke::new(1.0, Color32::WHITE),
                    egui::StrokeKind::Outside,
                );
            }
            // The upright rings in the colours of their axes, brighter when
            // the pointer is on them.
            for (axis, (dim, bright)) in [
                (
                    Color32::from_rgb(150, 60, 60),
                    Color32::from_rgb(235, 90, 90),
                ),
                (
                    Color32::from_rgb(60, 130, 60),
                    Color32::from_rgb(100, 210, 100),
                ),
            ]
            .into_iter()
            .enumerate()
            {
                let held = matches!(self.grip, Some(Grip::Tilt { axis: a, .. }) if a == axis);
                let near =
                    held || hover.is_some_and(|p| polyline_distance(&handles.tilt[axis], p) < GRAB);
                let color = if near { bright } else { dim };
                painter.add(Shape::line(
                    handles.tilt[axis].clone(),
                    Stroke::new(2.0, color),
                ));
            }
            if let Some(Grip::Tilt { axis, degrees, .. }) = self.grip
                && let Some(pos) = hover.or_else(|| response.interact_pointer_pos())
            {
                painter.text(
                    pos + Vec2::new(14.0, -14.0),
                    Align2::LEFT_BOTTOM,
                    format!("{} {degrees:+.0}°", ["X", "Y"][axis]),
                    FontId::proportional(13.0),
                    Color32::WHITE,
                );
            }
            let on_any = hover.is_some_and(|p| {
                polyline_distance(&handles.ring, p) < GRAB
                    || handles.tilt.iter().any(|t| polyline_distance(t, p) < GRAB)
            });
            if on_any {
                ui.ctx().set_cursor_icon(egui::CursorIcon::Grab);
            }
        }
        if let Some(ring) = brush_ring {
            painter.add(egui::Shape::closed_line(
                ring,
                Stroke::new(1.5, Color32::WHITE),
            ));
        }
        if let Some(points) = &scene.measure {
            let mark = Color32::from_rgb(255, 200, 60);
            let screen: Vec<Pos2> = points.iter().filter_map(|&p| project(p)).collect();
            for pair in screen.windows(2) {
                painter.line_segment([pair[0], pair[1]], Stroke::new(2.0, mark));
            }
            for &at in &screen {
                painter.circle_filled(at, 5.0, mark);
                painter.circle_stroke(at, 5.0, Stroke::new(1.5, Color32::BLACK));
            }
            // Two points give their distance; a third the angle at the second.
            let label = match (&points[..], &screen[..]) {
                ([a, b], [pa, pb]) => {
                    let m = slicer_ui::scene::measure(*a, *b);
                    let text = format!(
                        "{:.2} mm   X {:+.2}  Y {:+.2}  Z {:+.2}",
                        m.distance, m.delta[0], m.delta[1], m.delta[2]
                    );
                    Some((pa.lerp(*pb, 0.5), text))
                }
                ([a, vertex, b], [_, at_vertex, _]) => {
                    let m = slicer_ui::scene::measure(*a, *b);
                    let text = match slicer_ui::scene::angle_between(*a, *vertex, *b) {
                        Some(angle) => format!("{:.2} mm   {:.1}°", m.distance, angle),
                        None => format!("{:.2} mm", m.distance),
                    };
                    Some((*at_vertex, text))
                }
                _ => None,
            };
            if let Some((at, text)) = label {
                let galley =
                    painter.layout_no_wrap(text, FontId::proportional(13.0), Color32::WHITE);
                let middle = at + Vec2::new(0.0, -12.0);
                let label = Align2::CENTER_BOTTOM
                    .anchor_size(middle, galley.size())
                    .expand(4.0);
                painter.rect_filled(label, 3.0, Color32::from_black_alpha(200));
                painter.galley(label.min + Vec2::splat(4.0), galley, Color32::WHITE);
            }
        }
        if let Some((_, base, tip)) = arrow {
            let near = matches!(self.grip, Some(Grip::Lift { .. }))
                || response
                    .hover_pos()
                    .is_some_and(|p| polyline_distance(&[base, tip], p) < GRAB);
            let color = if near {
                Color32::from_rgb(110, 150, 255)
            } else {
                Color32::from_rgb(70, 100, 200)
            };
            painter.arrow(base, tip - base, Stroke::new(3.0, color));
            if near {
                ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeVertical);
            }
        }
        if let Some((index, height, tilt)) = scene.cut
            && let Some((model, placement, ..)) = scene.models.get(index)
            && let Some((lo, hi)) = bounds_2d(placed_outline(model, placement))
        {
            // The plane through the model's middle at `height`.
            let n = cut_normal(tilt);
            let c = placement.center;
            let at = |p: [f64; 2]| {
                let z = height - (n[0] * (p[0] - c[0]) + n[1] * (p[1] - c[1])) / n[2];
                project([p[0], p[1], z])
            };
            let m = 6.0;
            let corners: Vec<Pos2> = [
                [lo[0] - m, lo[1] - m],
                [hi[0] + m, lo[1] - m],
                [hi[0] + m, hi[1] + m],
                [lo[0] - m, hi[1] + m],
            ]
            .into_iter()
            .filter_map(at)
            .collect();
            if corners.len() == 4 {
                painter.add(Shape::convex_polygon(
                    corners,
                    theme::ACCENT.gamma_multiply(0.35),
                    Stroke::new(1.5, theme::ACCENT),
                ));
            }
        }
        self.view_buttons(ui, rect);
        (event, response)
    }

    /// Round buttons at the bottom left: whole bed, from above, from the
    /// front, and a menu with the other sides.
    fn view_buttons(&mut self, ui: &mut egui::Ui, rect: Rect) {
        let size = Vec2::new(46.0, 26.0);
        let corner = rect.left_bottom() + Vec2::new(12.0, -12.0 - 4.0 * (size.y + 4.0));
        let place = |row: usize| {
            Rect::from_min_size(corner + Vec2::new(0.0, row as f32 * (size.y + 4.0)), size)
        };
        let button = |ui: &mut egui::Ui, at: Rect, label: &str, tip: &str| {
            ui.put(
                at,
                egui::Button::new(egui::RichText::new(tr(label)).small())
                    .fill(theme::TOOLBAR)
                    .corner_radius(size.y / 2.0),
            )
            .on_hover_text(tr(tip))
            .clicked()
        };
        let fit = place(0);
        let fit_clicked = button(ui, fit, "", "Whole bed (double-click)");
        icons::paint(ui.painter(), fit.shrink(6.0), Icon::Fit, theme::TEXT);
        if fit_clicked {
            self.fit();
        }
        if button(ui, place(1), "Top", "Look from above") {
            self.look(CameraView::Top);
        }
        if button(ui, place(2), "Front", "Look from the front") {
            self.look(CameraView::Front);
        }
        let more = ui.put(
            place(3),
            egui::Button::new(egui::RichText::new(tr("View")).small())
                .fill(theme::TOOLBAR)
                .corner_radius(size.y / 2.0),
        );
        egui::Popup::menu(&more).show(|ui| {
            for view in CameraView::ALL {
                if ui
                    .add(egui::Button::new(tr(view.name())).shortcut_text(view.shortcut()))
                    .on_hover_text(tr(view.tip()))
                    .clicked()
                {
                    self.look(view);
                    ui.close();
                }
            }
        });
    }

    /// Builds vertex data for a changed bed or model.
    fn send(&mut self, scene: &Scene) {
        let Ok(mut gpu) = self.gpu.lock() else {
            return;
        };
        let key = (
            scene.bed,
            scene.bed_round,
            scene.tower,
            scene.tower_shape.clone(),
        );
        if self.bed_sent.as_ref() != Some(&key) {
            self.bed_sent = Some(key);
            let rgba = |c: egui::Color32| [c.r(), c.g(), c.b(), 255];
            let mut lines = bed_grid(
                scene.bed,
                scene.bed_round,
                rgba(theme::BED_GRID),
                rgba(theme::BED_BORDER),
            );
            if let Some(tower) = scene.tower {
                tower_outline(&mut lines, tower, &scene.tower_shape, [230, 140, 40, 255]);
            }
            gpu.pending_bed = Some((bed_plate(scene.bed, scene.bed_round), lines));
        }
        if self.models_sent != Some(scene.serial) {
            self.models_sent = Some(scene.serial);
            self.overlay_sent = None;
            let (distinct, shown) = distinct(&scene.models);
            let triangles = distinct.iter().map(|model| mesh_triangles(&model.mesh));
            gpu.pending_models = Some((triangles.collect(), shown));
            gpu.pending_volumes = Some(
                scene
                    .volumes
                    .iter()
                    .map(|(_, mesh, ..)| mesh_triangles(mesh))
                    .collect(),
            );
        }
        // Painting shows what the brush paints; otherwise, with several
        // filaments, the colour each part prints with.
        let shown: Option<(Brush, &[[u8; 3]])> = match &scene.paint {
            Some((brush, colours)) => Some((*brush, colours.as_slice())),
            None => {
                (scene.colours.len() > 1).then_some((Brush::Colour(0), scene.colours.as_slice()))
            }
        };
        let key = (
            scene.serial,
            shown.map(|(brush, colours)| (std::mem::discriminant(&brush), colours.to_vec())),
        );
        if self.overlay_sent.as_ref() != Some(&key) {
            self.overlay_sent = Some(key);
            // ponytail: all models again on every step of a stroke; upload
            // only the painted one if large plates make the brush lag.
            gpu.pending_overlays = Some(
                distinct(&scene.models)
                    .0
                    .iter()
                    .map(|model| match shown {
                        Some((brush, colours)) => paint::overlay(&model.mesh, brush, colours)
                            .into_iter()
                            .map(|(colour, triangles)| (rgb(colour), triangles))
                            .collect(),
                        None => Vec::new(),
                    })
                    .collect(),
            );
        }
    }
}

fn rgb(c: [u8; 3]) -> [f32; 3] {
    c.map(|v| f32::from(v) / 255.0)
}

/// The models of a scene without the copies that share one, and for every
/// model of the scene its place among them.
fn distinct<'a>(models: &[(&'a Model, Placement, bool, bool)]) -> (Vec<&'a Model>, Vec<usize>) {
    let mut distinct: Vec<&Model> = Vec::new();
    let places = models
        .iter()
        .map(|&(model, ..)| {
            let known = distinct
                .iter()
                .position(|other| std::ptr::eq(*other, model));
            known.unwrap_or_else(|| {
                distinct.push(model);
                distinct.len() - 1
            })
        })
        .collect();
    (distinct, places)
}

/// Everything a frame needs from the app, copied into the paint callback.
struct Frame {
    view_projection: Mat4,
    light: [f32; 3],
    /// Model matrix and colour of every model shown, in plate order.
    models: Vec<(Mat4, [f32; 3])>,
    /// Per model, the colour mixed into its filament colours to mark it as
    /// selected or off the bed; `None` shows them as they are.
    marks: Vec<Option<[f32; 3]>>,
    /// Model matrix and colour of every volume shown, in scene order.
    volumes: Vec<(Mat4, [f32; 3])>,
    layer: Option<usize>,
    moves: Option<usize>,
    plate: [f32; 3],
}

/// GPU objects, made and used only inside the paint callback where the GL
/// context is current. Data waits in the `pending_` fields until then.
#[derive(Default)]
struct Gpu {
    programs: Option<Programs>,
    /// Why nothing can be drawn, once something failed.
    error: Option<String>,
    plate: Option<Buffers>,
    grid: Option<Buffers>,
    /// The models without copies.
    models: Vec<Buffers>,
    /// For every model in plate order, its place in `models` and `overlays`.
    shown: Vec<usize>,
    volumes: Vec<Buffers>,
    /// Painted triangles over every entry of `models`, with their colours.
    overlays: Vec<Vec<(Buffers, [f32; 3])>>,
    paths: Option<Paths>,
    /// New strands on their way to take the place of `paths`.
    upload: Option<Upload>,
    /// Whether to delete `paths` and `upload` first.
    clear_paths: bool,
    pending_bed: Option<(Triangles, Lines)>,
    pending_models: Option<(Vec<Triangles>, Vec<usize>)>,
    pending_volumes: Option<Vec<Triangles>>,
    pending_overlays: Option<Vec<Painted>>,
    pending_paths: Option<Strands>,
}

/// A vertex array with its buffers.
struct Buffers {
    vao: glow::VertexArray,
    buffers: Vec<glow::Buffer>,
    count: i32,
}

/// The strands of a slice on the GPU.
struct Paths {
    /// [`SEGMENTS_PER_CHUNK`] segments each, the last one fewer.
    chunks: Vec<Buffers>,
    /// The triangles of a chunk, shared by all of them.
    indices: glow::Buffer,
    /// Only the layer ends; the corners are on the GPU.
    strands: Strands,
}

/// Strands being sent to the GPU, over several frames in the browser.
struct Upload {
    strands: Strands,
    paths: Paths,
    /// Passed once the GPU has drawn everything from before it.
    #[cfg(target_arch = "wasm32")]
    fence: Option<glow::Fence>,
}

/// The most chunks sent in one frame of the browser, 10 MB.
#[cfg(target_arch = "wasm32")]
const CHUNKS_PER_FRAME: usize = 8;

struct Program {
    program: glow::Program,
    mvp: Option<glow::UniformLocation>,
    model: Option<glow::UniformLocation>,
    color: Option<glow::UniformLocation>,
    light: Option<glow::UniformLocation>,
    dim: Option<glow::UniformLocation>,
    alpha: Option<glow::UniformLocation>,
}

struct Programs {
    shaded: Program,
    lines: Program,
    strands: Program,
}

const SHADED_VERTEX: &str = "
uniform mat4 u_mvp;
uniform mat4 u_model;
ATTRIBUTE vec3 a_pos;
ATTRIBUTE vec3 a_normal;
VARYING vec3 v_normal;
void main() {
    v_normal = (u_model * vec4(a_normal, 0.0)).xyz;
    gl_Position = u_mvp * vec4(a_pos, 1.0);
}
";

const SHADED_FRAGMENT: &str = "
uniform vec3 u_color;
uniform vec3 u_light;
uniform float u_alpha;
VARYING vec3 v_normal;
void main() {
    float light = abs(dot(normalize(v_normal), u_light));
    FRAG_COLOR = vec4(u_color * (0.3 + 0.7 * light), u_alpha);
}
";

const LINES_VERTEX: &str = "
uniform mat4 u_mvp;
uniform float u_dim;
ATTRIBUTE vec3 a_pos;
ATTRIBUTE vec4 a_color;
VARYING vec4 v_color;
void main() {
    v_color = vec4(a_color.rgb * u_dim, 1.0);
    gl_Position = u_mvp * vec4(a_pos, 1.0);
}
";

const LINES_FRAGMENT: &str = "
VARYING vec4 v_color;
void main() {
    FRAG_COLOR = v_color;
}
";

const STRANDS_VERTEX: &str = "
uniform mat4 u_mvp;
uniform float u_dim;
ATTRIBUTE vec3 a_pos;
ATTRIBUTE vec3 a_normal;
ATTRIBUTE vec4 a_tint;
VARYING vec3 v_normal;
VARYING vec3 v_color;
void main() {
    v_normal = a_normal;
    v_color = a_tint.rgb * u_dim;
    gl_Position = u_mvp * vec4(a_pos, 1.0);
}
";

const STRANDS_FRAGMENT: &str = "
uniform vec3 u_light;
VARYING vec3 v_normal;
VARYING vec3 v_color;
void main() {
    float light = max(dot(normalize(v_normal), u_light), 0.0);
    FRAG_COLOR = vec4(v_color * (0.35 + 0.65 * light), 1.0);
}
";

/// Lines that make one shader source work on GLSL 1.20 to 4.x and ES.
fn shader_header(version: ShaderVersion, fragment: bool) -> String {
    let mut header = version.version_declaration().to_owned();
    if version.is_embedded() && fragment {
        header.push_str("precision mediump float;\n");
    }
    header.push_str(match (version.is_new_shader_interface(), fragment) {
        (true, false) => "#define ATTRIBUTE in\n#define VARYING out\n",
        (true, true) => "#define VARYING in\nout vec4 frag_color;\n#define FRAG_COLOR frag_color\n",
        (false, _) => {
            "#define ATTRIBUTE attribute\n#define VARYING varying\n#define FRAG_COLOR gl_FragColor\n"
        }
    });
    header
}

impl Program {
    /// Compiles and links; attribute 0 is the position, 1 the normal or
    /// colour.
    fn new(gl: &glow::Context, vertex: &str, fragment: &str) -> Result<Self, String> {
        let version = ShaderVersion::get(gl);
        unsafe {
            let program = gl.create_program()?;
            let mut shaders = Vec::new();
            for (kind, source, is_fragment) in [
                (glow::VERTEX_SHADER, vertex, false),
                (glow::FRAGMENT_SHADER, fragment, true),
            ] {
                let shader = gl.create_shader(kind)?;
                gl.shader_source(shader, &(shader_header(version, is_fragment) + source));
                gl.compile_shader(shader);
                if !gl.get_shader_compile_status(shader) {
                    return Err(gl.get_shader_info_log(shader));
                }
                gl.attach_shader(program, shader);
                shaders.push(shader);
            }
            gl.bind_attrib_location(program, 0, "a_pos");
            gl.bind_attrib_location(program, 1, "a_normal");
            gl.bind_attrib_location(program, 1, "a_color");
            gl.bind_attrib_location(program, 2, "a_tint");
            gl.link_program(program);
            if !gl.get_program_link_status(program) {
                return Err(gl.get_program_info_log(program));
            }
            for shader in shaders {
                gl.detach_shader(program, shader);
                gl.delete_shader(shader);
            }
            let uniform = |name: &str| gl.get_uniform_location(program, name);
            Ok(Self {
                program,
                mvp: uniform("u_mvp"),
                model: uniform("u_model"),
                color: uniform("u_color"),
                light: uniform("u_light"),
                dim: uniform("u_dim"),
                alpha: uniform("u_alpha"),
            })
        }
    }
}

impl Buffers {
    /// Uploads vertex attributes: (bytes, components, type, normalized).
    fn new(
        gl: &glow::Context,
        attributes: &[(&[u8], i32, u32, bool)],
        count: usize,
    ) -> Result<Self, String> {
        unsafe {
            let vao = gl.create_vertex_array()?;
            gl.bind_vertex_array(Some(vao));
            let mut buffers = Vec::new();
            for (index, &(bytes, size, kind, normalized)) in attributes.iter().enumerate() {
                let buffer = gl.create_buffer()?;
                gl.bind_buffer(glow::ARRAY_BUFFER, Some(buffer));
                gl.buffer_data_u8_slice(glow::ARRAY_BUFFER, bytes, glow::STATIC_DRAW);
                gl.enable_vertex_attrib_array(index as u32);
                gl.vertex_attrib_pointer_f32(index as u32, size, kind, normalized, 0, 0);
                buffers.push(buffer);
            }
            gl.bind_vertex_array(None);
            gl.bind_buffer(glow::ARRAY_BUFFER, None);
            Ok(Self {
                vao,
                buffers,
                count: i32::try_from(count).map_err(|e| e.to_string())?,
            })
        }
    }

    fn triangles(gl: &glow::Context, triangles: &Triangles) -> Result<Self, String> {
        Self::new(
            gl,
            &[
                (
                    bytemuck::cast_slice(&triangles.positions),
                    3,
                    glow::FLOAT,
                    false,
                ),
                (
                    bytemuck::cast_slice(&triangles.normals),
                    3,
                    glow::FLOAT,
                    false,
                ),
            ],
            triangles.positions.len(),
        )
    }

    fn lines(gl: &glow::Context, lines: &Lines) -> Result<Self, String> {
        Self::new(
            gl,
            &[
                (
                    bytemuck::cast_slice(&lines.positions),
                    3,
                    glow::FLOAT,
                    false,
                ),
                (lines.colors.as_flattened(), 4, glow::UNSIGNED_BYTE, true),
            ],
            lines.positions.len(),
        )
    }

    /// Chunk `chunk` of `strands`, drawn with the triangles in `indices`.
    fn strands(
        gl: &glow::Context,
        strands: &Strands,
        chunk: usize,
        indices: glow::Buffer,
    ) -> Result<Self, String> {
        let size = SEGMENTS_PER_CHUNK * CORNERS_PER_SEGMENT;
        let corners = chunk * size..strands.positions.len().min((chunk + 1) * size);
        let count = corners.len();
        let buffers = Self::new(
            gl,
            &[
                (
                    bytemuck::cast_slice(&strands.positions[corners.clone()]),
                    3,
                    glow::FLOAT,
                    false,
                ),
                (
                    bytemuck::cast_slice(&strands.normals[corners.clone()]),
                    4,
                    glow::BYTE,
                    true,
                ),
                (
                    strands.colors[corners].as_flattened(),
                    4,
                    glow::UNSIGNED_BYTE,
                    true,
                ),
            ],
            count,
        )?;
        unsafe {
            gl.bind_vertex_array(Some(buffers.vao));
            gl.bind_buffer(glow::ELEMENT_ARRAY_BUFFER, Some(indices));
            gl.bind_vertex_array(None);
            gl.bind_buffer(glow::ELEMENT_ARRAY_BUFFER, None);
        }
        Ok(buffers)
    }

    fn delete(self, gl: &glow::Context) {
        unsafe {
            gl.delete_vertex_array(self.vao);
            for buffer in self.buffers {
                gl.delete_buffer(buffer);
            }
        }
    }

    fn draw(&self, gl: &glow::Context, mode: u32, range: std::ops::Range<usize>) {
        let (Ok(first), Ok(count)) = (
            i32::try_from(range.start),
            i32::try_from(range.end.saturating_sub(range.start)),
        ) else {
            return;
        };
        if count > 0 {
            unsafe {
                gl.bind_vertex_array(Some(self.vao));
                gl.draw_arrays(mode, first, count);
            }
        }
    }
}

impl Paths {
    /// Draws `segments`.
    fn draw(&self, gl: &glow::Context, segments: std::ops::Range<usize>) {
        for (chunk, part) in chunks_of(segments) {
            let Some(buffers) = self.chunks.get(chunk) else {
                return;
            };
            // At most the indices of one chunk, which fit.
            let count = (part.len() * INDICES_PER_SEGMENT) as i32;
            let offset = (part.start * INDICES_PER_SEGMENT * size_of::<u16>()) as i32;
            unsafe {
                gl.bind_vertex_array(Some(buffers.vao));
                gl.draw_elements(glow::TRIANGLES, count, glow::UNSIGNED_SHORT, offset);
            }
        }
    }

    fn delete(self, gl: &glow::Context) {
        for chunk in self.chunks {
            chunk.delete(gl);
        }
        unsafe { gl.delete_buffer(self.indices) };
    }
}

impl Upload {
    fn new(gl: &glow::Context, mut strands: Strands) -> Result<Self, String> {
        let indices = unsafe {
            let buffer = gl.create_buffer()?;
            // An index buffer is bound to a vertex array, and desktop OpenGL
            // has none by default.
            let vao = gl.create_vertex_array()?;
            gl.bind_vertex_array(Some(vao));
            gl.bind_buffer(glow::ELEMENT_ARRAY_BUFFER, Some(buffer));
            gl.buffer_data_u8_slice(
                glow::ELEMENT_ARRAY_BUFFER,
                bytemuck::cast_slice(&strand_indices()),
                glow::STATIC_DRAW,
            );
            gl.bind_vertex_array(None);
            gl.bind_buffer(glow::ELEMENT_ARRAY_BUFFER, None);
            gl.delete_vertex_array(vao);
            buffer
        };
        let layer_ends = std::mem::take(&mut strands.layer_ends);
        Ok(Self {
            strands,
            paths: Paths {
                chunks: Vec::new(),
                indices,
                strands: Strands {
                    layer_ends,
                    ..Strands::default()
                },
            },
            #[cfg(target_arch = "wasm32")]
            fence: None,
        })
    }

    /// The most chunks to send in this frame.
    #[cfg(not(target_arch = "wasm32"))]
    fn chunks_now(&mut self, _gl: &glow::Context) -> usize {
        usize::MAX
    }

    /// The most chunks to send in this frame: none until the GPU has drawn
    /// the earlier frames. In the browser, sending while the GPU is behind
    /// stops the page until it has caught up, a second and more when it
    /// draws a large model in software.
    #[cfg(target_arch = "wasm32")]
    fn chunks_now(&mut self, gl: &glow::Context) -> usize {
        // WebGL 1 has no fences. The version glow remembers; asking WebGL
        // (`ShaderVersion::get`) would wait for the GPU as well.
        if gl.version().major < 3 {
            return usize::MAX;
        }
        if let Some(fence) = self.fence {
            unsafe {
                if gl.get_sync_status(fence) != glow::SIGNALED {
                    return 0;
                }
                gl.delete_sync(fence);
            }
            self.fence = None;
            return CHUNKS_PER_FRAME;
        }
        // Without a fence, sending waits by itself.
        self.fence = unsafe { gl.fence_sync(glow::SYNC_GPU_COMMANDS_COMPLETE, 0).ok() };
        if self.fence.is_some() {
            0
        } else {
            CHUNKS_PER_FRAME
        }
    }

    /// Sends the next chunks, at most `most`; returns whether all are sent.
    fn send(&mut self, gl: &glow::Context, most: usize) -> Result<bool, String> {
        let all = (self.strands.positions.len()).div_ceil(SEGMENTS_PER_CHUNK * CORNERS_PER_SEGMENT);
        let paths = &mut self.paths;
        for chunk in (paths.chunks.len()..all).take(most) {
            let buffers = Buffers::strands(gl, &self.strands, chunk, paths.indices)?;
            paths.chunks.push(buffers);
        }
        Ok(paths.chunks.len() == all)
    }

    fn delete(self, gl: &glow::Context) {
        #[cfg(target_arch = "wasm32")]
        if let Some(fence) = self.fence {
            unsafe { gl.delete_sync(fence) };
        }
        self.paths.delete(gl);
    }
}

/// Replaces `slot` with new buffers, deleting the old ones.
fn replace(
    gl: &glow::Context,
    slot: &mut Option<Buffers>,
    new: Result<Buffers, String>,
) -> Result<(), String> {
    if let Some(old) = slot.take() {
        old.delete(gl);
    }
    *slot = Some(new?);
    Ok(())
}

impl Gpu {
    fn paint(&mut self, gl: &glow::Context, frame: &Frame) {
        if self.error.is_some() {
            return;
        }
        if let Err(error) = self.prepare(gl) {
            self.error = Some(error);
            return;
        }
        let Some(programs) = &self.programs else {
            return;
        };
        let identity: Mat4 = [
            1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
        ];
        unsafe {
            gl.depth_mask(true);
            gl.clear(glow::DEPTH_BUFFER_BIT);
            gl.enable(glow::DEPTH_TEST);
            gl.depth_func(glow::LEQUAL);
            gl.disable(glow::BLEND);

            let shaded = &programs.shaded;
            gl.use_program(Some(shaded.program));
            gl.uniform_3_f32_slice(shaded.light.as_ref(), &frame.light);
            let solid = |buffers: Option<&Buffers>, model: &Mat4, color: &[f32; 3], alpha: f32| {
                if let Some(buffers) = buffers {
                    let mvp = multiply(&frame.view_projection, model);
                    gl.uniform_matrix_4_f32_slice(shaded.mvp.as_ref(), false, &mvp);
                    gl.uniform_matrix_4_f32_slice(shaded.model.as_ref(), false, model);
                    gl.uniform_3_f32_slice(shaded.color.as_ref(), color);
                    gl.uniform_1_f32(shaded.alpha.as_ref(), alpha);
                    let count = usize::try_from(buffers.count).unwrap_or(0);
                    buffers.draw(gl, glow::TRIANGLES, 0..count);
                }
            };
            solid(self.plate.as_ref(), &identity, &frame.plate, 1.0);
            for (&place, (model, color)) in self.shown.iter().zip(&frame.models) {
                solid(self.models.get(place), model, color, 1.0);
            }
            // The same triangles at the same depth, which LEQUAL lets through.
            for (index, (&place, (model, _))) in self.shown.iter().zip(&frame.models).enumerate() {
                let Some(overlays) = self.overlays.get(place) else {
                    continue;
                };
                let mark = frame.marks.get(index).copied().flatten();
                for (buffers, color) in overlays {
                    let color = match mark {
                        Some(mark) => [0, 1, 2].map(|i| (color[i] + mark[i]) / 2.0),
                        None => *color,
                    };
                    solid(Some(buffers), model, &color, 1.0);
                }
            }
            // Volumes are drawn through the model, so that a modifier or a
            // negative volume inside it stays visible.
            if !frame.volumes.is_empty() {
                gl.enable(glow::BLEND);
                gl.blend_func(glow::SRC_ALPHA, glow::ONE_MINUS_SRC_ALPHA);
                gl.enable(glow::CULL_FACE);
                gl.cull_face(glow::BACK);
                gl.disable(glow::DEPTH_TEST);
                for (buffers, (model, color)) in self.volumes.iter().zip(&frame.volumes) {
                    solid(Some(buffers), model, color, 0.3);
                }
                gl.enable(glow::DEPTH_TEST);
                gl.disable(glow::CULL_FACE);
                gl.disable(glow::BLEND);
            }

            let lines = &programs.lines;
            gl.use_program(Some(lines.program));
            gl.uniform_matrix_4_f32_slice(lines.mvp.as_ref(), false, &frame.view_projection);
            gl.uniform_1_f32(lines.dim.as_ref(), 1.0);
            if let Some(grid) = &self.grid {
                let count = usize::try_from(grid.count).unwrap_or(0);
                grid.draw(gl, glow::LINES, 0..count);
            }
            if let (Some(layer), Some(paths)) = (frame.layer, &self.paths) {
                let strands = &programs.strands;
                gl.use_program(Some(strands.program));
                gl.uniform_matrix_4_f32_slice(strands.mvp.as_ref(), false, &frame.view_projection);
                gl.uniform_3_f32_slice(strands.light.as_ref(), &frame.light);
                gl.uniform_1_f32(strands.dim.as_ref(), BELOW_DIM);
                paths.draw(gl, paths.strands.below(layer));
                gl.uniform_1_f32(strands.dim.as_ref(), 1.0);
                let top = paths.strands.layer(layer);
                let end = (frame.moves).map_or(top.end, |moves| (top.start + moves).min(top.end));
                paths.draw(gl, top.start..end);
            }

            gl.bind_vertex_array(None);
            gl.use_program(None);
            gl.disable(glow::DEPTH_TEST);
        }
    }

    /// Compiles the shaders on the first frame and uploads waiting data.
    fn prepare(&mut self, gl: &glow::Context) -> Result<(), String> {
        if self.programs.is_none() {
            self.programs = Some(Programs {
                shaded: Program::new(gl, SHADED_VERTEX, SHADED_FRAGMENT)?,
                lines: Program::new(gl, LINES_VERTEX, LINES_FRAGMENT)?,
                strands: Program::new(gl, STRANDS_VERTEX, STRANDS_FRAGMENT)?,
            });
        }
        if let Some((plate, grid)) = self.pending_bed.take() {
            replace(gl, &mut self.plate, Buffers::triangles(gl, &plate))?;
            replace(gl, &mut self.grid, Buffers::lines(gl, &grid))?;
        }
        if let Some(overlays) = self.pending_overlays.take() {
            for (old, _) in self.overlays.drain(..).flatten() {
                old.delete(gl);
            }
            for model in overlays {
                let mut buffers = Vec::with_capacity(model.len());
                for (color, triangles) in model {
                    buffers.push((Buffers::triangles(gl, &triangles)?, color));
                }
                self.overlays.push(buffers);
            }
        }
        if let Some((models, shown)) = self.pending_models.take() {
            self.shown = shown;
            for old in self.models.drain(..) {
                old.delete(gl);
            }
            for model in &models {
                self.models.push(Buffers::triangles(gl, model)?);
            }
        }
        if let Some(volumes) = self.pending_volumes.take() {
            for old in self.volumes.drain(..) {
                old.delete(gl);
            }
            for volume in &volumes {
                self.volumes.push(Buffers::triangles(gl, volume)?);
            }
        }
        self.prepare_paths(gl)
    }

    /// Whether strands are still on their way to the GPU; after an error
    /// nothing is sent any more.
    fn sends_paths(&self) -> bool {
        self.error.is_none() && (self.pending_paths.is_some() || self.upload.is_some())
    }

    /// Sends waiting strands, as many as [`Upload::chunks_now`] allows, and
    /// shows them once all are sent.
    fn prepare_paths(&mut self, gl: &glow::Context) -> Result<(), String> {
        if std::mem::take(&mut self.clear_paths) {
            if let Some(old) = self.paths.take() {
                old.delete(gl);
            }
            if let Some(old) = self.upload.take() {
                old.delete(gl);
            }
        }
        if let Some(strands) = self.pending_paths.take() {
            let new = Upload::new(gl, strands)?;
            if let Some(old) = self.upload.replace(new) {
                old.delete(gl);
            }
        }
        let Some(upload) = &mut self.upload else {
            return Ok(());
        };
        let most = upload.chunks_now(gl);
        if upload.send(gl, most)?
            && let Some(done) = self.upload.take()
            && let Some(old) = self.paths.replace(done.paths)
        {
            old.delete(gl);
        }
        Ok(())
    }
}

/// The most triangles of a model for which the brush ring follows the pointer.
const RING_TRIANGLES: usize = 400_000;

/// What [`View3d`] remembers of the bed it sent: size, round, tower and the
/// outline of the tower's wall.
type BedKey = ([f64; 2], bool, Option<[f64; 3]>, Vec<Vec<[f64; 2]>>);

/// Whether `point` on the bed lies on the prime tower `[x, y, width]`: in
/// the contours of its wall if it has any, else in its square.
fn on_tower([x, y, width]: [f64; 3], shape: &[Vec<[f64; 2]>], point: [f32; 3]) -> bool {
    let (px, py) = (f64::from(point[0]), f64::from(point[1]));
    if shape.is_empty() {
        let half = width / 2.0;
        return half > 0.0 && (px - x).abs() <= half && (py - y).abs() <= half;
    }
    // Even-odd rule over all contours.
    let mut inside = false;
    for contour in shape {
        for (i, a) in contour.iter().enumerate() {
            let b = contour[(i + 1) % contour.len()];
            if (a[1] > py) != (b[1] > py) && px < a[0] + (py - a[1]) / (b[1] - a[1]) * (b[0] - a[0])
            {
                inside = !inside;
            }
        }
    }
    inside
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::{Gpu, Strands, distinct, on_tower};
    use slicer_core::Mesh;
    use slicer_ui::plate::{Model, Placement};

    #[test]
    fn strands_ask_for_frames_until_sent_or_an_error() {
        let mut gpu = Gpu::default();
        assert!(!gpu.sends_paths());
        gpu.pending_paths = Some(Strands::default());
        assert!(gpu.sends_paths());
        gpu.error = Some("lost".to_owned());
        assert!(!gpu.sends_paths());
    }

    #[test]
    fn copies_of_a_model_are_sent_once() {
        let cube = |size| Model::from_mesh("cube", Mesh::cuboid(size, 10.0, 10.0)).unwrap();
        let (a, b) = (cube(10.0), cube(20.0));
        let at = Placement {
            center: [0.0, 0.0],
            rotation_deg: 0.0,
            scale: 1.0,
        };
        let scene = [&a, &b, &a, &a].map(|model| (model, at, false, true));
        let (models, places) = distinct(&scene);
        assert_eq!(models.len(), 2);
        assert_eq!(places, [0, 1, 0, 0]);
    }

    #[test]
    fn the_prime_tower_is_grabbed_by_its_square() {
        let tower = [100.0, 50.0, 20.0];
        assert!(on_tower(tower, &[], [109.0, 41.0, 0.0]));
        assert!(!on_tower(tower, &[], [111.0, 50.0, 0.0]));
        assert!(!on_tower([100.0, 50.0, 0.0], &[], [100.0, 50.0, 0.0]));
    }

    #[test]
    fn a_turned_tower_is_grabbed_by_its_outline() {
        // A square turned by 45 degrees around (100, 50): a diamond.
        let diamond = vec![vec![
            [100.0, 40.0],
            [110.0, 50.0],
            [100.0, 60.0],
            [90.0, 50.0],
        ]];
        let tower = [100.0, 50.0, 14.0];
        assert!(on_tower(tower, &diamond, [104.0, 50.0, 0.0]));
        // In the corner of its square, outside the diamond.
        assert!(!on_tower(tower, &diamond, [106.0, 56.0, 0.0]));
    }
}
