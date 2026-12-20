//! The floating panel of the paint tool.

use eframe::egui::{self, Color32, Rect, Sense, Vec2};
use slicer_core::SeamPaint;
use slicer_ui::filaments;
use slicer_ui::i18n::tr;
use slicer_ui::paint::{Brush, Tool, colour_locked};

/// What the paint tool writes and how wide its brush is.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct PaintState {
    pub brush: Brush,
    /// In millimetres on the bed.
    pub radius: f64,
    /// How the stroke picks its triangles.
    pub tool: Tool,
    /// For the fill tool: the largest angle in degrees between neighbouring triangles it crosses; 180 has no limit.
    pub fill_angle: f64,
    /// For the fill tool: only cross triangles that have the state of the first one.
    pub fill_same: bool,
    /// For the height tool: how thick the band is, in mm.
    pub band: f64,
    /// For the gap filler: the largest area in mm² of a patch it repaints.
    pub gap_area: f64,
}

impl Default for PaintState {
    fn default() -> Self {
        Self {
            brush: Brush::Support(SeamPaint::Enforce),
            radius: 2.0,
            tool: Tool::Brush,
            fill_angle: 30.0,
            fill_same: false,
            band: 2.0,
            gap_area: 2.0,
        }
    }
}

impl super::App {
    /// The filament colours, for showing painted colours.
    pub(super) fn filament_colours(&self) -> Vec<[u8; 3]> {
        let settings = self.current.as_ref().unwrap_or(&self.base);
        (0..filaments::count(settings))
            .map(|slot| filaments::slot_colour(settings, slot))
            .collect()
    }

    /// The settings of the paint tool, floating at the left of the plate.
    pub(super) fn paint_panel(&mut self, ctx: &egui::Context, canvas: Rect) {
        let Some(mut state) = self.paint else {
            return;
        };
        let colours = self.filament_colours();
        let several = colours.len() > 1;
        // The filament may be gone since the brush was chosen.
        if let Brush::Colour(slot) = state.brush
            && (!several || slot as usize >= colours.len())
        {
            state.brush = Brush::Support(SeamPaint::Enforce);
        }
        let locked = self
            .plate
            .selected
            .and_then(|index| self.plate.items.get(index))
            .is_some_and(colour_locked);

        egui::Area::new(egui::Id::unique("paint_panel"))
            .fixed_pos(canvas.left_top() + Vec2::new(12.0, 60.0))
            .show(ctx, |ui| {
                egui::Frame::popup(ui.style()).show(ui, |ui| {
                    ui.set_width(220.0);
                    ui.strong(tr("Paint"));
                    ui.horizontal(|ui| {
                        let support = matches!(state.brush, Brush::Support(_));
                        if ui.selectable_label(support, tr("Support")).clicked() && !support {
                            state.brush = Brush::Support(SeamPaint::Enforce);
                        }
                        let seam = matches!(state.brush, Brush::Seam(_));
                        if ui.selectable_label(seam, tr("Seam")).clicked() && !seam {
                            state.brush = Brush::Seam(SeamPaint::Enforce);
                        }
                        let colour = matches!(state.brush, Brush::Colour(_));
                        if several
                            && ui.selectable_label(colour, tr("Colour")).clicked()
                            && !colour
                        {
                            state.brush = Brush::Colour(1);
                        }
                    });
                    match state.brush {
                        Brush::Seam(chosen) | Brush::Support(chosen) => {
                            ui.horizontal(|ui| {
                                for (label, value) in [
                                    ("Enforce", SeamPaint::Enforce),
                                    ("Block", SeamPaint::Block),
                                    ("Erase", SeamPaint::None),
                                ] {
                                    if ui.selectable_label(chosen == value, tr(label)).clicked() {
                                        state.brush = match state.brush {
                                            Brush::Seam(_) => Brush::Seam(value),
                                            _ => Brush::Support(value),
                                        };
                                    }
                                }
                            });
                        }
                        Brush::Colour(chosen) => {
                            for (slot, &[r, g, b]) in (0u32..).zip(&colours) {
                                ui.horizontal(|ui| {
                                    let (rect, _) =
                                        ui.allocate_exact_size(Vec2::splat(14.0), Sense::hover());
                                    ui.painter()
                                        .rect_filled(rect, 2.0, Color32::from_rgb(r, g, b));
                                    let label = format!("{} {}", tr("Filament"), slot + 1);
                                    if ui.selectable_label(chosen == slot, label).clicked() {
                                        state.brush = Brush::Colour(slot);
                                    }
                                });
                            }
                            if locked {
                                ui.colored_label(
                                    ui.visuals().warn_fg_color,
                                    tr("This object has a filament set; painted colours do not apply to it."),
                                );
                            }
                        }
                    }
                    ui.horizontal(|ui| {
                        if ui.selectable_label(state.tool == Tool::Brush, tr("Brush")).clicked() {
                            state.tool = Tool::Brush;
                        }
                        if ui.selectable_label(state.tool == Tool::Circle, tr("Circle")).clicked() {
                            state.tool = Tool::Circle;
                        }
                        if ui.selectable_label(state.tool == Tool::Fill, tr("Fill")).clicked() {
                            state.tool = Tool::Fill;
                        }
                        if ui
                            .selectable_label(state.tool == Tool::GapFill, tr("Gap filler"))
                            .clicked()
                        {
                            state.tool = Tool::GapFill;
                        }
                        if ui
                            .selectable_label(state.tool == Tool::Height, tr("Height range"))
                            .clicked()
                        {
                            state.tool = Tool::Height;
                        }
                    });
                    match state.tool {
                        Tool::Brush | Tool::Circle => {
                            ui.add(
                                egui::Slider::new(&mut state.radius, 0.0..=20.0)
                                    .text(tr("Brush radius (mm)")),
                            );
                        }
                        Tool::Fill => {
                            ui.add(
                                egui::Slider::new(&mut state.fill_angle, 1.0..=180.0)
                                    .text(tr("Angle limit (°)")),
                            );
                            ui.checkbox(&mut state.fill_same, tr("Only through the same state"));
                        }
                        Tool::GapFill => {
                            ui.add(
                                egui::Slider::new(&mut state.gap_area, 0.0..=5.0)
                                    .step_by(0.2)
                                    .text(tr("Gap area"))
                                    .suffix(" mm²"),
                            );
                        }
                        Tool::Height => {
                            ui.add(
                                egui::Slider::new(&mut state.band, 0.2..=50.0)
                                    .text(tr("Band height (mm)")),
                            );
                        }
                    }
                    ui.weak(match state.tool {
                        Tool::Brush => tr("Drag on a model to paint. Press Esc to stop."),
                        Tool::Circle => {
                            tr("Drag on a model to paint the surface within the radius. Press Esc to stop.")
                        }
                        Tool::Fill => {
                            tr("Click on a model to fill the surface around the click. Press Esc to stop.")
                        }
                        Tool::GapFill => tr("Click a small patch to paint it over."),
                        Tool::Height => {
                            tr("Click on a model to paint a band at that height. Press Esc to stop.")
                        }
                    });
                });
            });
        self.paint = Some(state);
    }
}
