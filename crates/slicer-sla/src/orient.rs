//! Automatic orientation: tries a fixed set of turns of the model and keeps
//! the one with the lowest score
//!
//! `score = support_area + HEIGHT_WEIGHT · height`
//!
//! where `support_area` is the area in mm², seen from below, of the
//! surfaces that would get supports (facing down further than
//! `support_overhang_angle` from the vertical, leaving out those within one
//! layer of the model's bottom when the model stands on the plate or raft),
//! and `height` the model's height in mm. Fewer supports mean less resin
//! and fewer marks on the model; less height means fewer layers and a
//! shorter print. Own design.
//!
//! The turns are a turn about the Y axis by −75° to 90°, then about the X
//! axis by 0° to 345°, both in steps of 15°: every direction of the model
//! can point down. A turn whose model does not fit the screen is also
//! turned about the vertical axis, by 15° to 165°, and the first of these
//! that fits is taken; this changes nothing in the score. Turns that fit
//! neither way, or not under the build height, are skipped; on a tie the
//! smaller turn wins, the model as loaded first. Sine and cosine come from
//! `sin_cos_degrees`, so every platform turns the model to the same bits.

// ponytail: suction of large flat layers on the vat film is not part of
// the score.

use serde::Serialize;
use slicer_core::polygon::sin_cos_degrees;
use slicer_core::{Mesh, parallel_map};

use crate::{SlaSettings, round};

/// Degrees between the tried angles.
const STEP: f64 = 15.0;

/// What one millimetre of height weighs against supported area, in mm² per
/// mm.
const HEIGHT_WEIGHT: f64 = 10.0;

/// A turn of the model and how it scored.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Orientation {
    /// Turn about the Y axis in degrees (right-handed), applied first.
    pub rotate_y: f64,
    /// Turn about the X axis in degrees, applied after `rotate_y`.
    pub rotate_x: f64,
    /// Turn about the vertical axis in degrees, applied last; only to fit
    /// the screen.
    pub rotate_z: f64,
    /// Area in mm², seen from below, of the surfaces needing supports.
    pub support_area: f64,
    /// Height of the turned model in mm.
    pub height: f64,
    /// `support_area + 10 · height`; the lowest wins.
    pub score: f64,
    #[serde(skip)]
    matrix: [[f64; 3]; 3],
}

impl Orientation {
    /// Turns a point of the model as loaded.
    pub(crate) fn turn(&self, p: [f64; 3]) -> [f64; 3] {
        let m = &self.matrix;
        [0, 1, 2].map(|r| m[r][0] * p[0] + m[r][1] * p[1] + m[r][2] * p[2])
    }

    /// Turns every vertex of `mesh`. A turn keeps the triangles' winding.
    pub(crate) fn apply(&self, mesh: &mut Mesh) {
        for vertex in &mut mesh.vertices {
            *vertex = self.turn(*vertex);
        }
    }
}

/// The turn about X by `rotate_x` after the turn about Y by `rotate_y`
/// (degrees): `Rx · Ry`.
fn matrix(rotate_x: f64, rotate_y: f64) -> [[f64; 3]; 3] {
    let (sa, ca) = sin_cos_degrees(rotate_x);
    let (sb, cb) = sin_cos_degrees(rotate_y);
    [
        [cb, 0.0, sb],
        [sa * sb, ca, -sa * cb],
        [-ca * sb, sa, ca * cb],
    ]
}

/// The tried turns as (about X, about Y) in degrees, the smallest turns
/// first: the model as loaded, then by the sum of both angles (counted
/// from 0 either way), then by the angle about X.
fn candidates() -> Vec<(f64, f64)> {
    let mut steps: Vec<(i32, i32)> = (0..24)
        .flat_map(|x| (-5..=6).map(move |y| (x, y)))
        .collect();
    steps.sort_by_key(|&(x, y)| (x.min(24 - x) + y.abs(), x, y));
    steps
        .into_iter()
        .map(|(x, y)| (f64::from(x) * STEP, f64::from(y) * STEP))
        .collect()
}

/// The turn of `mesh` with the lowest score among those that fit; the
/// model as loaded when none fits.
pub(crate) fn best(mesh: &Mesh, settings: &SlaSettings) -> Orientation {
    let turns = candidates();
    let scored = parallel_map(turns.len(), |i| evaluate(mesh, settings, turns[i]));
    let mut best: Option<Orientation> = None;
    for (orientation, fits) in &scored {
        if *fits && best.is_none_or(|b| orientation.score < b.score) {
            best = Some(*orientation);
        }
    }
    let best = best.unwrap_or(scored[0].0);
    Orientation {
        support_area: round(best.support_area, 1e3),
        height: round(best.height, 1e3),
        score: round(best.score, 1e3),
        ..best
    }
}

/// Scores one turn; the flag tells whether the turned model fits.
fn evaluate(mesh: &Mesh, settings: &SlaSettings, (x, y): (f64, f64)) -> (Orientation, bool) {
    let matrix = matrix(x, y);
    let mut orientation = Orientation {
        rotate_y: y,
        rotate_x: x,
        rotate_z: 0.0,
        support_area: 0.0,
        height: 0.0,
        score: 0.0,
        matrix,
    };
    let vertices: Vec<[f64; 3]> = mesh.vertices.iter().map(|&v| orientation.turn(v)).collect();
    let (mut low, mut high) = ([f64::INFINITY; 3], [f64::NEG_INFINITY; 3]);
    for v in &vertices {
        for a in 0..3 {
            low[a] = low[a].min(v[a]);
            high[a] = high[a].max(v[a]);
        }
    }
    let height = high[2] - low[2];
    // The first turn about the vertical axis under which the model fits the
    // screen.
    let turn_z = (0..12).map(|k| f64::from(k) * STEP).find(|&z| {
        let (s, c) = sin_cos_degrees(z);
        let (mut low, mut high) = ([f64::INFINITY; 2], [f64::NEG_INFINITY; 2]);
        for v in &vertices {
            let p = [c * v[0] - s * v[1], s * v[0] + c * v[1]];
            for a in 0..2 {
                low[a] = low[a].min(p[a]);
                high[a] = high[a].max(p[a]);
            }
        }
        high[0] - low[0] <= settings.display_width + 1e-6
            && high[1] - low[1] <= settings.display_height + 1e-6
    });
    let fits = turn_z.is_some()
        && height + settings.raft_thickness + settings.elevation
            <= settings.max_print_height + 1e-6;
    if let Some(z) = turn_z.filter(|&z| z != 0.0) {
        let (s, c) = sin_cos_degrees(z);
        let m = orientation.matrix;
        orientation.matrix = [
            [0, 1, 2].map(|j| c * m[0][j] - s * m[1][j]),
            [0, 1, 2].map(|j| s * m[0][j] + c * m[1][j]),
            m[2],
        ];
        orientation.rotate_z = z;
    }
    let (steep, _) = sin_cos_degrees(settings.support_overhang_angle);
    // On the plate or raft the bottom needs no supports; raised, it does.
    let resting = settings.elevation == 0.0;
    let mut area = 0.0;
    for tri in &mesh.triangles {
        let [a, b, c] = tri.map(|i| vertices[i as usize]);
        let (u, v) = (
            [b[0] - a[0], b[1] - a[1], b[2] - a[2]],
            [c[0] - a[0], c[1] - a[1], c[2] - a[2]],
        );
        let normal = [
            u[1] * v[2] - u[2] * v[1],
            u[2] * v[0] - u[0] * v[2],
            u[0] * v[1] - u[1] * v[0],
        ];
        let length = (normal[0] * normal[0] + normal[1] * normal[1] + normal[2] * normal[2]).sqrt();
        // The same test as for the support points.
        if -normal[2] <= steep * length
            || resting && a[2].max(b[2]).max(c[2]) <= low[2] + settings.layer_height
        {
            continue;
        }
        area += -normal[2] / 2.0;
    }
    orientation.support_area = area;
    orientation.height = height;
    orientation.score = area + HEIGHT_WEIGHT * height;
    (orientation, fits)
}
