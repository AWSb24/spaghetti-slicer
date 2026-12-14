use eframe::egui::{self, Area, Frame, Rect, Vec2};
use slicer_core::Diagnostics;
use slicer_fdm::{Placement, PlannedLayer, plan_layers};
use slicer_profiles::Settings;
use slicer_ui::{i18n::tr, layer_view, plate::Placement as PlatePlacement};

/// The plan and what it was made from.
struct Cache {
    serial: u64,
    placements: Vec<PlatePlacement>,
    settings: Settings,
    plan: Result<Vec<PlannedLayer>, String>,
}

/// The layer-height panel, while it is open.
#[derive(Default)]
pub(super) struct LayerPanel {
    cache: Option<Cache>,
}

impl super::App {
    /// The layer heights of the plate, floating at the left of the plate.
    pub(super) fn layer_panel(&mut self, ctx: &egui::Context, canvas: Rect) {
        let Some(mut panel) = self.layers.take() else {
            return;
        };
        if let Ok(settings) = &self.current {
            let placements = self.plate.placements();
            let stale = panel.cache.as_ref().is_none_or(|cache| {
                cache.serial != self.plate.serial
                    || cache.placements != placements
                    || &cache.settings != settings
            });
            let pointer_down = ctx.input(|i| i.pointer.any_down());
            if stale && !pointer_down {
                let plan = if self.plate.items.is_empty() {
                    Ok(Vec::new())
                } else {
                    self.plate
                        .own_settings(settings)
                        .map_err(|d| d.message)
                        .and_then(|own| {
                            plan_layers(
                                &self.plate.meshes(),
                                own.borrowed(),
                                Placement::AsGiven,
                                settings,
                                &mut Diagnostics::new(),
                            )
                            .map_err(|e| e.to_string())
                        })
                };
                panel.cache = Some(Cache {
                    serial: self.plate.serial,
                    placements,
                    settings: settings.clone(),
                    plan,
                });
            }
        }
        let height = (canvas.height() - 60.0 - 3.0 * 20.0).clamp(0.0, 360.0);
        Area::new(egui::Id::unique("layer_panel"))
            .fixed_pos(canvas.left_top() + Vec2::new(12.0, 60.0))
            .show(ctx, |ui| {
                Frame::popup(ui.style()).show(ui, |ui| {
                    ui.set_width(220.0);
                    ui.strong(tr("Layer heights"));
                    match &self.current {
                        Err(d) => {
                            ui.colored_label(ui.visuals().error_fg_color, &d.message);
                        }
                        Ok(_) => match panel.cache.as_ref().map(|c| &c.plan) {
                            Some(Err(e)) => {
                                ui.colored_label(ui.visuals().error_fg_color, e);
                            }
                            Some(Ok(plan)) => {
                                layer_view::show(ui, plan, Vec2::new(220.0, height));
                            }
                            None => {}
                        },
                    }
                });
            });
        self.layers = Some(panel);
    }
}
