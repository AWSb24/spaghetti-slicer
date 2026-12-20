//! The section of the side panel for the plate shown: its name and the
//! values only this plate prints with.

use eframe::egui::{self, RichText};
use slicer_profiles::Settings;
use slicer_ui::i18n::tr;

use crate::theme;

/// Keys that may be overridden per plate.
const PLATE_KEYS: [&str; 8] = [
    "prime_tower_x",
    "prime_tower_y",
    "prime_tower_width",
    "spiral_vase",
    "sequential_print",
    "extruder_clearance_radius",
    "gantry_height",
    "lid_height",
];

impl super::App {
    /// Draws the plate section: name, prime tower and vase mode overrides.
    pub(super) fn plate_panel(&mut self, ui: &mut egui::Ui, shown: &Settings) {
        ui.horizontal(|ui| {
            ui.label(tr("Name"));
            ui.add(egui::TextEdit::singleline(&mut self.plate.name).hint_text(tr("Plate name")));
        });

        if shown.extruder_count > 1 {
            // Prime tower position, only relevant with more than one extruder.
            let mut x = self
                .plate_number("prime_tower_x")
                .unwrap_or(shown.prime_tower_x);
            let mut y = self
                .plate_number("prime_tower_y")
                .unwrap_or(shown.prime_tower_y);

            ui.horizontal(|ui| {
                ui.label(tr("Prime tower"));
                let rx = ui.add(
                    egui::DragValue::new(&mut x)
                        .prefix("X ")
                        .suffix(" mm")
                        .speed(1.0)
                        .range(0.0..=shown.bed_size_x),
                );
                if rx.changed() {
                    self.plate
                        .settings
                        .insert("prime_tower_x".to_owned(), format!("{x}"));
                }
                let ry = ui.add(
                    egui::DragValue::new(&mut y)
                        .prefix("Y ")
                        .suffix(" mm")
                        .speed(1.0)
                        .range(0.0..=shown.bed_size_y),
                );
                if ry.changed() {
                    self.plate
                        .settings
                        .insert("prime_tower_y".to_owned(), format!("{y}"));
                }
            });

            let mut width = self
                .plate_number("prime_tower_width")
                .unwrap_or(shown.prime_tower_width);
            ui.horizontal(|ui| {
                ui.label(tr("Tower width"));
                let rw = ui.add(
                    egui::DragValue::new(&mut width)
                        .suffix(" mm")
                        .speed(1.0)
                        .range(0.0..=100.0),
                );
                if rw.changed() {
                    self.plate
                        .settings
                        .insert("prime_tower_width".to_owned(), format!("{width}"));
                }
            });
            if width <= 0.0 {
                ui.label(RichText::new(tr("No prime tower")).color(theme::TEXT_WEAK));
            }
        }

        // Vase mode override for this plate.
        let mut vase = self
            .plate
            .settings
            .get("spiral_vase")
            .map(|v| v == "true")
            .unwrap_or(shown.spiral_vase);
        if ui
            .checkbox(&mut vase, tr("Vase mode on this plate"))
            .changed()
        {
            self.plate
                .settings
                .insert("spiral_vase".to_owned(), vase.to_string());
        }

        let mut one_by_one = self
            .plate
            .settings
            .get("sequential_print")
            .map(|v| v == "true")
            .unwrap_or(shown.sequential_print);
        if ui
            .checkbox(&mut one_by_one, tr("Print object by object"))
            .changed()
        {
            self.plate
                .settings
                .insert("sequential_print".to_owned(), one_by_one.to_string());
        }

        if !self.plate.settings.is_empty() && ui.button(tr("Use the project's values")).clicked() {
            for key in PLATE_KEYS {
                self.plate.settings.remove(key);
            }
        }
    }

    /// Moves the prime tower `[x, y, width]` of this plate by `delta`
    /// millimetres, keeping it on the bed of the size `bed`.
    pub(super) fn move_tower(&mut self, tower: [f64; 3], bed: [f64; 2], delta: [f64; 2]) {
        let [x, y, width] = tower;
        let half = width / 2.0;
        let axes = [("prime_tower_x", x, bed[0]), ("prime_tower_y", y, bed[1])];
        for ((key, at, bed), by) in axes.into_iter().zip(delta) {
            let moved = (at + by).clamp(half, (bed - half).max(half));
            let moved = (moved * 1000.0).round() / 1000.0;
            self.plate
                .settings
                .insert(key.to_owned(), moved.to_string());
        }
    }

    /// Parses a numeric plate override, if present and valid.
    fn plate_number(&self, key: &str) -> Option<f64> {
        self.plate.settings.get(key).and_then(|v| v.parse().ok())
    }
}
