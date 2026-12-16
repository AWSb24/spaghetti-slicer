//! The plot of a layer profile: the layer height across, the height above the
//! bed up, with the points a click adds, a drag moves and a right click
//! removes.
//!
//! The plot only reads the points and says what the pointer asked for; the
//! panel applies it through [`slicer_ui::layer_edit`], which keeps the points in
//! the order and within the limits the printer sets.

use eframe::egui::{self, Pos2, Rect, Sense, Stroke, Vec2};
use slicer_profiles::Settings;

use slicer_ui::layer_edit::height_limits;

use crate::theme;

/// How far the pointer grabs a point, in pixels.
const GRAB: f32 = 10.0;
/// Radius of a drawn point, in pixels.
const DOT: f32 = 3.5;
/// Room kept between the points and the edge of the plot, in pixels, so that
/// a point on a limit is drawn whole.
const MARGIN: f32 = DOT + 1.5;
/// Width of the profile line, in pixels.
const LINE_WIDTH: f32 = 1.5;

/// What the pointer asked of the profile.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Edit {
    /// Adds a point, or sets the layer height at that height.
    Add {
        /// Height above the bed, in millimetres.
        z: f64,
        /// Layer height, in millimetres.
        height: f64,
    },
    /// Moves point `point`.
    Move {
        /// The point of the profile, counted from the bed up.
        point: usize,
        /// Height above the bed, in millimetres.
        z: f64,
        /// Layer height, in millimetres.
        height: f64,
    },
    /// Removes point `point`.
    Remove(usize),
}

/// The scales `(top, thin, thick)` a profile is plotted with.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Axes {
    /// Height above the bed at the top edge, in millimetres.
    pub top: f64,
    /// Layer height at the left edge, in millimetres.
    pub thin: f64,
    /// Layer height at the right edge, in millimetres.
    pub thick: f64,
}

impl Axes {
    /// The layer heights across the plot for `settings` and `points`: the
    /// limits the printer sets, and where one of them is none, room around
    /// what the settings and the profile use.
    pub fn heights(settings: &Settings, points: &[(f64, f64)]) -> (f64, f64) {
        let (thin, thickest) = height_limits(settings);
        let used = points
            .iter()
            .map(|&(_, height)| height)
            .fold(settings.layer_height, f64::max);
        let thick = if thickest.is_finite() {
            thickest
        } else {
            (used * 1.5).max(thin)
        };
        (thin, thick.max(thin + 1e-3))
    }

    /// Where the layer height `height` sits across `plot`.
    fn x(self, plot: Rect, height: f64) -> f32 {
        let span = (self.thick - self.thin).max(1e-9);
        let t = ((height - self.thin) / span).clamp(0.0, 1.0) as f32;
        plot.left() + t * plot.width()
    }

    /// Where the height `z` above the bed sits up `plot`.
    fn y(self, plot: Rect, z: f64) -> f32 {
        let span = self.top.max(1e-9);
        let t = (z / span).clamp(0.0, 1.0) as f32;
        plot.bottom() - t * plot.height()
    }

    /// Where `(z, height)` sits in `plot`.
    fn point(self, plot: Rect, z: f64, height: f64) -> Pos2 {
        Pos2::new(self.x(plot, height), self.y(plot, z))
    }

    /// The height above the bed and the layer height the pointer at `pos`
    /// means, both within the plot.
    fn at(self, plot: Rect, pos: Pos2) -> (f64, f64) {
        let across = f64::from((pos.x - plot.left()) / plot.width().max(1.0));
        let up = f64::from((plot.bottom() - pos.y) / plot.height().max(1.0));
        let z = (up * self.top).clamp(0.0, self.top);
        let height = (self.thin + across * (self.thick - self.thin)).clamp(self.thin, self.thick);
        (z, height)
    }
}

/// The point of `points` nearest to `pos`, if one is within [`GRAB`].
fn nearest(points: &[(f64, f64)], plot: Rect, axes: Axes, pos: Pos2) -> Option<usize> {
    let mut found: Option<(usize, f32)> = None;
    for (index, &(z, height)) in points.iter().enumerate() {
        let distance = axes.point(plot, z, height).distance(pos);
        if distance <= GRAB && found.is_none_or(|(_, best)| distance < best) {
            found = Some((index, distance));
        }
    }
    found.map(|(index, _)| index)
}

/// The plot of one profile, remembering the point a drag holds.
#[derive(Debug, Default)]
pub struct ProfilePlot {
    /// The point of the profile the pointer holds, if any.
    dragging: Option<usize>,
}

impl ProfilePlot {
    /// Shows `points` in a plot of `size`, the height above the bed up to
    /// `axes.top` and the layer height across between `axes.thin` and
    /// `axes.thick`. Returns what the pointer asked for, if anything.
    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        points: &[(f64, f64)],
        axes: Axes,
        size: Vec2,
    ) -> Option<Edit> {
        let (rect, response) = ui.allocate_exact_size(size, Sense::click_and_drag());
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, 0.0, ui.visuals().extreme_bg_color);
        painter.rect_stroke(
            rect,
            0.0,
            Stroke::new(1.0, theme::LINE),
            egui::StrokeKind::Inside,
        );
        let plot = rect.shrink(MARGIN);
        if plot.width() < 1.0 || plot.height() < 1.0 {
            return None;
        }

        // The line is flat below the first and above the last point and
        // straight between the points, as the profile is read.
        if let (Some(&(_, first_height)), Some(&(last_z, last_height))) =
            (points.first(), points.last())
        {
            let mut line = Vec::with_capacity(points.len() + 2);
            line.push(axes.point(plot, 0.0, first_height));
            line.extend(points.iter().map(|&(z, h)| axes.point(plot, z, h)));
            line.push(axes.point(plot, axes.top.max(last_z), last_height));
            painter.add(egui::Shape::line(
                line,
                Stroke::new(LINE_WIDTH, theme::ACCENT),
            ));
        }

        let mut edit = None;
        // A drag holds the point the button went down on; empty space does
        // nothing while dragging.
        if response.drag_started_by(egui::PointerButton::Primary) {
            let origin = ui
                .input(|i| i.pointer.press_origin())
                .or_else(|| response.interact_pointer_pos());
            self.dragging = origin.and_then(|pos| nearest(points, plot, axes, pos));
        }
        if self.dragging.is_some_and(|point| point >= points.len()) {
            // The point is gone, for example through a reset, an undo or the
            // list beside the plot.
            self.dragging = None;
        }
        if let Some(point) = self.dragging {
            if let Some(pos) = response.interact_pointer_pos() {
                let (z, height) = axes.at(plot, pos);
                edit = Some(Edit::Move { point, z, height });
            }
            if response.drag_stopped() || !ui.input(|i| i.pointer.primary_down()) {
                self.dragging = None;
            }
        }
        // A click on empty space adds a point, a right click on one removes it.
        let clicked = response.interact_pointer_pos();
        if response.clicked()
            && let Some(pos) = clicked
            && nearest(points, plot, axes, pos).is_none()
        {
            let (z, height) = axes.at(plot, pos);
            edit = Some(Edit::Add { z, height });
        }
        if response.secondary_clicked()
            && let Some(pos) = clicked
        {
            edit = nearest(points, plot, axes, pos).map(Edit::Remove);
        }

        // The dots, the one under the pointer or held brighter.
        let hot = self.dragging.or_else(|| {
            response
                .hover_pos()
                .and_then(|pos| nearest(points, plot, axes, pos))
        });
        for (index, &(z, height)) in points.iter().enumerate() {
            let colour = if hot == Some(index) {
                ui.visuals().strong_text_color()
            } else {
                theme::TEXT
            };
            painter.circle_filled(axes.point(plot, z, height), DOT, colour);
        }
        edit
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::pos2;

    /// A plot ten millimetres high, layer heights from 0.1 to 0.3 mm.
    fn axes() -> Axes {
        Axes {
            top: 10.0,
            thin: 0.1,
            thick: 0.3,
        }
    }

    fn rect() -> Rect {
        Rect::from_min_max(pos2(0.0, 0.0), pos2(100.0, 200.0))
    }

    #[test]
    fn a_point_lands_where_the_pointer_is_and_comes_back() {
        let (plot, axes) = (rect(), axes());
        // The bed is at the bottom, 10 mm at the top.
        assert_eq!(axes.point(plot, 5.0, 0.2).y, 100.0);
        assert!((axes.point(plot, 10.0, 0.1).y - 0.0).abs() < 1e-6);
        // The thinnest layer height is at the left, the thickest at the right.
        assert!((axes.point(plot, 0.0, 0.1).x - 0.0).abs() < 1e-6);
        assert!((axes.point(plot, 0.0, 0.3).x - 100.0).abs() < 1e-6);

        let at = axes.point(plot, 2.5, 0.15);
        let (z, height) = axes.at(plot, at);
        assert!((z - 2.5).abs() < 1e-3, "{z}");
        assert!((height - 0.15).abs() < 1e-3, "{height}");

        // Outside the plot the values stay within it.
        let (z, height) = axes.at(plot, pos2(-50.0, 500.0));
        assert_eq!((z, height), (0.0, 0.1));
        let (z, height) = axes.at(plot, pos2(500.0, -50.0));
        assert_eq!((z, height), (10.0, 0.3));
    }

    #[test]
    fn the_pointer_grabs_the_nearest_point_within_reach() {
        let (plot, axes) = (rect(), axes());
        let points = [(2.0, 0.2), (6.0, 0.2)];
        let second = axes.point(plot, 6.0, 0.2);
        assert_eq!(nearest(&points, plot, axes, second), Some(1));
        assert_eq!(
            nearest(&points, plot, axes, second + Vec2::new(GRAB - 1.0, 0.0)),
            Some(1)
        );
        assert_eq!(
            nearest(&points, plot, axes, axes.point(plot, 10.0, 0.3)),
            None
        );
        assert_eq!(nearest(&[], plot, axes, second), None);
    }

    #[test]
    fn the_heights_across_are_the_limits_of_the_settings() {
        let mut settings = Settings {
            min_layer_height: 0.05,
            max_layer_height: 0.3,
            ..Settings::default()
        };
        assert_eq!(Axes::heights(&settings, &[]), (0.05, 0.3));

        // Without a maximum the plot has room for what is used.
        settings.max_layer_height = 0.0;
        settings.layer_height = 0.2;
        let (thin, thick) = Axes::heights(&settings, &[(1.0, 0.4)]);
        assert_eq!(thin, 0.05);
        assert!((thick - 0.6).abs() < 1e-9, "{thick}");
    }

    /// Shows the plot once with `events` and gives what it asked for. The
    /// plot is 100 by 200 pixels in the top left corner of the screen.
    fn frame(
        ctx: &egui::Context,
        plot: &mut ProfilePlot,
        points: &[(f64, f64)],
        events: Vec<egui::Event>,
    ) -> Option<Edit> {
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(400.0, 400.0))),
            events,
            ..Default::default()
        };
        let mut edit = None;
        let mut output = ctx.run_ui(input, |ui| {
            let mut at = ui.new_child(egui::UiBuilder::new().max_rect(rect()));
            edit = plot.show(&mut at, points, axes(), rect().size());
        });
        // Nothing is painted, so the textures are not wanted.
        output.textures_delta.clear();
        edit
    }

    fn button(pos: Pos2, button: egui::PointerButton, pressed: bool) -> Vec<egui::Event> {
        vec![
            egui::Event::PointerMoved(pos),
            egui::Event::PointerButton {
                pos,
                button,
                pressed,
                modifiers: egui::Modifiers::NONE,
            },
        ]
    }

    #[test]
    fn a_click_adds_a_drag_moves_and_a_right_click_removes_a_point() {
        use egui::PointerButton::{Primary, Secondary};
        let ctx = egui::Context::default();
        let mut plot = ProfilePlot::default();
        let points = [(5.0, 0.2)];
        let inner = rect().shrink(MARGIN);
        let dot = axes().point(inner, 5.0, 0.2);
        let free = axes().point(inner, 8.0, 0.25);
        // The first frames lay the plot out, so that the pointer finds it.
        assert_eq!(frame(&ctx, &mut plot, &points, Vec::new()), None);
        assert_eq!(frame(&ctx, &mut plot, &points, Vec::new()), None);

        frame(&ctx, &mut plot, &points, button(free, Primary, true));
        let edit = frame(&ctx, &mut plot, &points, button(free, Primary, false));
        let Some(Edit::Add { z, height }) = edit else {
            panic!("a click on empty space: {edit:?}");
        };
        assert!(
            (z - 8.0).abs() < 1e-3 && (height - 0.25).abs() < 1e-3,
            "{z} {height}"
        );

        let to = axes().point(inner, 2.0, 0.15);
        frame(&ctx, &mut plot, &points, button(dot, Primary, true));
        let edit = frame(
            &ctx,
            &mut plot,
            &points,
            vec![egui::Event::PointerMoved(to)],
        );
        let Some(Edit::Move {
            point: 0,
            z,
            height,
        }) = edit
        else {
            panic!("a drag of the point: {edit:?}");
        };
        assert!(
            (z - 2.0).abs() < 1e-3 && (height - 0.15).abs() < 1e-3,
            "{z} {height}"
        );
        frame(&ctx, &mut plot, &points, button(to, Primary, false));
        assert_eq!(plot.dragging, None);

        frame(&ctx, &mut plot, &points, button(dot, Secondary, true));
        let edit = frame(&ctx, &mut plot, &points, button(dot, Secondary, false));
        assert_eq!(edit, Some(Edit::Remove(0)));
    }
}
