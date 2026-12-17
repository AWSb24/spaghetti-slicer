//! Home tab (start page) of the application.
//!
//! Shows a navigation column on the left and, on the right, two large action
//! cards followed by a grid of recently opened projects.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use eframe::egui::{
    self, Align2, CursorIcon, FontId, Pos2, Rect, RichText, Sense, Stroke, StrokeKind, Vec2,
};
use slicer_ui::i18n::tr;

use super::project_picture::RecentEntry;
use crate::icons::{self, Icon};
use crate::theme;

/// Width of the left navigation column.
const NAV_WIDTH: f32 = 220.0;
/// Height of a single navigation row.
const NAV_ROW_HEIGHT: f32 = 46.0;
/// Width of the two action cards.
const CARD_WIDTH: f32 = 276.0;
/// Height of the two action cards.
const CARD_HEIGHT: f32 = 100.0;
/// Edge length of the square picture of a recent tile.
const TILE: f32 = 184.0;
/// Gap between tiles and between tile rows.
const GAP: f32 = 16.0;

/// An action the user triggered on the home page.
pub enum HomeAction {
    /// Start a new project.
    New,
    /// Open an existing project from disk.
    Open,
    /// Open the given recently used project.
    Recent(PathBuf),
    /// Remove the given path from the recent list.
    Forget(PathBuf),
    /// Remove all entries from the recent list.
    ClearAll,
}

/// Draws the home page and returns the action the user triggered, if any.
///
/// `recent` is ordered newest first. A path without an entry in `entries` has
/// not been read yet: it is shown with a placeholder, no date, and is treated
/// as existing.
pub fn show(
    ui: &mut egui::Ui,
    recent: &[PathBuf],
    entries: &BTreeMap<PathBuf, RecentEntry>,
) -> Option<HomeAction> {
    let mut action: Option<HomeAction> = None;

    egui::Panel::left("home_nav")
        .resizable(false)
        .exact_size(NAV_WIDTH)
        .frame(egui::Frame::new().fill(theme::PANEL))
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;

            let _ = nav_row(ui, tr("Recent"), true, false);
            ui.separator();

            let links: [(&str, &str); 5] = [
                ("MakerWorld", "https://makerworld.com"),
                ("Printables", "https://www.printables.com"),
                ("Thingiverse", "https://www.thingiverse.com"),
                ("Cults3D", "https://cults3d.com"),
                (
                    tr("User manual"),
                    "https://github.com/AWSb24/spaghetti-slicer#readme",
                ),
            ];

            for (label, url) in links {
                if nav_row(ui, label, false, true).clicked() {
                    ui.ctx().open_url(egui::OpenUrl::new_tab(url));
                }
            }
        });

    egui::CentralPanel::default()
        .frame(egui::Frame::new().fill(theme::POPUP))
        .show(ui, |ui| {
            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    egui::Frame::new()
                        .inner_margin(egui::Margin {
                            left: 40,
                            right: 24,
                            top: 32,
                            bottom: 24,
                        })
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 16.0;

                                if card(
                                    ui,
                                    Icon::NewFile,
                                    tr("New project"),
                                    tr("Create new project"),
                                )
                                .clicked()
                                {
                                    action = Some(HomeAction::New);
                                }

                                if card(ui, Icon::OpenFile, tr("Open project"), "3mf").clicked() {
                                    action = Some(HomeAction::Open);
                                }
                            });

                            if cfg!(target_arch = "wasm32") {
                                ui.label(
                                    RichText::new(tr(
                                        "The browser cannot open a file again by itself.",
                                    ))
                                    .color(theme::TEXT_WEAK),
                                );
                            } else {
                                ui.add_space(46.0);

                                ui.horizontal(|ui| {
                                    ui.label(
                                        RichText::new(tr("Recently opened")).size(16.0).strong(),
                                    );
                                    ui.add_space(36.0);
                                    if !recent.is_empty()
                                        && ui
                                            .add(
                                                egui::Button::new(tr("Clear all"))
                                                    .corner_radius(12.0),
                                            )
                                            .clicked()
                                    {
                                        action = Some(HomeAction::ClearAll);
                                    }
                                });

                                ui.add_space(20.0);

                                if recent.is_empty() {
                                    ui.label(
                                        RichText::new(tr("Projects you open or save appear here."))
                                            .color(theme::TEXT_WEAK),
                                    );
                                } else {
                                    let columns = (((ui.available_width() + GAP) / (TILE + GAP))
                                        .floor()
                                        as usize)
                                        .max(1);

                                    for row in recent.chunks(columns) {
                                        ui.horizontal(|ui| {
                                            ui.spacing_mut().item_spacing.x = GAP;
                                            for path in row {
                                                if let Some(tile_action) =
                                                    tile(ui, path, entries.get(path))
                                                {
                                                    action = Some(tile_action);
                                                }
                                            }
                                        });
                                        ui.add_space(GAP);
                                    }
                                }
                            }
                        });
                });
        });

    action
}

/// Draws one navigation row and returns its click response.
fn nav_row(ui: &mut egui::Ui, label: &str, selected: bool, external: bool) -> egui::Response {
    let (rect, response) =
        ui.allocate_exact_size(Vec2::new(NAV_WIDTH, NAV_ROW_HEIGHT), Sense::click());

    if ui.is_rect_visible(rect) {
        let painter = ui.painter();

        if selected {
            painter.rect_filled(rect, 0.0, theme::HEADER);
        } else if response.hovered() {
            painter.rect_filled(rect, 0.0, theme::WIDGET_HOVER);
        }

        painter.text(
            Pos2::new(rect.left() + 19.0, rect.center().y),
            Align2::LEFT_CENTER,
            label,
            FontId::proportional(14.0),
            theme::TEXT,
        );

        if external {
            let icon_rect = Rect::from_center_size(
                Pos2::new(rect.right() - 20.0, rect.center().y),
                Vec2::splat(12.0),
            );
            icons::paint(painter, icon_rect, Icon::External, theme::TEXT);
        } else if selected {
            let tip = Pos2::new(rect.right() - 17.0, rect.center().y);
            let stroke = Stroke::new(1.2, theme::TEXT);
            painter.line_segment([tip + Vec2::new(-4.0, -4.0), tip], stroke);
            painter.line_segment([tip + Vec2::new(-4.0, 4.0), tip], stroke);
        }
    }

    response.on_hover_cursor(CursorIcon::PointingHand)
}

/// Draws one large action card and returns its click response.
fn card(ui: &mut egui::Ui, icon: Icon, title: &str, subtitle: &str) -> egui::Response {
    let (rect, response) =
        ui.allocate_exact_size(Vec2::new(CARD_WIDTH, CARD_HEIGHT), Sense::click());

    if ui.is_rect_visible(rect) {
        let painter = ui.painter();

        if response.hovered() {
            painter.rect_filled(rect, 4.0, theme::WIDGET_HOVER);
        }

        painter.rect_stroke(rect, 4.0, Stroke::new(1.0, theme::LINE), StrokeKind::Inside);

        let icon_rect = Rect::from_min_size(
            Pos2::new(rect.left() + 27.0, rect.center().y - 24.0),
            Vec2::splat(48.0),
        );
        icons::paint(painter, icon_rect, icon, theme::ACCENT);

        let text_x = rect.left() + 94.0;
        painter.text(
            Pos2::new(text_x, rect.center().y - 10.0),
            Align2::LEFT_CENTER,
            title,
            FontId::proportional(16.0),
            theme::TEXT,
        );
        painter.text(
            Pos2::new(text_x, rect.center().y + 10.0),
            Align2::LEFT_CENTER,
            subtitle,
            FontId::proportional(14.0),
            theme::TEXT_WEAK,
        );
    }

    response.on_hover_cursor(CursorIcon::PointingHand)
}

/// Draws one recent-project tile and returns the action it triggered, if any.
fn tile(ui: &mut egui::Ui, path: &Path, entry: Option<&RecentEntry>) -> Option<HomeAction> {
    let (rect, response) = ui.allocate_exact_size(Vec2::new(TILE, TILE + 46.0), Sense::click());

    let exists = entry.is_none_or(|entry| entry.exists);
    let mut action: Option<HomeAction> = None;

    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        let square = Rect::from_min_size(rect.min, Vec2::splat(TILE));

        painter.rect_filled(square, 8.0, theme::HEADER);

        match entry.and_then(|entry| entry.picture.as_ref()) {
            Some(texture) => {
                egui::Image::new(texture)
                    .corner_radius(8.0)
                    .paint_at(ui, square.shrink(1.0));
            }
            None => {
                let icon_rect = Rect::from_center_size(square.center(), Vec2::splat(64.0));
                icons::paint(ui.painter(), icon_rect, Icon::Project, theme::TEXT_WEAK);
            }
        }

        let border = if response.hovered() && exists {
            theme::ACCENT
        } else {
            theme::LINE
        };
        ui.painter()
            .rect_stroke(square, 8.0, Stroke::new(1.0, border), StrokeKind::Inside);

        let name = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.display().to_string());

        let mut job =
            egui::text::LayoutJob::simple_singleline(name, FontId::proportional(14.0), theme::TEXT);
        job.wrap = egui::text::TextWrapping::truncate_at_width(TILE);
        let galley = ui.painter().layout_job(job);
        ui.painter().galley(
            Pos2::new(rect.left(), square.bottom() + 8.0),
            galley,
            theme::TEXT,
        );

        let second_line = if !exists {
            tr("File is missing").to_owned()
        } else {
            entry
                .and_then(|entry| entry.date.clone())
                .unwrap_or_default()
        };
        if !second_line.is_empty() {
            ui.painter().text(
                Pos2::new(rect.left(), square.bottom() + 28.0),
                Align2::LEFT_TOP,
                second_line,
                FontId::proportional(14.0),
                theme::TEXT_WEAK,
            );
        }
    }

    let response = response.on_hover_text(path.display().to_string());
    let response = if exists {
        response.on_hover_cursor(CursorIcon::PointingHand)
    } else {
        response
    };

    response.context_menu(|ui| {
        if ui.button(tr("Remove from this list")).clicked() {
            action = Some(HomeAction::Forget(path.to_path_buf()));
            ui.close();
        }
    });

    if response.clicked() && exists {
        action = Some(HomeAction::Recent(path.to_path_buf()));
    }

    action
}
