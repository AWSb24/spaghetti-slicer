//! Read-only "layer height view": shows how thick every planned layer is.

use eframe::egui::{self, Color32, Rect, Sense, Vec2};
use slicer_fdm::PlannedLayer;

use crate::i18n::tr;

/// Colour of the thinnest layers.
const THIN_COLOR: Color32 = Color32::from_rgb(0x3b, 0x82, 0xf6);
/// Colour of the thickest layers.
const THICK_COLOR: Color32 = Color32::from_rgb(0xf9, 0x73, 0x16);

/// Figures about a layer plan.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Summary {
    /// Number of layers in the plan.
    pub layers: usize,
    /// Top of the highest layer, in mm.
    pub top: f64,
    /// Thinnest layer height, in mm.
    pub min_height: f64,
    /// Thickest layer height, in mm.
    pub max_height: f64,
}

/// The figures of `plan`, or `None` if it has no layers.
pub fn summary(plan: &[PlannedLayer]) -> Option<Summary> {
    let first = plan.first()?;
    let mut summary = Summary {
        layers: plan.len(),
        top: plan.last()?.z,
        min_height: first.height,
        max_height: first.height,
    };
    for layer in plan {
        summary.min_height = summary.min_height.min(layer.height);
        summary.max_height = summary.max_height.max(layer.height);
    }
    Some(summary)
}

/// The index of the layer containing height `z` in mm: a layer with top `t`
/// and height `h` contains `z` when `t - h < z <= t`.
pub fn layer_at(plan: &[PlannedLayer], z: f64) -> Option<usize> {
    let index = plan.partition_point(|layer| layer.z < z);
    let layer = plan.get(index)?;
    (z > layer.z - layer.height).then_some(index)
}

/// Draws one bar per layer of `plan` in `size`, the bed at the bottom, the
/// length of a bar showing how thick its layer is.
pub fn show(ui: &mut egui::Ui, plan: &[PlannedLayer], size: Vec2) {
    let Some(sum) = summary(plan) else {
        ui.label(tr("No layers to show"));
        return;
    };
    let (rect, response) = ui.allocate_exact_size(size, Sense::hover());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 0.0, ui.visuals().extreme_bg_color);

    let top_z = sum.top.max(f64::EPSILON);
    let height_span = sum.max_height - sum.min_height;
    let max_height = sum.max_height.max(f64::EPSILON);
    let y_of = |z: f64| rect.bottom() - (z / top_z) as f32 * rect.height();

    let hovered = response.hover_pos().and_then(|pointer| {
        let fraction = f64::from((rect.bottom() - pointer.y) / rect.height().max(1.0));
        layer_at(plan, fraction * top_z)
    });

    for (index, layer) in plan.iter().enumerate() {
        let top = y_of(layer.z);
        // Layers thinner than a pixel stay visible.
        let bar_height = (y_of(layer.z - layer.height) - top).max(1.0);
        let y = top.clamp(rect.top(), (rect.bottom() - bar_height).max(rect.top()));
        let width = rect.width() * (layer.height / max_height) as f32;
        let ratio = if height_span > 1e-9 {
            ((layer.height - sum.min_height) / height_span) as f32
        } else {
            0.0
        };
        let colour = if hovered == Some(index) {
            ui.visuals().strong_text_color()
        } else {
            mix(THIN_COLOR, THICK_COLOR, ratio)
        };
        let bar = Rect::from_min_size(
            egui::pos2(rect.left(), y),
            egui::vec2(width.max(1.0), bar_height),
        );
        painter.rect_filled(bar, 0.0, colour);
    }

    if let Some((index, layer)) = hovered.and_then(|i| Some((i, plan.get(i)?))) {
        response.on_hover_ui_at_pointer(|ui| {
            ui.label(format!("{} {}", tr("Layer"), index + 1));
            ui.label(format!("Z: {:.2} mm", layer.z));
            ui.label(format!("{}: {:.2} mm", tr("Layer height"), layer.height));
        });
    }

    ui.label(format!("{}: {}", tr("Layers"), sum.layers));
    ui.label(format!("{}: {:.2} mm", tr("Total height"), sum.top));
    ui.label(format!(
        "{}: {:.2}–{:.2} mm",
        tr("Layer height"),
        sum.min_height,
        sum.max_height
    ));
}

/// The colour a share `t` of the way from `from` to `to`.
fn mix(from: Color32, to: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let channel = |a: u8, b: u8| {
        let a = f32::from(a);
        (a + (f32::from(b) - a) * t).clamp(0.0, 255.0) as u8
    };
    Color32::from_rgb(
        channel(from.r(), to.r()),
        channel(from.g(), to.g()),
        channel(from.b(), to.b()),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn layer(z: f64, height: f64) -> PlannedLayer {
        PlannedLayer { z, height }
    }

    #[test]
    fn summary_reports_count_top_and_range() {
        assert_eq!(summary(&[]), None);
        let plan = [layer(0.2, 0.2), layer(0.5, 0.3), layer(0.6, 0.1)];
        assert_eq!(
            summary(&plan),
            Some(Summary {
                layers: 3,
                top: 0.6,
                min_height: 0.1,
                max_height: 0.3,
            })
        );
    }

    #[test]
    fn layer_at_takes_the_top_of_a_layer_but_not_its_bottom() {
        let plan = [layer(0.2, 0.2), layer(0.4, 0.2)];
        assert_eq!(layer_at(&plan, 0.1), Some(0));
        assert_eq!(layer_at(&plan, 0.2), Some(0));
        assert_eq!(layer_at(&plan, 0.3), Some(1));
        assert_eq!(layer_at(&plan, 0.4), Some(1));
        assert_eq!(layer_at(&plan, 0.0), None);
        assert_eq!(layer_at(&plan, 0.41), None);
        assert_eq!(layer_at(&[], 0.1), None);
    }
}
