//! Home tab (start page) of the application.
//!
//! Shows the main entry points (new project, open project, add models), a list
//! of recently opened projects and a few links to online resources.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use eframe::egui::{self, RichText};
use slicer_ui::i18n::tr;

use crate::icons::{self, Icon};
use crate::theme;

/// Edge length of a project picture in the list, in points.
const PICTURE: f32 = 48.0;

/// An action the user can trigger from the home page.
pub enum HomeAction {
    /// Start a new, empty project.
    New,
    /// Open an existing project file.
    Open,
    /// Add model files to the current project.
    AddModels,
    /// Reopen a recently used project.
    Recent(PathBuf),
    /// Remove a path from the recent list.
    Forget(PathBuf),
}

/// Renders the home page and returns the action the user selected, if any.
pub fn show(
    ui: &mut egui::Ui,
    recent: &[PathBuf],
    pictures: &BTreeMap<PathBuf, Option<egui::TextureHandle>>,
) -> Option<HomeAction> {
    let mut action = None;

    egui::ScrollArea::vertical().show(ui, |ui| {
        ui.add_space(18.0);
        ui.horizontal(|ui| {
            ui.add_space(18.0);
            ui.vertical(|ui| {
                ui.set_max_width(720.0);

                ui.heading("Spaghetti Slicer");
                ui.add_space(12.0);

                ui.horizontal(|ui| {
                    let button_size = egui::vec2(160.0, 48.0);
                    if ui
                        .add(egui::Button::new(tr("New project")).min_size(button_size))
                        .clicked()
                    {
                        action = Some(HomeAction::New);
                    }
                    if ui
                        .add(egui::Button::new(tr("Open project…")).min_size(button_size))
                        .clicked()
                    {
                        action = Some(HomeAction::Open);
                    }
                    if ui
                        .add(egui::Button::new(tr("Add models…")).min_size(button_size))
                        .clicked()
                    {
                        action = Some(HomeAction::AddModels);
                    }
                });

                // The browser cannot reopen local files, so hide the recent list there.
                if !cfg!(target_arch = "wasm32") {
                    ui.add_space(18.0);
                    ui.label(RichText::new(tr("Recently opened")).size(16.0).strong());
                    ui.add_space(6.0);

                    if recent.is_empty() {
                        ui.label(
                            RichText::new(tr("Projects you open or save appear here."))
                                .color(theme::TEXT_WEAK),
                        );
                    } else {
                        for path in recent {
                            ui.horizontal(|ui| {
                                let name = file_name_of(path);
                                let exists = path.exists();
                                picture(ui, pictures.get(path).and_then(Option::as_ref));

                                let clicked = if exists {
                                    ui.add(egui::Button::new(name)).clicked()
                                } else {
                                    ui.add_enabled(false, egui::Button::new(name)).clicked()
                                };
                                if clicked {
                                    action = Some(HomeAction::Recent(path.clone()));
                                }

                                if let Some(parent) = path.parent() {
                                    ui.label(
                                        RichText::new(parent.display().to_string())
                                            .small()
                                            .color(theme::TEXT_WEAK),
                                    );
                                }

                                if !exists {
                                    ui.label(
                                        RichText::new(tr("File not found"))
                                            .small()
                                            .color(theme::TEXT_WEAK),
                                    );
                                }

                                if ui
                                    .small_button("✕")
                                    .on_hover_text(tr("Remove from this list"))
                                    .clicked()
                                {
                                    action = Some(HomeAction::Forget(path.clone()));
                                }
                            });
                        }
                    }
                }

                ui.add_space(18.0);
                ui.label(RichText::new(tr("Online")).size(16.0).strong());
                ui.add_space(6.0);

                ui.horizontal(|ui| {
                    if ui.button("MakerWorld").clicked() {
                        ui.ctx()
                            .open_url(egui::OpenUrl::new_tab("https://makerworld.com"));
                    }
                    if ui.button("Printables").clicked() {
                        ui.ctx()
                            .open_url(egui::OpenUrl::new_tab("https://www.printables.com"));
                    }
                    if ui.button(tr("User manual")).clicked() {
                        ui.ctx().open_url(egui::OpenUrl::new_tab(
                            "https://github.com/AWSb24/spaghetti-slicer#readme",
                        ));
                    }
                });

                ui.add_space(6.0);
                ui.label(
                    RichText::new(tr(
                        "Opens in your web browser. Downloaded 3MF files can be opened here.",
                    ))
                    .small()
                    .color(theme::TEXT_WEAK),
                );
            });
        });
    });

    action
}

/// Draws the picture of a project, or a page sign where it has none.
fn picture(ui: &mut egui::Ui, texture: Option<&egui::TextureHandle>) {
    let size = egui::Vec2::splat(PICTURE);
    match texture {
        Some(texture) => {
            ui.add(egui::Image::new(texture).fit_to_exact_size(size));
        }
        None => {
            let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
            ui.painter().rect_filled(rect, 4.0, theme::PANEL);
            icons::paint(
                ui.painter(),
                rect.shrink(12.0),
                Icon::Project,
                theme::TEXT_WEAK,
            );
        }
    }
}

/// Returns the display name of a path, falling back to the full path.
fn file_name_of(path: &Path) -> String {
    path.file_name().map_or_else(
        || path.display().to_string(),
        |name| name.to_string_lossy().into_owned(),
    )
}
