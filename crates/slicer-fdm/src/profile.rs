//! The layer profile of an object: the layer height wanted at chosen heights,
//! as a layer editor sets it by hand.
//!
//! A profile is a list of points `(z, height)`: at `z` millimetres above the
//! bed layers are `height` thick. Between two points the height changes in
//! a straight line; below the first and above the last it stays as at that
//! point. The first layer keeps `first_layer_height` whatever the profile
//! says.
//!
//! The planner takes no profile of its own: [`LayerProfile::ranges`] turns
//! it into height ranges with a `layer_height` each (a ramp becomes a
//! staircase of short steps), which the planner already knows. So the plan
//! of [`crate::plan_layers`] and the layers of slicing come from the same
//! place, and `layer_height_max_change` smooths the steps as it smooths the
//! steps of any range.

use slicer_core::Diagnostic;
use slicer_profiles::Settings;

use crate::HeightRange;

/// The most points a profile may have.
pub const MAX_PROFILE_POINTS: usize = 256;

/// The variable layer heights a project of Orca Slicer or Bambu Studio stores
/// for an object (`points`: height above the foot of the object and layer
/// height, in millimetres), as a profile for a model `size_z` millimetres
/// high called `name`. No layer is thinner or thicker than the limits of
/// `settings` allow, as in Orca, and a profile with more points than
/// [`MAX_PROFILE_POINTS`] is thinned. `None`, with a warning, for a profile
/// that does not end where the model does, or that `settings` refuse.
pub fn project_layer_profile(
    points: &[(f64, f64)],
    size_z: f64,
    name: &str,
    settings: &Settings,
    warnings: &mut slicer_core::Diagnostics,
) -> Option<LayerProfile> {
    let top = points.last().map_or(0.0, |point| point.0);
    let (min, max) = (settings.min_layer_height, settings.max_layer_height);
    let points: Vec<_> = points
        .iter()
        .map(|&(z, height)| {
            let height = if min > 0.0 { height.max(min) } else { height };
            (z, if max > 0.0 { height.min(max) } else { height })
        })
        .collect();
    let profile = LayerProfile {
        points: fewer_points(&points, MAX_PROFILE_POINTS),
    };
    // A model cut off by the bed is a little lower than its profile.
    let near = (0.03 * size_z).max(1.0);
    if (top - size_z).abs() <= near && profile.check(settings, name).is_ok() {
        return Some(profile);
    }
    warnings.push(Diagnostic::warning(
        "project.layer_profile_skipped",
        format!("{name}: the variable layer heights of the project do not fit and were left out"),
    ));
    None
}

/// `points` thinned to at most `most`: points that lie close to the line
/// between their neighbours go first, within an ever wider tolerance.
pub fn fewer_points(points: &[(f64, f64)], most: usize) -> Vec<(f64, f64)> {
    let mut tolerance = 0.0005;
    loop {
        let mut kept: Vec<(f64, f64)> = Vec::new();
        let mut from = 0;
        for end in 1..points.len() {
            // The line from the last point kept to the one after `end`
            // must pass every point between.
            let Some(&(z1, h1)) = points.get(end + 1) else {
                break;
            };
            let (z0, h0) = points[from];
            let fits = points[from + 1..=end]
                .iter()
                .all(|&(z, h)| (h0 + (h1 - h0) * (z - z0) / (z1 - z0) - h).abs() <= tolerance);
            if !fits {
                kept.push(points[from]);
                from = end;
            }
        }
        kept.extend(points.get(from).copied());
        if points.len() > from + 1 {
            kept.extend(points.last().copied());
        }
        if kept.len() <= most {
            return kept;
        }
        tolerance *= 2.0;
    }
}

/// A change of height that one step of a ramp covers, in millimetres.
const RAMP_STEP: f64 = 0.01;

/// The most steps one ramp is cut into.
const MAX_RAMP_STEPS: usize = 64;

/// Above the top of every model, in millimetres.
const SKY: f64 = 1.0e6;

/// The layer height at chosen heights of an object (see the module).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct LayerProfile {
    /// Height above the bed and layer height, both in millimetres, with
    /// the heights strictly rising.
    pub points: Vec<(f64, f64)>,
}

impl LayerProfile {
    /// Whether the profile says nothing.
    pub fn is_empty(&self) -> bool {
        self.points.is_empty()
    }

    /// Checks the points against `settings`: finite, at most
    /// [`MAX_PROFILE_POINTS`], heights above the bed strictly rising, and
    /// every layer height between `min_layer_height` and `max_layer_height`
    /// (a limit of 0 is none). `name` is the object, for the message.
    pub fn check(&self, settings: &Settings, name: &str) -> Result<(), Diagnostic> {
        let fail = |message: String| Err(Diagnostic::error("ui.invalid_layer_profile", message));
        if self.points.len() > MAX_PROFILE_POINTS {
            return fail(format!(
                "{name}: the layer profile has {} points, but at most {MAX_PROFILE_POINTS} are taken",
                self.points.len()
            ));
        }
        let (min, max) = (settings.min_layer_height, settings.max_layer_height);
        let mut last = f64::NEG_INFINITY;
        for &(z, height) in &self.points {
            if !(z.is_finite() && height.is_finite()) || z < 0.0 {
                return fail(format!(
                    "{name}: the layer profile point at {z} mm with {height} mm is not valid"
                ));
            }
            if z <= last {
                return fail(format!(
                    "{name}: the points of the layer profile must rise; {z} mm does not lie above {last} mm"
                ));
            }
            last = z;
            if height <= 0.0
                || (min > 0.0 && height < min - 1e-9)
                || (max > 0.0 && height > max + 1e-9)
            {
                return fail(format!(
                    "{name}: the layer height {height} mm at {z} mm is outside {min} to {max} mm"
                ));
            }
        }
        Ok(())
    }

    /// The layer height wanted `z` millimetres above the bed: straight
    /// lines between the points, the first or last height beyond them;
    /// `None` for an empty profile.
    pub fn height_at(&self, z: f64) -> Option<f64> {
        let (&first, &last) = (self.points.first()?, self.points.last()?);
        if z <= first.0 {
            return Some(first.1);
        }
        if z >= last.0 {
            return Some(last.1);
        }
        self.points.windows(2).find_map(|pair| {
            let ((z0, h0), (z1, h1)) = (pair[0], pair[1]);
            (z0 <= z && z <= z1).then(|| h0 + (h1 - h0) * (z - z0) / (z1 - z0))
        })
    }

    /// The profile as height ranges that set `layer_height`, one stretch
    /// after the other and from the bed to far above any model. Ramps are
    /// steps of at most [`RAMP_STEP`] millimetres of height, rounded to a
    /// micrometre; neighbours of the same height are one range. Put them
    /// before the object's own ranges, which then count where they overlap.
    pub fn ranges(&self) -> Vec<HeightRange> {
        let Some(&(first_z, first_h)) = self.points.first() else {
            return Vec::new();
        };
        let mut pieces: Vec<(f64, f64, f64)> = Vec::new();
        let mut push = |from: f64, to: f64, height: f64| {
            let height = ((height * 1000.0).round() / 1000.0).max(0.001);
            match pieces.last_mut() {
                Some(last) if last.2 == height => last.1 = to,
                _ => pieces.push((from, to, height)),
            }
        };
        if first_z > 0.0 {
            push(0.0, first_z, first_h);
        }
        for pair in self.points.windows(2) {
            let ((z0, h0), (z1, h1)) = (pair[0], pair[1]);
            let steps = (((h1 - h0).abs() / RAMP_STEP).ceil() as usize).clamp(1, MAX_RAMP_STEPS);
            for k in 0..steps {
                let from = z0 + (z1 - z0) * k as f64 / steps as f64;
                let to = z0 + (z1 - z0) * (k + 1) as f64 / steps as f64;
                let middle = (k as f64 + 0.5) / steps as f64;
                push(from, to, h0 + (h1 - h0) * middle);
            }
        }
        let (last_z, last_h) = self.points[self.points.len() - 1];
        push(last_z, SKY, last_h);
        pieces
            .into_iter()
            .map(|(from, to, height)| {
                let mut range = HeightRange::new(from, to);
                range
                    .values
                    .push(("layer_height".to_owned(), height.to_string()));
                range
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    fn profile(points: &[(f64, f64)]) -> LayerProfile {
        LayerProfile {
            points: points.to_vec(),
        }
    }

    #[test]
    fn heights_follow_straight_lines_between_points() {
        let p = profile(&[(2.0, 0.1), (6.0, 0.3)]);
        assert_eq!(p.height_at(0.0), Some(0.1));
        assert_eq!(p.height_at(4.0), Some(0.2));
        assert_eq!(p.height_at(9.0), Some(0.3));
        assert_eq!(LayerProfile::default().height_at(1.0), None);
    }

    #[test]
    fn ranges_cover_the_height_without_gaps_and_follow_the_profile() {
        let p = profile(&[(1.0, 0.2), (5.0, 0.1), (8.0, 0.1), (12.0, 0.3)]);
        let ranges = p.ranges();
        assert_eq!(ranges[0].from, 0.0);
        assert_eq!(ranges.last().map(|r| r.to), Some(SKY));
        for pair in ranges.windows(2) {
            assert_eq!(pair[0].to, pair[1].from);
        }
        for range in &ranges {
            let height: f64 = range.values[0].1.parse().unwrap();
            let middle = (range.from + range.to.min(100.0)) / 2.0;
            let wanted = p.height_at(middle).unwrap();
            assert!(
                (height - wanted).abs() <= 0.02,
                "{height} against {wanted} at {middle}"
            );
        }
        // The flat stretch is one range, not several.
        assert_eq!(
            ranges
                .iter()
                .filter(|r| r.values[0].1 == "0.1" && r.from >= 5.0 && r.to <= 8.0)
                .count(),
            1
        );
    }

    #[test]
    fn check_names_what_is_wrong() {
        let settings = Settings::default();
        assert!(
            profile(&[(1.0, 0.2), (3.0, 0.1)])
                .check(&settings, "a")
                .is_ok()
        );
        for bad in [
            vec![(3.0, 0.2), (1.0, 0.2)],
            vec![(1.0, 0.2), (1.0, 0.2)],
            vec![(-1.0, 0.2)],
            vec![(1.0, 0.0)],
            vec![(1.0, f64::NAN)],
            vec![(1.0, settings.max_layer_height + 0.1)],
        ] {
            let error = profile(&bad).check(&settings, "Benchy").unwrap_err();
            assert_eq!(error.code, "ui.invalid_layer_profile");
            assert!(error.message.starts_with("Benchy: "), "{}", error.message);
        }
        let many = LayerProfile {
            points: (0..=MAX_PROFILE_POINTS).map(|i| (i as f64, 0.2)).collect(),
        };
        assert!(many.check(&settings, "a").is_err());
    }
}
