//! Editing the layer profile of an object by hand: adding, moving, removing
//! and resetting its points.
//!
//! What a profile means and what the slicer makes of it lives in
//! [`slicer_fdm::LayerProfile`]; this module keeps the points in an order and
//! within the limits the printer sets while the layer height view lets the
//! user drag them. Every change ends in [`Plate::set_layer_profile`], so it is
//! checked like a profile read from a project file and counts like any other
//! object setting: the serial goes up and the history makes it one step.

use slicer_core::Diagnostic;
use slicer_fdm::LayerProfile;
use slicer_profiles::Settings;

use crate::plate::Plate;

/// The thinnest layer height a moved point is kept at where the settings set
/// no minimum of their own, in millimetres; [`LayerProfile::check`] refuses 0.
const LOWEST_HEIGHT: f64 = 0.001;

/// Room a moved point keeps to the neighbouring points, in millimetres, so
/// that the points stay strictly rising.
const NEIGHBOUR_GAP: f64 = 1e-6;

/// How far two heights may differ and still count as the same point, in
/// millimetres.
const SAME_Z: f64 = 1e-9;

impl Plate {
    /// Gives object `index` the layer profile `profile`, or none with `None`.
    ///
    /// The profile is checked against `settings` first (see
    /// [`LayerProfile::check`]); one the engine refuses leaves the object as it
    /// was, and its diagnostic names the object. A profile without points
    /// means no profile. A change is recorded like any other object setting:
    /// the serial goes up, so views redraw and the next slice takes the new
    /// layers, and the history makes it a step. Returns whether the object
    /// changed.
    pub fn set_layer_profile(
        &mut self,
        index: usize,
        profile: Option<LayerProfile>,
        settings: &Settings,
    ) -> Result<bool, Diagnostic> {
        let Some(item) = self.items.get(index) else {
            return Ok(false);
        };
        let name = item.model.name.as_str();
        let profile = profile.filter(|profile| !profile.is_empty());
        if let Some(profile) = &profile {
            profile.check(settings, name)?;
        }
        Ok(self.replace_layer_profile(index, profile))
    }

    /// Adds the point `(z, height)` to the layer profile of object `index`,
    /// replacing the layer height of the point at the same `z`; the points
    /// stay strictly rising. Fails, changing nothing, if the engine refuses
    /// the profile (see [`Plate::set_layer_profile`]), for example because it
    /// would have more than [`slicer_fdm::MAX_PROFILE_POINTS`] points.
    pub fn add_layer_point(
        &mut self,
        index: usize,
        z: f64,
        height: f64,
        settings: &Settings,
    ) -> Result<bool, Diagnostic> {
        let Some(item) = self.items.get(index) else {
            return Ok(false);
        };
        let mut profile = item.layer_profile.clone().unwrap_or_default();
        let same_z = profile
            .points
            .iter()
            .position(|&(point_z, _)| same_point(point_z, z));
        match same_z {
            Some(at) => profile.points[at].1 = height,
            None => {
                let at = profile.points.partition_point(|&(point_z, _)| point_z < z);
                profile.points.insert(at, (z, height));
            }
        }
        self.set_layer_profile(index, Some(profile), settings)
    }

    /// Moves point `point` of the layer profile of object `index` to `z`
    /// millimetres above the bed, with the layer height `height`.
    ///
    /// Both stay inside what the printer takes: `height` between
    /// `min_layer_height` and `max_layer_height` (a limit of 0 is none, and no
    /// height under a thousandth of a millimetre), and `z` at 0 or above and
    /// strictly between the neighbouring points, which the point does not
    /// overtake.
    /// Returns whether the object changed; an object or point that does not
    /// exist changes nothing.
    pub fn move_layer_point(
        &mut self,
        index: usize,
        point: usize,
        z: f64,
        height: f64,
        settings: &Settings,
    ) -> Result<bool, Diagnostic> {
        let Some(item) = self.items.get(index) else {
            return Ok(false);
        };
        let Some(mut profile) = item.layer_profile.clone() else {
            return Ok(false);
        };
        let (thinnest, thickest) = height_limits(settings);
        let below = point.checked_sub(1).and_then(|i| profile.points.get(i));
        let above = point.checked_add(1).and_then(|i| profile.points.get(i));
        let lowest_z = match below {
            Some(&(previous, _)) => previous + NEIGHBOUR_GAP,
            None => 0.0,
        };
        let highest_z = match above {
            Some(&(next, _)) => next - NEIGHBOUR_GAP,
            None => f64::INFINITY,
        };
        // Neighbours closer than twice the gap leave only their middle.
        let z = if lowest_z <= highest_z {
            z.clamp(lowest_z, highest_z)
        } else {
            (lowest_z + highest_z) / 2.0
        };
        let Some(entry) = profile.points.get_mut(point) else {
            return Ok(false);
        };
        *entry = (z, height.clamp(thinnest, thickest));
        self.set_layer_profile(index, Some(profile), settings)
    }

    /// Smooths the layer heights of the layer profile of object `index`: every
    /// point in between takes a weighted mean of its two neighbours and
    /// itself (a quarter of each neighbour, half of itself), kept between the
    /// limits of `settings` (see [`height_limits`]). The first and the last
    /// point stay as they are, and the heights above the bed do not move.
    ///
    /// An object without a profile, or with fewer than three points, changes
    /// nothing. Returns whether the object changed.
    pub fn smooth_layer_profile(
        &mut self,
        index: usize,
        settings: &Settings,
    ) -> Result<bool, Diagnostic> {
        let Some(item) = self.items.get(index) else {
            return Ok(false);
        };
        let Some(mut profile) = item.layer_profile.clone() else {
            return Ok(false);
        };
        if profile.points.len() < 3 {
            return Ok(false);
        }
        let (thinnest, thickest) = height_limits(settings);
        // The heights before smoothing, so that a point does not take the
        // smoothed height of its left neighbour.
        let heights: Vec<f64> = profile.points.iter().map(|&(_, height)| height).collect();
        // `windows` has no pair around the first and the last point, so the
        // ends stay as they are.
        for (point, near) in profile.points.iter_mut().skip(1).zip(heights.windows(3)) {
            let smoothed = 0.25 * near[0] + 0.5 * near[1] + 0.25 * near[2];
            point.1 = smoothed.clamp(thinnest, thickest);
        }
        self.set_layer_profile(index, Some(profile), settings)
    }

    /// Removes point `point` of the layer profile of object `index`; a profile
    /// without points left is dropped to none. Returns whether the object
    /// changed.
    pub fn remove_layer_point(&mut self, index: usize, point: usize) -> bool {
        let Some(item) = self.items.get(index) else {
            return false;
        };
        let Some(mut profile) = item.layer_profile.clone() else {
            return false;
        };
        if point >= profile.points.len() {
            return false;
        }
        profile.points.remove(point);
        // Removing a point cannot break a rule, so there is nothing to check.
        let profile = (!profile.is_empty()).then_some(profile);
        self.replace_layer_profile(index, profile)
    }

    /// Drops the whole layer profile of object `index`. Returns whether the
    /// object had one.
    pub fn reset_layer_profile(&mut self, index: usize) -> bool {
        self.replace_layer_profile(index, None)
    }

    /// Puts `profile` on object `index` without checking it, which the callers
    /// have done already, and counts the change like any other object setting
    /// (see [`Plate::set_layer_profile`]). Returns whether the object changed.
    fn replace_layer_profile(&mut self, index: usize, profile: Option<LayerProfile>) -> bool {
        let Some(item) = self.items.get_mut(index) else {
            return false;
        };
        if item.layer_profile == profile {
            return false;
        }
        item.layer_profile = profile;
        self.serial += 1;
        true
    }
}

/// Whether two heights above the bed belong to the same point of a profile,
/// in millimetres.
fn same_point(a: f64, b: f64) -> bool {
    (a - b).abs() <= SAME_Z
}

/// The layer heights a point of a profile is kept between, in millimetres:
/// the limits of `settings` where they set one, and [`LOWEST_HEIGHT`] below
/// and no limit above where they do not. A plot of the profile uses the same
/// limits.
pub fn height_limits(settings: &Settings) -> (f64, f64) {
    let minimum = settings.min_layer_height;
    let thinnest = if minimum.is_finite() && minimum > 0.0 {
        minimum
    } else {
        LOWEST_HEIGHT
    };
    let maximum = settings.max_layer_height;
    let thickest = if maximum.is_finite() && maximum > 0.0 {
        // Keeps `f64::clamp` happy where the settings contradict themselves;
        // the check then names the height.
        maximum.max(thinnest)
    } else {
        f64::INFINITY
    };
    (thinnest, thickest)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use crate::plate::{History, Model};
    use slicer_core::Mesh;

    /// A plate with one cube on it, ready to carry a profile.
    fn plate_with_cube() -> (Plate, Settings) {
        let settings = Settings::default();
        let mut plate = Plate::default();
        let model = Model::from_mesh("cube", Mesh::cuboid(10.0, 10.0, 10.0)).unwrap();
        plate.add(model, &settings);
        (plate, settings)
    }

    /// The points of object `index`, or an empty list without a profile.
    fn points(plate: &Plate, index: usize) -> Vec<(f64, f64)> {
        plate.items[index]
            .layer_profile
            .as_ref()
            .map(|profile| profile.points.clone())
            .unwrap_or_default()
    }

    #[test]
    fn adding_points_keeps_them_rising_and_replaces_at_the_same_height() {
        let (mut plate, settings) = plate_with_cube();
        let serial = plate.serial;
        assert!(plate.add_layer_point(0, 5.0, 0.2, &settings).unwrap());
        assert!(plate.serial > serial);
        assert!(plate.add_layer_point(0, 1.0, 0.1, &settings).unwrap());
        assert!(plate.add_layer_point(0, 9.0, 0.3, &settings).unwrap());
        assert_eq!(points(&plate, 0), [(1.0, 0.1), (5.0, 0.2), (9.0, 0.3)]);

        // A point at the same height replaces the layer height there.
        assert!(plate.add_layer_point(0, 5.0, 0.15, &settings).unwrap());
        assert_eq!(points(&plate, 0), [(1.0, 0.1), (5.0, 0.15), (9.0, 0.3)]);

        // The same point again changes nothing and counts as no change.
        let serial = plate.serial;
        assert!(!plate.add_layer_point(0, 5.0, 0.15, &settings).unwrap());
        assert_eq!(plate.serial, serial);

        // An object that does not exist has no profile to change.
        assert!(!plate.add_layer_point(3, 5.0, 0.2, &settings).unwrap());
    }

    #[test]
    fn points_the_engine_refuses_change_nothing() {
        let (mut plate, settings) = plate_with_cube();
        let serial = plate.serial;
        let error = plate.add_layer_point(0, -1.0, 0.2, &settings).unwrap_err();
        assert_eq!(error.code, "ui.invalid_layer_profile");
        assert!(error.message.starts_with("cube: "), "{}", error.message);
        let thick = settings.max_layer_height + 0.1;
        assert!(plate.add_layer_point(0, 2.0, thick, &settings).is_err());
        assert!(plate.add_layer_point(0, 2.0, f64::NAN, &settings).is_err());
        assert!(points(&plate, 0).is_empty());
        assert!(plate.items[0].layer_profile.is_none());
        assert_eq!(plate.serial, serial);

        // More points than the engine takes are refused as well.
        for i in 0..slicer_fdm::MAX_PROFILE_POINTS {
            plate.add_layer_point(0, i as f64, 0.2, &settings).unwrap();
        }
        assert_eq!(points(&plate, 0).len(), slicer_fdm::MAX_PROFILE_POINTS);
        let error = plate
            .add_layer_point(0, 1000.0, 0.2, &settings)
            .unwrap_err();
        assert_eq!(error.code, "ui.invalid_layer_profile");
        assert!(error.message.contains("at most"), "{}", error.message);
        // Replacing the height of a point there is still taken.
        assert!(plate.add_layer_point(0, 5.0, 0.25, &settings).unwrap());
        assert_eq!(points(&plate, 0)[5], (5.0, 0.25));
    }

    #[test]
    fn moving_a_point_stays_between_its_neighbours_and_the_limits() {
        let (mut plate, settings) = plate_with_cube();
        for (z, height) in [(2.0, 0.2), (5.0, 0.2), (8.0, 0.2)] {
            plate.add_layer_point(0, z, height, &settings).unwrap();
        }

        // Layer heights outside the limits come back into them.
        let height = settings.max_layer_height + 1.0;
        assert!(
            plate
                .move_layer_point(0, 1, 5.0, height, &settings)
                .unwrap()
        );
        assert_eq!(points(&plate, 0)[1], (5.0, settings.max_layer_height));
        assert!(plate.move_layer_point(0, 1, 5.0, 0.0, &settings).unwrap());
        assert_eq!(points(&plate, 0)[1], (5.0, settings.min_layer_height));

        // A point does not overtake its neighbours, nor goes below the bed.
        assert!(plate.move_layer_point(0, 1, 100.0, 0.2, &settings).unwrap());
        assert_eq!(points(&plate, 0)[1].0, 8.0 - NEIGHBOUR_GAP);
        assert!(
            plate
                .move_layer_point(0, 1, -100.0, 0.2, &settings)
                .unwrap()
        );
        assert_eq!(points(&plate, 0)[1].0, 2.0 + NEIGHBOUR_GAP);
        assert!(
            plate
                .move_layer_point(0, 0, -100.0, 0.2, &settings)
                .unwrap()
        );
        assert_eq!(points(&plate, 0)[0].0, 0.0);

        // The last point has nothing above it to stop it.
        assert!(plate.move_layer_point(0, 2, 42.0, 0.2, &settings).unwrap());
        assert_eq!(points(&plate, 0)[2].0, 42.0);

        // A point that is already there changes nothing, and neither does one
        // that does not exist.
        let serial = plate.serial;
        assert!(!plate.move_layer_point(0, 2, 42.0, 0.2, &settings).unwrap());
        assert!(!plate.move_layer_point(0, 3, 50.0, 0.2, &settings).unwrap());
        assert_eq!(plate.serial, serial);
    }

    #[test]
    fn removing_the_last_point_leaves_no_profile() {
        let (mut plate, settings) = plate_with_cube();
        plate.add_layer_point(0, 2.0, 0.2, &settings).unwrap();
        plate.add_layer_point(0, 6.0, 0.2, &settings).unwrap();

        let serial = plate.serial;
        assert!(plate.remove_layer_point(0, 0));
        assert!(plate.serial > serial);
        assert_eq!(points(&plate, 0), [(6.0, 0.2)]);
        // The last point takes the profile with it.
        assert!(plate.remove_layer_point(0, 0));
        assert!(plate.items[0].layer_profile.is_none());
        // Nothing left to remove.
        assert!(!plate.remove_layer_point(0, 0));
        assert!(!plate.remove_layer_point(1, 0));

        // Resetting drops a profile of any length.
        plate.add_layer_point(0, 3.0, 0.25, &settings).unwrap();
        assert!(plate.reset_layer_profile(0));
        assert!(plate.items[0].layer_profile.is_none());
        assert!(!plate.reset_layer_profile(0));
    }

    #[test]
    fn a_profile_change_is_one_step_that_can_be_undone() {
        let (mut plate, settings) = plate_with_cube();
        let mut history = History::default();
        history.settle(&plate);

        plate.add_layer_point(0, 4.0, 0.25, &settings).unwrap();
        history.settle(&plate);
        assert!(history.can_undo());
        plate.move_layer_point(0, 0, 4.0, 0.15, &settings).unwrap();
        history.settle(&plate);

        history.undo(&mut plate);
        assert_eq!(points(&plate, 0), [(4.0, 0.25)]);
        history.undo(&mut plate);
        assert!(plate.items[0].layer_profile.is_none());
        history.redo(&mut plate);
        assert_eq!(points(&plate, 0), [(4.0, 0.25)]);
    }

    #[test]
    fn smoothing_evens_out_the_middle_points_and_keeps_the_ends() {
        let (mut plate, settings) = plate_with_cube();
        for (z, height) in [(1.0, 0.1), (5.0, 0.3), (9.0, 0.1)] {
            plate.add_layer_point(0, z, height, &settings).unwrap();
        }

        assert!(plate.smooth_layer_profile(0, &settings).unwrap());
        // A quarter of each neighbour and half of the point itself; the
        // mean of floats is only right to within rounding.
        let smoothed = points(&plate, 0);
        assert_eq!(smoothed.len(), 3);
        assert_eq!(smoothed[0], (1.0, 0.1));
        assert_eq!(smoothed[2], (9.0, 0.1));
        assert_eq!(smoothed[1].0, 5.0);
        assert!((smoothed[1].1 - 0.2).abs() < 1e-12);

        // A profile that is already even changes nothing.
        let (mut even, settings) = plate_with_cube();
        for (z, height) in [(1.0, 0.2), (5.0, 0.2), (9.0, 0.2)] {
            even.add_layer_point(0, z, height, &settings).unwrap();
        }
        let serial = even.serial;
        assert!(!even.smooth_layer_profile(0, &settings).unwrap());
        assert_eq!(even.serial, serial);

        // No profile, and a profile of fewer than three points, change
        // nothing.
        let (mut bare, settings) = plate_with_cube();
        assert!(!bare.smooth_layer_profile(0, &settings).unwrap());
        assert!(bare.items[0].layer_profile.is_none());
        for (z, height) in [(1.0, 0.1), (9.0, 0.3)] {
            bare.add_layer_point(0, z, height, &settings).unwrap();
        }
        let serial = bare.serial;
        assert!(!bare.smooth_layer_profile(0, &settings).unwrap());
        assert_eq!(bare.serial, serial);
        assert_eq!(points(&bare, 0), [(1.0, 0.1), (9.0, 0.3)]);
        // An object that does not exist has no profile to smooth.
        assert!(!bare.smooth_layer_profile(4, &settings).unwrap());
    }

    #[test]
    fn a_smoothed_height_stays_within_the_limits_of_the_settings() {
        let (mut plate, settings) = plate_with_cube();
        // The middle point lies above what the settings allow; a quarter of
        // each neighbour and half of it would be above the maximum as well.
        plate.items[0].layer_profile = Some(LayerProfile {
            points: vec![(1.0, 0.3), (5.0, 0.5), (9.0, 0.3)],
        });
        assert!(plate.smooth_layer_profile(0, &settings).unwrap());
        assert_eq!(points(&plate, 0)[1], (5.0, settings.max_layer_height));
        // Below the minimum it comes back into them from below.
        plate.items[0].layer_profile = Some(LayerProfile {
            points: vec![(1.0, 0.1), (5.0, 0.001), (9.0, 0.1)],
        });
        assert!(plate.smooth_layer_profile(0, &settings).unwrap());
        assert_eq!(points(&plate, 0)[1], (5.0, settings.min_layer_height));
    }

    #[test]
    fn smoothing_is_one_step_that_can_be_undone() {
        let (mut plate, settings) = plate_with_cube();
        let mut history = History::default();
        history.settle(&plate);
        for (z, height) in [(1.0, 0.1), (5.0, 0.3), (9.0, 0.1)] {
            plate.add_layer_point(0, z, height, &settings).unwrap();
        }
        history.settle(&plate);

        assert!(plate.smooth_layer_profile(0, &settings).unwrap());
        history.settle(&plate);
        assert!((points(&plate, 0)[1].1 - 0.2).abs() < 1e-12);
        // One undo takes back the smoothing and nothing of the points before.
        history.undo(&mut plate);
        assert_eq!(points(&plate, 0), [(1.0, 0.1), (5.0, 0.3), (9.0, 0.1)]);
        history.redo(&mut plate);
        assert!((points(&plate, 0)[1].1 - 0.2).abs() < 1e-12);
    }

    #[test]
    fn an_empty_profile_is_kept_as_none() {
        let (mut plate, settings) = plate_with_cube();
        let empty = LayerProfile::default();
        assert!(!plate.set_layer_profile(0, Some(empty), &settings).unwrap());
        assert!(plate.items[0].layer_profile.is_none());
        // A profile the settings refuse names the object.
        let bad = LayerProfile {
            points: vec![(1.0, 0.2), (0.5, 0.2)],
        };
        let error = plate
            .set_layer_profile(0, Some(bad), &settings)
            .unwrap_err();
        assert_eq!(error.code, "ui.invalid_layer_profile");
        assert!(error.message.starts_with("cube: "), "{}", error.message);
    }
}
