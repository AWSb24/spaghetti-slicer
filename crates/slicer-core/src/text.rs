//! Text as a mesh, drawn with a built-in 5 by 7 pixel font of our own design.
//!
//! Every character is a pattern of lit pixels on a grid of five columns and
//! seven rows. Each lit pixel becomes a square that is united with its
//! neighbours, so that the letters of a word are one flat area with holes
//! where the glyphs have them; [`text_mesh`] extrudes that area along Z.
//!
//! The font is part of the code: no file is read, nothing is linked in.

use crate::mesh::Mesh;
use crate::polygon::{Shapes, union};
use crate::primitives::extrude_shapes;

/// Columns of one glyph.
const COLUMNS: usize = 5;
/// Rows of one glyph, counted from the top down.
const ROWS: usize = 7;

/// Distance in pixels between the left edges of two characters: five columns
/// of glyph plus a gap of one pixel.
const CHAR_STEP: usize = COLUMNS + 1;
/// Distance in pixels between the tops of two lines: seven rows of glyph
/// plus two rows of space between the lines.
const LINE_STEP: usize = ROWS + 2;

/// The font: each character with its seven rows, top row first.
///
/// A row is a five-bit number, bit 4 is the leftmost column and bit 0 the
/// rightmost one, so `0b01110` lights up the three middle columns. Every
/// glyph has at least one lit pixel; the space is empty.
const GLYPHS: &[(char, [u8; 7])] = &[
    (
        ' ',
        [
            0b00000, 0b00000, 0b00000, 0b00000, 0b00000, 0b00000, 0b00000,
        ],
    ),
    (
        'A',
        [
            0b01110, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001,
        ],
    ),
    (
        'B',
        [
            0b11110, 0b10001, 0b10001, 0b11110, 0b10001, 0b10001, 0b11110,
        ],
    ),
    (
        'C',
        [
            0b01110, 0b10001, 0b10000, 0b10000, 0b10000, 0b10001, 0b01110,
        ],
    ),
    (
        'D',
        [
            0b11110, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b11110,
        ],
    ),
    (
        'E',
        [
            0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b11111,
        ],
    ),
    (
        'F',
        [
            0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b10000,
        ],
    ),
    (
        'G',
        [
            0b01110, 0b10001, 0b10000, 0b10111, 0b10001, 0b10001, 0b01111,
        ],
    ),
    (
        'H',
        [
            0b10001, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001,
        ],
    ),
    (
        'I',
        [
            0b11111, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b11111,
        ],
    ),
    (
        'J',
        [
            0b00111, 0b00010, 0b00010, 0b00010, 0b00010, 0b10010, 0b01100,
        ],
    ),
    (
        'K',
        [
            0b10001, 0b10010, 0b10100, 0b11000, 0b10100, 0b10010, 0b10001,
        ],
    ),
    (
        'L',
        [
            0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b11111,
        ],
    ),
    (
        'M',
        [
            0b10001, 0b11011, 0b10101, 0b10101, 0b10001, 0b10001, 0b10001,
        ],
    ),
    (
        'N',
        [
            0b10001, 0b11001, 0b10101, 0b10011, 0b10001, 0b10001, 0b10001,
        ],
    ),
    (
        'O',
        [
            0b01110, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110,
        ],
    ),
    (
        'P',
        [
            0b11110, 0b10001, 0b10001, 0b11110, 0b10000, 0b10000, 0b10000,
        ],
    ),
    (
        'Q',
        [
            0b01110, 0b10001, 0b10001, 0b10001, 0b10101, 0b10010, 0b01101,
        ],
    ),
    (
        'R',
        [
            0b11110, 0b10001, 0b10001, 0b11110, 0b10100, 0b10010, 0b10001,
        ],
    ),
    (
        'S',
        [
            0b01111, 0b10000, 0b10000, 0b01110, 0b00001, 0b00001, 0b11110,
        ],
    ),
    (
        'T',
        [
            0b11111, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100,
        ],
    ),
    (
        'U',
        [
            0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110,
        ],
    ),
    (
        'V',
        [
            0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01010, 0b00100,
        ],
    ),
    (
        'W',
        [
            0b10001, 0b10001, 0b10001, 0b10101, 0b10101, 0b11011, 0b10001,
        ],
    ),
    (
        'X',
        [
            0b10001, 0b10001, 0b01010, 0b00100, 0b01010, 0b10001, 0b10001,
        ],
    ),
    (
        'Y',
        [
            0b10001, 0b10001, 0b01010, 0b00100, 0b00100, 0b00100, 0b00100,
        ],
    ),
    (
        'Z',
        [
            0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b10000, 0b11111,
        ],
    ),
    (
        '0',
        [
            0b01110, 0b10001, 0b10011, 0b10101, 0b11001, 0b10001, 0b01110,
        ],
    ),
    (
        '1',
        [
            0b00100, 0b01100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110,
        ],
    ),
    (
        '2',
        [
            0b01110, 0b10001, 0b00001, 0b00010, 0b00100, 0b01000, 0b11111,
        ],
    ),
    (
        '3',
        [
            0b11110, 0b00001, 0b00001, 0b01110, 0b00001, 0b00001, 0b11110,
        ],
    ),
    (
        '4',
        [
            0b00010, 0b00110, 0b01010, 0b10010, 0b11111, 0b00010, 0b00010,
        ],
    ),
    (
        '5',
        [
            0b11111, 0b10000, 0b11110, 0b00001, 0b00001, 0b10001, 0b01110,
        ],
    ),
    (
        '6',
        [
            0b00110, 0b01000, 0b10000, 0b11110, 0b10001, 0b10001, 0b01110,
        ],
    ),
    (
        '7',
        [
            0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b01000, 0b01000,
        ],
    ),
    (
        '8',
        [
            0b01110, 0b10001, 0b10001, 0b01110, 0b10001, 0b10001, 0b01110,
        ],
    ),
    (
        '9',
        [
            0b01110, 0b10001, 0b10001, 0b01111, 0b00001, 0b00010, 0b01100,
        ],
    ),
    (
        '-',
        [
            0b00000, 0b00000, 0b00000, 0b11111, 0b00000, 0b00000, 0b00000,
        ],
    ),
    (
        '.',
        [
            0b00000, 0b00000, 0b00000, 0b00000, 0b00000, 0b00100, 0b00100,
        ],
    ),
    (
        ',',
        [
            0b00000, 0b00000, 0b00000, 0b00000, 0b00100, 0b00100, 0b01000,
        ],
    ),
    (
        ':',
        [
            0b00000, 0b00100, 0b00100, 0b00000, 0b00100, 0b00100, 0b00000,
        ],
    ),
    (
        '!',
        [
            0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00000, 0b00100,
        ],
    ),
    (
        '?',
        [
            0b01110, 0b10001, 0b00001, 0b00010, 0b00100, 0b00000, 0b00100,
        ],
    ),
    (
        '+',
        [
            0b00000, 0b00100, 0b00100, 0b11111, 0b00100, 0b00100, 0b00000,
        ],
    ),
    (
        '/',
        [
            0b00001, 0b00001, 0b00010, 0b00100, 0b01000, 0b10000, 0b10000,
        ],
    ),
    (
        '_',
        [
            0b00000, 0b00000, 0b00000, 0b00000, 0b00000, 0b00000, 0b11111,
        ],
    ),
    (
        '#',
        [
            0b01010, 0b01010, 0b11111, 0b01010, 0b11111, 0b01010, 0b01010,
        ],
    ),
];

/// The rows of `character`; unknown characters come back as an empty
/// pattern, which reads like a space.
fn glyph(character: char) -> [u8; ROWS] {
    GLYPHS
        .iter()
        .find(|(known, _)| *known == character)
        .map_or([0; ROWS], |(_, rows)| *rows)
}

/// Whether `column` of `row` is lit, counting columns from the left.
fn lit(row: u8, column: usize) -> bool {
    row & (1u8 << (COLUMNS - 1 - column)) != 0
}

/// The flat area covered by `text`: one square of `pixel` millimetres per
/// lit pixel of the font, neighbours united into one area.
///
/// Letters are drawn in the XY plane, the first line at the top, with
/// `pixel` millimetres per font pixel and one font pixel of space between
/// characters; `\n` starts a new line two font pixels further down than the
/// rows of the line before. Lowercase letters are drawn as the uppercase
/// ones, characters the font does not know as a space. The result is moved
/// so that it starts at zero in both axes and lies in the first quadrant.
///
/// Empty text, text of spaces only and a `pixel` that is not positive give
/// an empty result.
pub fn text_shapes(text: &str, pixel: f64) -> Shapes {
    if !pixel.is_finite() || pixel <= 0.0 {
        return Vec::new();
    }
    let mut shapes: Shapes = Vec::new();
    for (line_index, line) in text.to_ascii_uppercase().split('\n').enumerate() {
        for (character_index, character) in line.chars().enumerate() {
            for (row, value) in glyph(character).iter().enumerate() {
                for column in (0..COLUMNS).filter(|&column| lit(*value, column)) {
                    let left = (CHAR_STEP * character_index + column) as f64 * pixel;
                    let top = -((LINE_STEP * line_index + row) as f64) * pixel;
                    let square: Shapes = vec![vec![vec![
                        [left, top - pixel],
                        [left + pixel, top - pixel],
                        [left + pixel, top],
                        [left, top],
                    ]]];
                    shapes = union(&shapes, &square);
                }
            }
        }
    }
    shift_to_origin(shapes)
}

/// Moves `shapes` so that the smallest x and the smallest y of all their
/// points lie at zero. Shapes without any point disappear.
fn shift_to_origin(mut shapes: Shapes) -> Shapes {
    let mut lowest = [f64::INFINITY; 2];
    for point in shapes.iter().flatten().flatten() {
        for (low, value) in lowest.iter_mut().zip(point) {
            *low = low.min(*value);
        }
    }
    if !lowest.iter().all(|low| low.is_finite()) {
        return Vec::new();
    }
    for point in shapes.iter_mut().flatten().flatten() {
        for (coordinate, low) in point.iter_mut().zip(lowest) {
            *coordinate -= low;
        }
    }
    shapes
}

/// The text as a solid: the area of [`text_shapes`] extruded from z 0 to
/// `depth` millimetres.
///
/// Empty text gives an empty mesh.
pub fn text_mesh(text: &str, pixel: f64, depth: f64) -> Mesh {
    let shapes = text_shapes(text, pixel);
    if shapes.is_empty() {
        return Mesh::default();
    }
    extrude_shapes(&shapes, depth)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use crate::polygon::area;

    /// Smallest and largest corner of the bounding box of all points.
    fn extent(shapes: &Shapes) -> ([f64; 2], [f64; 2]) {
        let start = ([f64::INFINITY; 2], [f64::NEG_INFINITY; 2]);
        shapes
            .iter()
            .flatten()
            .flatten()
            .fold(start, |(mut low, mut high), point| {
                for axis in 0..2 {
                    low[axis] = low[axis].min(point[axis]);
                    high[axis] = high[axis].max(point[axis]);
                }
                (low, high)
            })
    }

    /// Lit pixels of a glyph.
    fn pixels(character: char) -> u32 {
        GLYPHS
            .iter()
            .find(|(known, _)| *known == character)
            .unwrap()
            .1
            .iter()
            .map(|row| row.count_ones())
            .sum()
    }

    /// A glyph as seven lines of `#` and `.`, to be read by eye.
    fn picture(character: char) -> Vec<String> {
        let rows = GLYPHS
            .iter()
            .find(|(known, _)| *known == character)
            .unwrap()
            .1;
        rows.iter()
            .map(|row| {
                (0..COLUMNS)
                    .map(|column| if lit(*row, column) { '#' } else { '.' })
                    .collect()
            })
            .collect()
    }

    fn expected(lines: [&str; 7]) -> Vec<String> {
        lines.iter().map(|line| (*line).to_string()).collect()
    }

    #[test]
    fn glyphs_are_five_bits_wide_unique_and_not_empty() {
        for (index, (character, rows)) in GLYPHS.iter().enumerate() {
            for row in rows {
                assert!(*row < 32, "{character:?} is wider than five bits");
            }
            if *character == ' ' {
                assert!(rows.iter().all(|row| *row == 0), "space is not empty");
            } else {
                assert!(
                    rows.iter().any(|row| *row != 0),
                    "{character:?} has no lit pixel"
                );
            }
            assert!(
                GLYPHS[index + 1..]
                    .iter()
                    .all(|(other, _)| other != character),
                "{character:?} appears twice"
            );
        }
        // Every character the font promises is there.
        for character in ('A'..='Z')
            .chain('0'..='9')
            .chain([' ', '-', '.', ',', ':', '!', '?', '+', '/', '_', '#'])
        {
            assert!(
                GLYPHS.iter().any(|(known, _)| *known == character),
                "{character:?} is missing"
            );
        }
    }

    #[test]
    fn one_letter_covers_one_square_per_pixel() {
        let shapes = text_shapes("I", 1.0);
        assert_eq!(pixels('I'), 15);
        assert!((area(&shapes) - f64::from(pixels('I'))).abs() < 1e-6);
        let (low, high) = extent(&shapes);
        assert_eq!(low, [0.0, 0.0]);
        assert_eq!(high, [5.0, 7.0]);
    }

    #[test]
    fn a_second_letter_doubles_the_area_and_moves_six_pixels_right() {
        let one = area(&text_shapes("I", 1.0));
        let both = text_shapes("II", 1.0);
        assert!((area(&both) - 2.0 * one).abs() < 1e-6);
        let (low, high) = extent(&both);
        assert_eq!(low, [0.0, 0.0]);
        assert_eq!(high, [11.0, 7.0]);
    }

    #[test]
    fn lowercase_is_drawn_as_uppercase() {
        let upper = area(&text_shapes("I", 1.0));
        let lower = area(&text_shapes("i", 1.0));
        assert!((upper - lower).abs() < 1e-9);
    }

    #[test]
    fn the_mesh_is_extruded_from_zero_to_depth() {
        let mesh = text_mesh("A", 0.5, 1.0);
        let (low, high) = mesh.bounds().unwrap();
        assert_eq!(low[2], 0.0);
        assert_eq!(high[2], 1.0);
        assert_eq!(mesh.open_edge_count(), 0);
        let volume = area(&text_shapes("A", 0.5));
        assert!((mesh.signed_volume() - volume).abs() < 1e-6);
    }

    #[test]
    fn empty_text_and_empty_pixels_give_nothing() {
        assert!(text_shapes("", 1.0).is_empty());
        assert!(text_shapes("A", 0.0).is_empty());
        assert!(text_shapes("A", -1.0).is_empty());
        assert!(text_shapes("A", f64::NAN).is_empty());
        assert_eq!(text_mesh("", 1.0, 1.0), Mesh::default());
        assert!(text_mesh("A", 0.0, 1.0).triangles.is_empty());
    }

    #[test]
    fn glyphs_read_correctly_as_pictures() {
        assert_eq!(
            picture('A'),
            expected([
                ".###.", "#...#", "#...#", "#####", "#...#", "#...#", "#...#",
            ])
        );
        assert_eq!(
            picture('B'),
            expected([
                "####.", "#...#", "#...#", "####.", "#...#", "#...#", "####.",
            ])
        );
        assert_eq!(
            picture('8'),
            expected([
                ".###.", "#...#", "#...#", ".###.", "#...#", "#...#", ".###.",
            ])
        );
        assert_eq!(
            picture('0'),
            expected([
                ".###.", "#...#", "#..##", "#.#.#", "##..#", "#...#", ".###.",
            ])
        );
    }
}
