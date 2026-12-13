//! Reading SVG drawings as flat solids: the filled areas of paths, rects,
//! circles, ellipses, polygons and polylines, in millimetres, extruded
//! upward by a height ([`SVG_HEIGHT`] unless asked otherwise).
//!
//! Lengths follow the size of the drawing (`width` and `height` with their
//! units over the `viewBox`), user units without one count as CSS pixels
//! (1/96 inch). Y points up in the model, so the drawing is mirrored from
//! SVG's downward y. Transforms of groups and shapes apply; curves and arcs
//! are cut into short straight pieces; each shape fills by its
//! `fill-rule`, and all filled areas are joined. Strokes, text, images,
//! `<use>` and definitions are left out and reported as
//! `model.svg_ignored`.
// ponytail: CSS style sheets, classes and `preserveAspectRatio` other than
// stretching are not read; rounded corners of rects are left square.

use std::f64::consts::TAU;

use quick_xml::events::{BytesStart, Event};
use slicer_core::polygon::{self, Contour, Shapes};
use slicer_core::{Diagnostic, Diagnostics, Mesh, primitives};

use crate::threemf::attributes;

/// How high a drawing is extruded when no height is asked for, in mm.
pub const SVG_HEIGHT: f64 = 2.0;

/// Millimetres per CSS pixel, the SVG user unit.
const PIXEL: f64 = 25.4 / 96.0;

/// Pieces of a curve or a full turn of an arc.
const CURVE_PIECES: usize = 24;

/// Elements whose content is not drawn where it stands.
const UNDRAWN: [&str; 9] = [
    "defs", "clipPath", "mask", "symbol", "pattern", "marker", "metadata", "title", "style",
];

/// Whether `bytes` are an SVG drawing.
pub(crate) fn looks_like_svg(bytes: &[u8]) -> bool {
    crate::xml_root(bytes).as_deref() == Some("svg")
}

/// An affine transform `[a, b, c, d, e, f]`: x' = a x + c y + e,
/// y' = b x + d y + f.
type Matrix = [f64; 6];

const IDENTITY: Matrix = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];

fn multiply(m: &Matrix, n: &Matrix) -> Matrix {
    [
        m[0] * n[0] + m[2] * n[1],
        m[1] * n[0] + m[3] * n[1],
        m[0] * n[2] + m[2] * n[3],
        m[1] * n[2] + m[3] * n[3],
        m[0] * n[4] + m[2] * n[5] + m[4],
        m[1] * n[4] + m[3] * n[5] + m[5],
    ]
}

fn apply(m: &Matrix, p: [f64; 2]) -> [f64; 2] {
    [
        m[0] * p[0] + m[2] * p[1] + m[4],
        m[1] * p[0] + m[3] * p[1] + m[5],
    ]
}

/// The numbers in `text`, as SVG writes them: separated by spaces or
/// commas, or by a sign or a second decimal point (`1.5.5` is 1.5 and
/// 0.5).
fn numbers(text: &str) -> Vec<f64> {
    let mut scanner = Scanner::new(text);
    std::iter::from_fn(|| scanner.number()).collect()
}

/// Reads numbers and flags from path data or a list of numbers.
struct Scanner<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Scanner<'a> {
    fn new(text: &'a str) -> Self {
        Scanner {
            bytes: text.as_bytes(),
            at: 0,
        }
    }

    fn skip(&mut self) {
        while self
            .bytes
            .get(self.at)
            .is_some_and(|b| b.is_ascii_whitespace() || *b == b',')
        {
            self.at += 1;
        }
    }

    /// The next command letter, if one stands next.
    fn command(&mut self) -> Option<u8> {
        self.skip();
        let b = *self.bytes.get(self.at)?;
        (b.is_ascii_alphabetic() && b != b'e' && b != b'E').then(|| {
            self.at += 1;
            b
        })
    }

    fn number(&mut self) -> Option<f64> {
        self.skip();
        let start = self.at;
        let mut end = start;
        let at = |i: usize| self.bytes.get(i).copied();
        if matches!(at(end), Some(b'+' | b'-')) {
            end += 1;
        }
        let mut dot = false;
        let mut digits = false;
        while let Some(b) = at(end) {
            match b {
                b'0'..=b'9' => digits = true,
                b'.' if !dot => dot = true,
                _ => break,
            }
            end += 1;
        }
        if !digits {
            return None;
        }
        if matches!(at(end), Some(b'e' | b'E')) {
            let mut exponent = end + 1;
            if matches!(at(exponent), Some(b'+' | b'-')) {
                exponent += 1;
            }
            if at(exponent).is_some_and(|b| b.is_ascii_digit()) {
                while at(exponent).is_some_and(|b| b.is_ascii_digit()) {
                    exponent += 1;
                }
                end = exponent;
            }
        }
        let value = std::str::from_utf8(&self.bytes[start..end])
            .ok()?
            .parse()
            .ok()?;
        self.at = end;
        Some(value)
    }

    /// Whether a number stands next.
    fn more(&mut self) -> bool {
        self.skip();
        self.bytes
            .get(self.at)
            .is_some_and(|b| b.is_ascii_digit() || matches!(b, b'+' | b'-' | b'.'))
    }

    /// An arc flag: `0` or `1`, which may stand without a separator.
    fn flag(&mut self) -> Option<bool> {
        self.skip();
        let b = *self.bytes.get(self.at)?;
        matches!(b, b'0' | b'1').then(|| {
            self.at += 1;
            b == b'1'
        })
    }
}

/// The transform an element's `transform` attribute gives.
fn transform(text: &str) -> Matrix {
    let mut matrix = IDENTITY;
    for part in text.split(')') {
        let Some((name, arguments)) = part.split_once('(') else {
            continue;
        };
        let v = numbers(arguments);
        let get = |i: usize, default: f64| v.get(i).copied().unwrap_or(default);
        let step = match name.trim().trim_start_matches(',').trim() {
            "matrix" if v.len() >= 6 => [v[0], v[1], v[2], v[3], v[4], v[5]],
            "translate" => [1.0, 0.0, 0.0, 1.0, get(0, 0.0), get(1, 0.0)],
            "scale" => {
                let x = get(0, 1.0);
                [x, 0.0, 0.0, get(1, x), 0.0, 0.0]
            }
            "rotate" => {
                let (sin, cos) = get(0, 0.0).to_radians().sin_cos();
                let (cx, cy) = (get(1, 0.0), get(2, 0.0));
                let turn = [cos, sin, -sin, cos, 0.0, 0.0];
                let there = [1.0, 0.0, 0.0, 1.0, cx, cy];
                let back = [1.0, 0.0, 0.0, 1.0, -cx, -cy];
                multiply(&multiply(&there, &turn), &back)
            }
            "skewX" => [1.0, 0.0, get(0, 0.0).to_radians().tan(), 1.0, 0.0, 0.0],
            "skewY" => [1.0, get(0, 0.0).to_radians().tan(), 0.0, 1.0, 0.0, 0.0],
            _ => IDENTITY,
        };
        matrix = multiply(&matrix, &step);
    }
    matrix
}

/// A length with its unit in millimetres; `None` for percentages and what
/// cannot be read.
fn length(text: &str) -> Option<f64> {
    let text = text.trim();
    let split = text
        .find(|c: char| c.is_ascii_alphabetic() || c == '%')
        .unwrap_or(text.len());
    let value: f64 = text[..split].trim().parse().ok()?;
    let unit = match &text[split..] {
        "" | "px" => PIXEL,
        "mm" => 1.0,
        "cm" => 10.0,
        "in" => 25.4,
        "pt" => 25.4 / 72.0,
        "pc" => 25.4 / 6.0,
        _ => return None,
    };
    Some(value * unit).filter(|v| v.is_finite())
}

/// How an element and its children are drawn.
#[derive(Clone)]
struct Style {
    matrix: Matrix,
    filled: bool,
    even_odd: bool,
    hidden: bool,
}

/// The fill, fill rule and display of `element`, from its attributes or
/// its `style`, over those of `parent`.
fn style(element: &BytesStart<'_>, parent: &Style) -> Style {
    let [fill, rule, display, inline, matrix] = attributes(
        element,
        ["fill", "fill-rule", "display", "style", "transform"],
    );
    let mut style = Style {
        matrix: match matrix {
            Some(text) => multiply(&parent.matrix, &transform(&text)),
            None => parent.matrix,
        },
        ..parent.clone()
    };
    let mut set = |key: &str, value: &str| match key.trim() {
        "fill" => style.filled = value.trim() != "none",
        "fill-rule" => style.even_odd = value.trim() == "evenodd",
        "display" => style.hidden |= value.trim() == "none",
        _ => {}
    };
    for (key, value) in [("fill", fill), ("fill-rule", rule), ("display", display)] {
        if let Some(value) = value {
            set(key, &value);
        }
    }
    for declaration in inline.unwrap_or_default().split(';') {
        if let Some((key, value)) = declaration.split_once(':') {
            set(key, value);
        }
    }
    style
}

/// The loops of an element in its own coordinates.
fn loops(name: &str, element: &BytesStart<'_>) -> Vec<Contour> {
    let number = |text: Option<String>| {
        text.and_then(|t| numbers(&t).first().copied())
            .unwrap_or(0.0)
    };
    match name {
        "path" => {
            let [d] = attributes(element, ["d"]);
            path(&d.unwrap_or_default())
        }
        "rect" => {
            let [x, y, w, h] = attributes(element, ["x", "y", "width", "height"]);
            let (x, y, w, h) = (number(x), number(y), number(w), number(h));
            if w <= 0.0 || h <= 0.0 {
                return Vec::new();
            }
            vec![vec![[x, y], [x + w, y], [x + w, y + h], [x, y + h]]]
        }
        "circle" | "ellipse" => {
            let [cx, cy, r, rx, ry] = attributes(element, ["cx", "cy", "r", "rx", "ry"]);
            let (cx, cy) = (number(cx), number(cy));
            let (rx, ry) = match name {
                "circle" => {
                    let r = number(r);
                    (r, r)
                }
                _ => (number(rx), number(ry)),
            };
            if rx <= 0.0 || ry <= 0.0 {
                return Vec::new();
            }
            let pieces = CURVE_PIECES * 2;
            vec![
                (0..pieces)
                    .map(|i| {
                        let (sin, cos) = (TAU * i as f64 / pieces as f64).sin_cos();
                        [cx + rx * cos, cy + ry * sin]
                    })
                    .collect(),
            ]
        }
        "polygon" | "polyline" => {
            let [points] = attributes(element, ["points"]);
            let v = numbers(&points.unwrap_or_default());
            vec![v.as_chunks::<2>().0.to_vec()]
        }
        _ => Vec::new(),
    }
}

/// The loops of path data `d`: every subpath, closed or not, as SVG fills
/// it.
fn path(d: &str) -> Vec<Contour> {
    let mut scanner = Scanner::new(d);
    let mut out: Vec<Contour> = Vec::new();
    let mut current: Contour = Vec::new();
    let mut at = [0.0, 0.0];
    let mut start = [0.0, 0.0];
    // The second control point of the last curve, for `S` and `T`.
    let mut control: Option<(u8, [f64; 2])> = None;
    let mut command = b'M';
    loop {
        // Another set of numbers repeats the command (`M` goes on as `L`);
        // `Z` takes none.
        match scanner.command() {
            Some(next) => command = next,
            None if !command.eq_ignore_ascii_case(&b'Z') && scanner.more() => {}
            None => break,
        }
        let relative = command.is_ascii_lowercase();
        let base = if relative { at } else { [0.0, 0.0] };
        let point = |s: &mut Scanner<'_>| -> Option<[f64; 2]> {
            let x = s.number()?;
            Some([base[0] + x, base[1] + s.number()?])
        };
        let mut last = None;
        match command.to_ascii_uppercase() {
            b'Z' => {
                if current.len() > 2 {
                    out.push(std::mem::take(&mut current));
                }
                current.clear();
                at = start;
                control = None;
                continue;
            }
            b'M' => {
                let Some(p) = point(&mut scanner) else { break };
                if current.len() > 2 {
                    out.push(std::mem::take(&mut current));
                }
                current = vec![p];
                (at, start) = (p, p);
                command = if relative { b'l' } else { b'L' };
            }
            b'L' => {
                let Some(p) = point(&mut scanner) else { break };
                current.push(p);
                at = p;
            }
            b'H' => {
                let Some(x) = scanner.number() else { break };
                at = [base[0] + x, at[1]];
                current.push(at);
            }
            b'V' => {
                let Some(y) = scanner.number() else { break };
                at = [at[0], base[1] + y];
                current.push(at);
            }
            b'C' | b'S' => {
                let first = match command.to_ascii_uppercase() {
                    b'C' => {
                        let Some(p) = point(&mut scanner) else { break };
                        p
                    }
                    _ => match control {
                        Some((b'C', c)) => [2.0 * at[0] - c[0], 2.0 * at[1] - c[1]],
                        _ => at,
                    },
                };
                let (Some(second), Some(end)) = (point(&mut scanner), point(&mut scanner)) else {
                    break;
                };
                for i in 1..=CURVE_PIECES {
                    let t = i as f64 / CURVE_PIECES as f64;
                    let u = 1.0 - t;
                    let w = [u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t];
                    current.push([0, 1].map(|k| {
                        w[0] * at[k] + w[1] * first[k] + w[2] * second[k] + w[3] * end[k]
                    }));
                }
                last = Some((b'C', second));
                at = end;
            }
            b'Q' | b'T' => {
                let middle = match command.to_ascii_uppercase() {
                    b'Q' => {
                        let Some(p) = point(&mut scanner) else { break };
                        p
                    }
                    _ => match control {
                        Some((b'Q', c)) => [2.0 * at[0] - c[0], 2.0 * at[1] - c[1]],
                        _ => at,
                    },
                };
                let Some(end) = point(&mut scanner) else {
                    break;
                };
                for i in 1..=CURVE_PIECES {
                    let t = i as f64 / CURVE_PIECES as f64;
                    let u = 1.0 - t;
                    current.push(
                        [0, 1].map(|k| u * u * at[k] + 2.0 * u * t * middle[k] + t * t * end[k]),
                    );
                }
                last = Some((b'Q', middle));
                at = end;
            }
            b'A' => {
                let (Some(rx), Some(ry), Some(turn)) =
                    (scanner.number(), scanner.number(), scanner.number())
                else {
                    break;
                };
                let (Some(large), Some(sweep)) = (scanner.flag(), scanner.flag()) else {
                    break;
                };
                let Some(end) = point(&mut scanner) else {
                    break;
                };
                current.extend(arc(at, rx, ry, turn, large, sweep, end));
                at = end;
            }
            _ => break,
        }
        if current.is_empty() {
            current.push(at);
        }
        control = last;
    }
    if current.len() > 2 {
        out.push(current);
    }
    out
}

/// The points of an elliptical arc from `from` to `to` after the end
/// point parameterization of the SVG specification (appendix B.2.4,
/// conversion to centre parameterization), without `from`.
fn arc(
    from: [f64; 2],
    rx: f64,
    ry: f64,
    turn: f64,
    large: bool,
    sweep: bool,
    to: [f64; 2],
) -> Vec<[f64; 2]> {
    let (mut rx, mut ry) = (rx.abs(), ry.abs());
    if rx == 0.0 || ry == 0.0 || from == to {
        return vec![to];
    }
    let (sin, cos) = turn.to_radians().sin_cos();
    let (dx, dy) = ((from[0] - to[0]) / 2.0, (from[1] - to[1]) / 2.0);
    let (x1, y1) = (cos * dx + sin * dy, -sin * dx + cos * dy);
    // Radii too small to reach grow until they do.
    let grow = (x1 * x1) / (rx * rx) + (y1 * y1) / (ry * ry);
    if grow > 1.0 {
        (rx, ry) = (rx * grow.sqrt(), ry * grow.sqrt());
    }
    let numerator = (rx * rx * ry * ry - rx * rx * y1 * y1 - ry * ry * x1 * x1).max(0.0);
    let denominator = rx * rx * y1 * y1 + ry * ry * x1 * x1;
    let mut factor = (numerator / denominator).sqrt();
    if large == sweep {
        factor = -factor;
    }
    let (cx1, cy1) = (factor * rx * y1 / ry, -factor * ry * x1 / rx);
    let centre = [
        cos * cx1 - sin * cy1 + (from[0] + to[0]) / 2.0,
        sin * cx1 + cos * cy1 + (from[1] + to[1]) / 2.0,
    ];
    let angle = |ux: f64, uy: f64| uy.atan2(ux);
    let start = angle((x1 - cx1) / rx, (y1 - cy1) / ry);
    let end = angle((-x1 - cx1) / rx, (-y1 - cy1) / ry);
    let mut delta = end - start;
    if sweep && delta < 0.0 {
        delta += TAU;
    } else if !sweep && delta > 0.0 {
        delta -= TAU;
    }
    let pieces = ((delta.abs() / TAU * CURVE_PIECES as f64 * 2.0).ceil() as usize).max(2);
    let mut points: Vec<[f64; 2]> = (1..pieces)
        .map(|i| {
            let a = start + delta * i as f64 / pieces as f64;
            let (x, y) = (rx * a.cos(), ry * a.sin());
            [centre[0] + cos * x - sin * y, centre[1] + sin * x + cos * y]
        })
        .collect();
    points.push(to);
    points
}

/// Reads an SVG drawing as a solid [`SVG_HEIGHT`] high (see the module
/// documentation).
///
/// # Errors
///
/// As [`parse_svg_with_height`].
pub fn parse_svg(bytes: &[u8], warnings: &mut Diagnostics) -> Result<Mesh, Diagnostic> {
    parse_svg_with_height(bytes, SVG_HEIGHT, warnings)
}

/// Reads an SVG drawing as a solid `height` mm high. Left out elements are
/// reported in `warnings` as `model.svg_ignored`.
///
/// # Errors
///
/// `model.xml` for broken XML, `model.no_triangles` for a drawing without
/// filled areas or a height that is not positive.
pub fn parse_svg_with_height(
    bytes: &[u8],
    height: f64,
    warnings: &mut Diagnostics,
) -> Result<Mesh, Diagnostic> {
    let text = String::from_utf8_lossy(bytes);
    let mut reader = quick_xml::Reader::from_str(&text);
    let root = Style {
        matrix: IDENTITY,
        filled: true,
        even_odd: false,
        hidden: false,
    };
    let mut stack: Vec<Style> = Vec::new();
    // How deep inside an element that is not drawn.
    let mut undrawn = 0usize;
    let mut ignored: Vec<String> = Vec::new();
    let mut shapes: Shapes = Vec::new();
    let mut seen_root = false;
    loop {
        let event = reader.read_event().map_err(|e| {
            Diagnostic::error(
                "model.xml",
                format!("the SVG drawing is not valid XML: {e}"),
            )
            .with("part", "svg")
        })?;
        let (element, empty) = match event {
            Event::Start(element) => (element, false),
            Event::Empty(element) => (element, true),
            Event::End(_) => {
                if undrawn > 0 {
                    undrawn -= 1;
                } else {
                    stack.pop();
                }
                continue;
            }
            Event::Eof => break,
            _ => continue,
        };
        let name = element.local_name().into_inner().to_string();
        if undrawn > 0 || UNDRAWN.contains(&name.as_str()) {
            if !empty {
                undrawn += 1;
            }
            continue;
        }
        let parent = stack.last().unwrap_or(&root);
        let mut own = style(&element, parent);
        if !seen_root && name == "svg" {
            seen_root = true;
            own.matrix = multiply(&own.matrix, &size(&element));
        }
        match name.as_str() {
            "svg" | "g" | "a" | "switch" => {}
            "path" | "rect" | "circle" | "ellipse" | "polygon" | "polyline" => {
                if !own.hidden {
                    if own.filled {
                        let placed: Vec<Contour> = (loops(&name, &element).into_iter())
                            .map(|contour| {
                                contour
                                    .into_iter()
                                    .map(|p| {
                                        let [x, y] = apply(&own.matrix, p);
                                        [x, -y]
                                    })
                                    .collect::<Contour>()
                            })
                            // Beyond a kilometre the polygon operations
                            // cannot place a point; such a drawing is broken.
                            .filter(|contour| {
                                contour.len() > 2 && contour.iter().flatten().all(|c| c.abs() < 1e6)
                            })
                            .collect();
                        let filled = match own.even_odd {
                            true => polygon::from_loops(&placed),
                            false => polygon::from_oriented_loops(&placed),
                        };
                        shapes = polygon::union(&shapes, &filled);
                    } else {
                        ignored.push(format!("{name} without fill"));
                    }
                }
            }
            "line" => ignored.push(name.clone()),
            other => ignored.push(other.to_string()),
        }
        if !empty {
            stack.push(own);
        }
    }
    ignored.sort();
    ignored.dedup();
    if !ignored.is_empty() {
        warnings.push(
            Diagnostic::warning(
                "model.svg_ignored",
                format!(
                    "parts of the drawing are left out, only filled areas become the model: {}",
                    ignored.join(", ")
                ),
            )
            .with("elements", ignored.join(" ")),
        );
    }
    if shapes.is_empty() || height.is_nan() || height <= 0.0 {
        return Err(Diagnostic::error(
            "model.no_triangles",
            "the SVG drawing has no filled area to make a model from",
        ));
    }
    Ok(primitives::extrude_shapes(&shapes, height))
}

/// The transform from the user units of the root `svg` element to
/// millimetres: its `width` and `height` over its `viewBox`, or CSS pixels.
fn size(element: &BytesStart<'_>) -> Matrix {
    let [width, height, view] = attributes(element, ["width", "height", "viewBox"]);
    let view = view
        .map(|v| numbers(&v))
        .filter(|v| v.len() == 4 && v[2] > 0.0 && v[3] > 0.0);
    let (width, height) = (
        width.and_then(|w| length(&w)),
        height.and_then(|h| length(&h)),
    );
    match view {
        Some(v) => {
            let sx = width.map_or(PIXEL, |w| w / v[2]);
            let sy = height.map_or(sx, |h| h / v[3]);
            let sx = if width.is_none() && height.is_some() {
                sy
            } else {
                sx
            };
            [sx, 0.0, 0.0, sy, -v[0] * sx, -v[1] * sy]
        }
        None => [PIXEL, 0.0, 0.0, PIXEL, 0.0, 0.0],
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use std::f64::consts::PI;

    fn read(svg: &str) -> (Mesh, Diagnostics) {
        let mut warnings = Diagnostics::new();
        let mesh = parse_svg_with_height(svg.as_bytes(), 1.0, &mut warnings).unwrap();
        assert_eq!(mesh.open_edge_count(), 0, "{svg}");
        (mesh, warnings)
    }

    #[test]
    fn shapes_paths_and_units() {
        let millimetres = "width=\"100mm\" height=\"100mm\" viewBox=\"0 0 100 100\"";
        // A square with a square hole, both as paths, the hole by
        // even-odd and relative commands.
        let (mesh, warnings) = read(&format!(
            "<svg xmlns=\"http://www.w3.org/2000/svg\" {millimetres}><path fill-rule=\"evenodd\" d=\"M0,0 H10 V10 H0 Z m2 2 h6 v6 h-6 z\"/><line x1=\"0\" y1=\"0\" x2=\"5\" y2=\"5\"/></svg>"
        ));
        assert!((mesh.volume() - 64.0).abs() < 1e-6, "{}", mesh.volume());
        assert_eq!(warnings.codes(), ["model.svg_ignored"]);
        // The same square drawn twice the same way fills once (non-zero).
        let (mesh, _) = read(&format!(
            "<svg {millimetres}><path d=\"M0 0L10 0L10 10L0 10zM0 0L10 0L10 10L0 10z\"/></svg>"
        ));
        assert!((mesh.volume() - 100.0).abs() < 1e-6);
        // A rect moved and scaled by a group, a circle, a polygon; a
        // shape without fill is left out.
        let (mesh, _) = read(&format!(
            "<svg {millimetres}><g transform=\"translate(20 0) scale(2)\"><rect x=\"0\" y=\"0\" width=\"5\" height=\"5\"/></g><circle cx=\"60\" cy=\"60\" r=\"5\"/><polygon points=\"80,0 90,0 80,10\"/><rect width=\"9\" height=\"9\" style=\"fill:none\"/></svg>"
        ));
        let circle = 0.5 * 48.0 * 25.0 * (TAU / 48.0).sin();
        assert!(
            (mesh.volume() - (100.0 + circle + 50.0)).abs() < 1e-4,
            "{}",
            mesh.volume()
        );
        // Without a size, user units are pixels.
        let (mesh, _) = read("<svg><rect width=\"96\" height=\"96\"/></svg>");
        assert!((mesh.volume() - 25.4 * 25.4).abs() < 1e-6);
        // Curves and arcs: a half disc by an arc and a cubic, close to
        // their true areas.
        let (mesh, _) = read(&format!(
            "<svg {millimetres}><path d=\"M0 0 A10 10 0 0 1 20 0 Z\"/><path d=\"M30 0 C30 10 40 10 40 0 Z\"/></svg>"
        ));
        // The cubic encloses 60 (the integral of y dx over the curve).
        let expected = PI * 50.0 + 60.0;
        assert!(
            (mesh.volume() - expected).abs() < 1.5,
            "{} {expected}",
            mesh.volume()
        );
    }

    #[test]
    fn numbers_as_svg_writes_them() {
        assert_eq!(numbers("1.5.5-2e1,3"), [1.5, 0.5, -20.0, 3.0]);
        let t = transform("rotate(90 10 10)");
        let p = apply(&t, [20.0, 10.0]);
        assert!((p[0] - 10.0).abs() < 1e-12 && (p[1] - 20.0).abs() < 1e-12);
        let mut s = Scanner::new("a5 5 0 105 5");
        assert_eq!(s.command(), Some(b'a'));
        let read: Vec<f64> = (0..3).filter_map(|_| s.number()).collect();
        assert_eq!(read, [5.0, 5.0, 0.0]);
        assert_eq!((s.flag(), s.flag()), (Some(true), Some(false)));
    }

    #[test]
    fn broken_drawings_give_model_codes() {
        let mut warnings = Diagnostics::new();
        let empty = parse_svg(b"<svg><text>hi</text></svg>", &mut warnings);
        assert_eq!(empty.unwrap_err().code, "model.no_triangles");
        assert_eq!(warnings.codes(), ["model.svg_ignored"]);
        let broken = parse_svg(
            b"<svg><path d=\"M0 0 L5 0 L5 5\"></svg>",
            &mut Diagnostics::new(),
        );
        assert_eq!(broken.unwrap_err().code, "model.xml");
        let original = b"<svg width=\"10mm\" height=\"10mm\" viewBox=\"0 0 10 10\"><path d=\"M0 0 C1 2 3 4 5 5 A2 3 10 1 0 9 9 Q 1 1 2 2 T 3 3 S 4 4 5 5 z\" transform=\"matrix(1 0 0 1 2 2)\"/><circle cx=\"5\" cy=\"5\" r=\"3\"/></svg>";
        let mut state = 5;
        for _ in 0..300 {
            if let Ok(mesh) = parse_svg(
                &crate::mutate(original, &mut state),
                &mut Diagnostics::new(),
            ) {
                assert!(mesh.vertices.iter().flatten().all(|c| c.is_finite()));
            }
        }
    }
}
