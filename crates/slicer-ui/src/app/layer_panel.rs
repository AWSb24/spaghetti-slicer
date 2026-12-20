use eframe::egui::{self, Area, Frame, Rect, Vec2};
use slicer_core::Diagnostics;
use slicer_fdm::{Placement, PlannedLayer, plan_layers};
use slicer_profiles::Settings;
use slicer_ui::{i18n::tr, layer_view, plate::Placement as PlatePlacement};

use super::layer_plot::{Axes, Edit, ProfilePlot};

/// The plan and what it was made from.
struct Cache {
    serial: u64,
    placements: Vec<PlatePlacement>,
    settings: Settings,
    plan: Result<Vec<PlannedLayer>, String>,
}

/// What the panel asks of the plate, applied once it is drawn.
enum Action {
    /// Adds a point, or sets the layer height at that height.
    Add { z: f64, height: f64 },
    /// Moves a point of the profile.
    Move { point: usize, z: f64, height: f64 },
    /// Removes a point of the profile.
    Remove(usize),
    /// Evens out the layer heights of the profile.
    Smooth,
    /// Drops the whole profile.
    Reset,
}

/// The layer-height panel, while it is open.
#[derive(Default)]
pub(super) struct LayerPanel {
    cache: Option<Cache>,
    /// The plot of the profile, holding the point a drag is moving.
    plot: ProfilePlot,
    /// Why the last change to a profile was refused, and for which object.
    error: Option<(usize, String)>,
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
            // Also while a point of the profile is dragged the plan waits for
            // the mouse to be let go, as it does while a model is dragged.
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
        // The plan leaves room below it for the profile and its points.
        let height = (canvas.height() * 0.35).clamp(0.0, 300.0);
        let selected = self
            .plate
            .selected
            .filter(|&index| index < self.plate.items.len());
        let mut actions: Vec<Action> = Vec::new();
        Area::new(egui::Id::unique("layer_panel"))
            .fixed_pos(canvas.left_top() + Vec2::new(12.0, 60.0))
            .show(ctx, |ui| {
                Frame::popup(ui.style()).show(ui, |ui| {
                    ui.set_width(220.0);
                    ui.strong(tr("Layer heights"));
                    let settings = match &self.current {
                        Err(d) => {
                            ui.colored_label(ui.visuals().error_fg_color, &d.message);
                            return;
                        }
                        Ok(settings) => settings,
                    };
                    match panel.cache.as_ref().map(|c| &c.plan) {
                        Some(Err(e)) => {
                            ui.colored_label(ui.visuals().error_fg_color, e);
                        }
                        Some(Ok(plan)) => {
                            layer_view::show(ui, plan, Vec2::new(220.0, height));
                        }
                        None => {}
                    }
                    ui.separator();
                    let Some(index) = selected else {
                        ui.label(tr("Select an object to edit its layer profile."));
                        return;
                    };
                    let Some(item) = self.plate.items.get(index) else {
                        return;
                    };
                    let points: &[(f64, f64)] = item
                        .layer_profile
                        .as_ref()
                        .map_or(&[], |profile| profile.points.as_slice());
                    // The plot has the top of the plan for its top, so that the
                    // profile and the layers above it are read on one scale,
                    // and the height of the object while there is no plan.
                    let planned = panel
                        .cache
                        .as_ref()
                        .and_then(|cache| cache.plan.as_ref().ok())
                        .and_then(|plan| layer_view::summary(plan))
                        .map_or(0.0, |summary| summary.top);
                    let own = item.model.size[2] * item.placement.scale;
                    let top = planned.max(own).max(0.1);
                    let (thin, thick) = Axes::heights(settings, points);
                    let axes = Axes { top, thin, thick };

                    ui.horizontal(|ui| {
                        ui.label(tr("Layer profile"));
                        ui.weak(item.model.name.as_str());
                    });
                    let plot_size = Vec2::new(220.0, height.clamp(80.0, 150.0));
                    if let Some(edit) = panel.plot.show(ui, points, axes, plot_size) {
                        actions.push(match edit {
                            Edit::Add { z, height } => Action::Add { z, height },
                            Edit::Move { point, z, height } => Action::Move { point, z, height },
                            Edit::Remove(point) => Action::Remove(point),
                        });
                    }
                    ui.weak(tr(
                        "Click to add a point, drag to move one, right-click to remove",
                    ));

                    if points.is_empty() {
                        ui.weak(tr("No points yet"));
                    } else {
                        ui.label(format!("{}: {}", tr("Points"), points.len()));
                        egui::ScrollArea::vertical()
                            .id_salt("layer_profile_points")
                            .max_height(96.0)
                            .show(ui, |ui| {
                                for (at, &(z, layer)) in points.iter().enumerate() {
                                    ui.horizontal(|ui| {
                                        let (mut point_z, mut point_height) = (z, layer);
                                        let moved_z = ui
                                            .add(
                                                egui::DragValue::new(&mut point_z)
                                                    .speed(0.1)
                                                    .range(0.0..=top)
                                                    .max_decimals(2),
                                            )
                                            .on_hover_text(tr("Height above the bed in mm"))
                                            .changed();
                                        let moved_height = ui
                                            .add(
                                                egui::DragValue::new(&mut point_height)
                                                    .speed(0.005)
                                                    .range(thin..=thick)
                                                    .max_decimals(3),
                                            )
                                            .on_hover_text(tr("Layer height in mm"))
                                            .changed();
                                        if moved_z || moved_height {
                                            actions.push(Action::Move {
                                                point: at,
                                                z: point_z,
                                                height: point_height,
                                            });
                                        }
                                        if ui
                                            .small_button("×")
                                            .on_hover_text(tr("Remove"))
                                            .clicked()
                                        {
                                            actions.push(Action::Remove(at));
                                        }
                                    });
                                }
                            });
                    }
                    ui.horizontal(|ui| {
                        ui.add_enabled_ui(!points.is_empty(), |ui| {
                            if ui.button(tr("Reset")).clicked() {
                                actions.push(Action::Reset);
                            }
                        });
                        if points.len() >= 3
                            && ui
                                .button(tr("Smooth"))
                                .on_hover_text(tr("Even out the layer heights with the neighbours"))
                                .clicked()
                        {
                            actions.push(Action::Smooth);
                        }
                    });
                    if let Some((of, error)) = &panel.error
                        && *of == index
                    {
                        ui.colored_label(ui.visuals().error_fg_color, error.as_str());
                    }
                });
            });
        if let (Some(index), Ok(settings)) = (selected, &self.current) {
            for action in actions {
                let outcome = match action {
                    Action::Add { z, height } => {
                        self.plate.add_layer_point(index, z, height, settings)
                    }
                    Action::Move { point, z, height } => self
                        .plate
                        .move_layer_point(index, point, z, height, settings),
                    Action::Remove(point) => Ok(self.plate.remove_layer_point(index, point)),
                    Action::Smooth => self.plate.smooth_layer_profile(index, settings),
                    Action::Reset => Ok(self.plate.reset_layer_profile(index)),
                };
                panel.error = outcome.err().map(|error| (index, error.message));
            }
        }
        self.layers = Some(panel);
    }
}
