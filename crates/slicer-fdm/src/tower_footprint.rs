//! The outline of the prime tower for the plate view.

use slicer_profiles::{Settings, TowerWall};

use crate::tower_wall::{RibWall, cone_outline, rib_outline, turned};

/// The outline of the prime tower where it is widest, at its foot: the
/// contours in bed coordinates around (`prime_tower_x`, `prime_tower_y`),
/// turned by `prime_tower_rotation_angle`. `height` is the height of the
/// tower in mm, which its ribs and cone depend on. A plain tower is its
/// square; no width gives no outline.
pub fn tower_footprint(settings: &Settings, height: f64) -> Vec<Vec<[f64; 2]>> {
    let side = settings.prime_tower_width;
    if side <= 0.0 {
        return Vec::new();
    }
    let center = [settings.prime_tower_x, settings.prime_tower_y];
    let shapes: slicer_core::Shapes = match settings.prime_tower_wall {
        TowerWall::Rectangle => {
            let h = side / 2.0;
            let [cx, cy] = center;
            vec![vec![vec![
                [cx - h, cy - h],
                [cx + h, cy - h],
                [cx + h, cy + h],
                [cx - h, cy + h],
            ]]]
        }
        TowerWall::Cone => cone_outline(center, side, 0.0, height, settings.prime_tower_cone_angle),
        _ => rib_outline(
            center,
            side,
            0.0,
            height,
            &RibWall {
                rib_width: settings.prime_tower_rib_width,
                extra_rib_length: settings.prime_tower_extra_rib_length,
                fillet: settings.prime_tower_fillet_wall,
            },
        ),
    };
    shapes
        .into_iter()
        .flatten()
        .map(|contour| {
            contour
                .into_iter()
                .map(|point| turned(point, center, settings.prime_tower_rotation_angle))
                .collect()
        })
        .collect()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::field_reassign_with_default)]

    use super::*;

    #[test]
    fn plain_tower_is_a_square() {
        let mut settings = Settings::default();
        settings.prime_tower_x = 100.0;
        settings.prime_tower_y = 50.0;
        settings.prime_tower_width = 20.0;
        settings.prime_tower_wall = TowerWall::Rectangle;
        settings.prime_tower_rotation_angle = 0.0;

        let footprint = tower_footprint(&settings, 100.0);
        assert_eq!(footprint.len(), 1);
        assert_eq!(footprint[0].len(), 4);
        for point in &footprint[0] {
            assert!((point[0] - 100.0).abs() <= 10.0 + 1e-9);
            assert!((point[1] - 50.0).abs() <= 10.0 + 1e-9);
        }

        settings.prime_tower_rotation_angle = 45.0;
        let footprint = tower_footprint(&settings, 100.0);
        assert_eq!(footprint.len(), 1);
        let largest = footprint[0]
            .iter()
            .map(|point| (point[0] - 100.0).abs())
            .fold(0.0_f64, f64::max);
        assert!((largest - 10.0 * 2.0_f64.sqrt()).abs() < 1e-9);
    }

    #[test]
    fn rib_wall_sticks_out_and_no_width_is_empty() {
        let mut settings = Settings::default();
        settings.prime_tower_x = 100.0;
        settings.prime_tower_y = 50.0;
        settings.prime_tower_width = 20.0;
        settings.prime_tower_wall = TowerWall::Rib;
        settings.prime_tower_extra_rib_length = 10.0;
        settings.prime_tower_fillet_wall = false;
        settings.prime_tower_rotation_angle = 0.0;

        let footprint = tower_footprint(&settings, 100.0);
        assert!(!footprint.is_empty());
        let sticks_out = footprint.iter().flatten().any(|point| {
            (point[0] - 100.0).abs() > 10.0 + 1e-6 || (point[1] - 50.0).abs() > 10.0 + 1e-6
        });
        assert!(sticks_out);

        settings.prime_tower_width = 0.0;
        assert!(tower_footprint(&settings, 100.0).is_empty());
    }
}
