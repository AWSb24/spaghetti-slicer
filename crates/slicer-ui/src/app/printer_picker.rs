//! The window that lists every printer preset shipped with the program,
//! with a search field over their names.

use eframe::egui::{self, RichText};
use slicer_ui::i18n::tr;
use slicer_ui::profiles::preset_path;

use crate::theme;

/// Height of one row of the list, in points.
const ROW_HEIGHT: f32 = 20.0;

impl super::App {
    /// The list of all printer presets, while it is open. Choosing one
    /// loads its settings file and closes the window.
    pub(super) fn printer_picker(&mut self, ctx: &egui::Context) {
        let Some(mut search) = self.printer_search.take() else {
            return;
        };
        let mut open = true;
        let mut chosen: Option<&'static str> = None;
        egui::Window::new(tr("All printers"))
            .id(egui::Id::unique("printer_picker"))
            .open(&mut open)
            .collapsible(false)
            .default_size([320.0, 420.0])
            .show(ctx, |ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut search)
                        .hint_text(tr("Search"))
                        .desired_width(f32::INFINITY),
                );
                let found: Vec<&'static str> = slicer_printers::search(&search).collect();
                ui.label(
                    RichText::new(format!("{}: {}", tr("Printers"), found.len()))
                        .small()
                        .color(theme::TEXT_WEAK),
                );
                ui.separator();
                egui::ScrollArea::vertical()
                    .id_salt("printer_picker_list")
                    .auto_shrink([false, false])
                    .show_rows(ui, ROW_HEIGHT, found.len(), |ui, rows| {
                        for name in &found[rows] {
                            if ui.selectable_label(false, *name).clicked() {
                                chosen = Some(name);
                            }
                        }
                    });
                if found.is_empty() {
                    ui.weak(tr("No printer matches the search."));
                }
            });
        if let Some(name) = chosen {
            self.read_settings_files(&[preset_path(name)]);
            open = false;
        }
        // The search text is kept while the window stays open.
        self.printer_search = open.then_some(search);
    }
}
