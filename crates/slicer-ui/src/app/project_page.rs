//! The Project tab: what the project says about itself (title, designer,
//! licence and notes, saved in the project file) and what is on its plates.

use slicer_ui::i18n::tr;
use std::path::Path;

use eframe::egui::{self, RichText};

use crate::theme;
use slicer_ui::plate::Plate;
use slicer_ui::project::ProjectInfo;

/// Draws the tab. `path` is the project file, if it was saved or opened.
pub fn show(ui: &mut egui::Ui, info: &mut ProjectInfo, path: Option<&Path>, plates: &[&Plate]) {
    egui::ScrollArea::vertical().show(ui, |ui| {
        ui.add_space(18.0);
        ui.horizontal(|ui| {
            ui.add_space(18.0);
            ui.vertical(|ui| {
                ui.set_max_width(620.0);
                ui.heading(tr("Project"));
                let file = path.map_or_else(
                    || tr("Not saved yet").to_owned(),
                    |path| path.display().to_string(),
                );
                ui.label(RichText::new(file).color(theme::TEXT_WEAK));
                ui.add_space(12.0);
                egui::Grid::new("project_info")
                    .num_columns(2)
                    .spacing([12.0, 8.0])
                    .show(ui, |ui| {
                        for (label, value, hint) in [
                            ("Title", &mut info.title, "Name of the project"),
                            ("Designer", &mut info.designer, "Who made the models"),
                            ("Licence", &mut info.license, "For example CC BY 4.0"),
                        ] {
                            ui.label(tr(label));
                            ui.add(
                                egui::TextEdit::singleline(value)
                                    .hint_text(tr(hint))
                                    .desired_width(470.0),
                            );
                            ui.end_row();
                        }
                        ui.label(tr("Notes"));
                        ui.add(
                            egui::TextEdit::multiline(&mut info.description)
                                .hint_text(tr("How to print it, or how the parts go together"))
                                .desired_rows(6)
                                .desired_width(470.0),
                        );
                        ui.end_row();
                    });
                ui.add_space(6.0);
                ui.label(
                    RichText::new(tr("Saved with the project. Other programs that read 3MF see them as its title, designer, description and licence."),
                    )
                    .small()
                    .color(theme::TEXT_WEAK),
                );
                ui.add_space(18.0);
                ui.label(RichText::new(tr("Plates")).strong());
                ui.add_space(4.0);
                for (number, plate) in plates.iter().enumerate() {
                    let names: Vec<&str> = plate
                        .items
                        .iter()
                        .map(|item| item.model.name.as_str())
                        .collect();
                    let content = if names.is_empty() {
                        tr("empty").to_owned()
                    } else {
                        format!("{} {}: {}", names.len(), tr("model(s)"), names.join(", "))
                    };
                    ui.label(format!("{} {}: {content}", tr("Plate"), number + 1));
                }
            });
        });
    });
}
