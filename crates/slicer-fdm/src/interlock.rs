//! Beam interlocking: where two extruders meet, beams of each reach into the
//! other so that the colours hold together.
//!
//! After the method of Orca Slicer's `InterlockingGenerator` (which has it
//! from CuraEngine, AGPL-3.0-or-later), in
//! `src/libslic3r/Feature/Interlocking/InterlockingGenerator.cpp` of the
//! Orca Slicer commit `73b509bae6e2c43388be1c17ec69117b35bbc3fa`: the plate
//! is cut into cells two beam widths wide and high enough for two beam
//! layers; in every cell near the boundary of both regions, one region takes
//! one half of the cell as a beam and the other region the other half, and
//! on the next beam layer the beams run across. Not taken over: Orca's
//! treatment of thin strips near the outside of the model (the setting
//! `interlocking_boundary_avoidance` only keeps the structure away from it).

use std::collections::HashSet;

use slicer_core::polygon::{self, Contour, Point, Shapes};

/// What shapes the structure.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Params {
    /// Width of a beam in mm; a cell is twice as wide.
    pub(crate) beam_width: f64,
    /// Direction of the beams, in degrees.
    pub(crate) rotation_deg: f64,
    /// Layers in one beam layer; a cell holds two.
    pub(crate) beam_layers: usize,
    /// How far from the boundary the structure reaches, in cells.
    pub(crate) depth: usize,
    /// How far from the outside no structure is made, in cells.
    pub(crate) avoidance: usize,
}

/// A cell of the grid: column, row and block of layers.
type Cell = (i32, i32, i32);

/// Lets the regions `a` and `b` (what two extruders print on every layer)
/// reach into each other. Both hold one entry per layer.
pub(crate) fn interlock(a: &mut [Shapes], b: &mut [Shapes], params: &Params) {
    let layers = a.len().min(b.len());
    if layers == 0
        || params.beam_layers == 0
        || params.depth == 0
        || !(params.beam_width.is_finite() && params.beam_width > 1e-9)
    {
        return;
    }
    let cell = 2.0 * params.beam_width;
    let cell_layers = 2 * params.beam_layers;
    let angle = params.rotation_deg.to_radians();

    // Everything in the frame turned by the direction of the beams.
    let turned_a: Vec<Shapes> = a.iter().take(layers).map(|s| rotate(s, angle)).collect();
    let turned_b: Vec<Shapes> = b.iter().take(layers).map(|s| rotate(s, angle)).collect();

    // The cells near the boundary of a region, and of both.
    let near_a = dilated(boundary_cells(&turned_a, cell, cell_layers), params.depth);
    let near_b = dilated(boundary_cells(&turned_b, cell, cell_layers), params.depth);
    // Cells below the first block, which the dilation reaches, are left out.
    let mut cells: HashSet<Cell> = (near_a.intersection(&near_b))
        .copied()
        .filter(|&(_, _, block)| block >= 0)
        .collect();
    if cells.is_empty() {
        return;
    }
    if params.avoidance > 0 {
        let whole: Vec<Shapes> = turned_a
            .iter()
            .zip(&turned_b)
            .map(|(x, y)| polygon::union(x, y))
            .collect();
        let air = dilated(boundary_cells(&whole, cell, cell_layers), params.avoidance);
        cells.retain(|c| !air.contains(c));
    }
    if cells.is_empty() {
        return;
    }

    // The beams of every region on every beam layer, turned back.
    let blocks = layers.div_ceil(params.beam_layers);
    let mut beams: [Vec<Vec<Contour>>; 2] = [vec![Vec::new(); blocks], vec![Vec::new(); blocks]];
    for &(column, row, block) in &cells {
        let x0 = f64::from(column) * cell;
        let y0 = f64::from(row) * cell;
        let first_layer = usize::try_from(block).unwrap_or(0) * cell_layers;
        let mut layer = first_layer;
        while layer < first_layer + cell_layers && layer < layers {
            let index = layer / params.beam_layers;
            // The beams run along one axis, and across on the next layer.
            let across = index % 2 == 1;
            for (side, bucket) in beams.iter_mut().enumerate() {
                let (from, to) = if side == 0 {
                    (0.0, 0.5 * cell)
                } else {
                    (0.5 * cell, cell)
                };
                let rect = if across {
                    [
                        [x0, y0 + from],
                        [x0 + cell, y0 + from],
                        [x0 + cell, y0 + to],
                        [x0, y0 + to],
                    ]
                } else {
                    [
                        [x0 + from, y0],
                        [x0 + to, y0],
                        [x0 + to, y0 + cell],
                        [x0 + from, y0 + cell],
                    ]
                };
                if let Some(slot) = bucket.get_mut(index) {
                    slot.push(rect.to_vec());
                }
            }
            layer += params.beam_layers;
        }
    }
    let structure: Vec<[Shapes; 2]> = (0..blocks)
        .map(|block| {
            [0, 1].map(|side| {
                let rects: Vec<Shapes> = beams[side][block]
                    .iter()
                    .map(|rect| vec![vec![rect.clone()]])
                    .collect();
                let merged = rects.into_iter().flatten().collect::<Shapes>();
                rotate(&polygon::union(&merged, &Shapes::new()), -angle)
            })
        })
        .collect();

    for layer in 0..layers {
        let Some([beams_a, beams_b]) = structure.get(layer / params.beam_layers) else {
            continue;
        };
        if beams_a.is_empty() && beams_b.is_empty() {
            continue;
        }
        let (Some(here_a), Some(here_b)) = (a.get(layer), b.get(layer)) else {
            continue;
        };
        let outline = polygon::union(here_a, here_b);
        let new_a = polygon::union(
            &polygon::difference(here_a, beams_b),
            &polygon::intersection(beams_a, &outline),
        );
        let new_b = polygon::union(
            &polygon::difference(here_b, beams_a),
            &polygon::intersection(beams_b, &outline),
        );
        if let Some(slot) = a.get_mut(layer) {
            *slot = new_a;
        }
        if let Some(slot) = b.get_mut(layer) {
            *slot = new_b;
        }
    }
}

/// `shapes` turned about the origin by `angle` radians.
fn rotate(shapes: &Shapes, angle: f64) -> Shapes {
    if angle == 0.0 {
        return shapes.clone();
    }
    let (sin, cos) = angle.sin_cos();
    let turn = |p: &Point| [p[0] * cos - p[1] * sin, p[0] * sin + p[1] * cos];
    shapes
        .iter()
        .map(|shape| {
            shape
                .iter()
                .map(|contour| contour.iter().map(turn).collect())
                .collect()
        })
        .collect()
}

/// The cells that the outline of a region passes through on some layer, and
/// those that a change of its area from one layer to the next covers (the
/// skin).
fn boundary_cells(layers: &[Shapes], cell: f64, cell_layers: usize) -> HashSet<Cell> {
    let mut cells = HashSet::new();
    for (index, shapes) in layers.iter().enumerate() {
        let block = i32::try_from(index / cell_layers).unwrap_or(i32::MAX);
        for contour in shapes.iter().flatten() {
            walk_contour(contour, cell, block, &mut cells);
        }
        // What this layer has and the one below has not, or the other way:
        // the cells of the skin, without slivers narrower than half a cell.
        let below = index.checked_sub(1).and_then(|i| layers.get(i));
        let skin = match below {
            Some(below) => {
                let mut changed = polygon::difference(shapes, below);
                changed.extend(polygon::difference(below, shapes));
                changed
            }
            None => shapes.clone(),
        };
        let opened = polygon::offset(&polygon::offset(&skin, -0.25 * cell), 0.25 * cell);
        fill_cells(&opened, cell, block, &mut cells);
    }
    cells
}

/// Adds the cells that the closed `contour` runs through.
fn walk_contour(contour: &[Point], cell: f64, block: i32, cells: &mut HashSet<Cell>) {
    for (k, &from) in contour.iter().enumerate() {
        let Some(&to) = contour.get((k + 1) % contour.len()) else {
            continue;
        };
        let length = polygon::distance(from, to);
        let steps = (length / (0.5 * cell)).ceil().max(1.0) as usize;
        for step in 0..=steps {
            let t = step as f64 / steps as f64;
            let x = from[0] + t * (to[0] - from[0]);
            let y = from[1] + t * (to[1] - from[1]);
            cells.insert((index_of(x, cell), index_of(y, cell), block));
        }
    }
}

/// Adds the cells whose middle lies inside `shapes` (even-odd).
fn fill_cells(shapes: &Shapes, cell: f64, block: i32, cells: &mut HashSet<Cell>) {
    let edges: Vec<(Point, Point)> = shapes
        .iter()
        .flatten()
        .flat_map(|contour| {
            contour
                .iter()
                .enumerate()
                .filter_map(|(k, &from)| Some((from, *contour.get((k + 1) % contour.len())?)))
        })
        .collect();
    let Some((low, high)) = edges
        .iter()
        .fold(None, |range: Option<(f64, f64)>, (a, b)| {
            let (lo, hi) = (a[1].min(b[1]), a[1].max(b[1]));
            Some(range.map_or((lo, hi), |(l, h)| (l.min(lo), h.max(hi))))
        })
    else {
        return;
    };
    for row in index_of(low, cell)..=index_of(high, cell) {
        let y = (f64::from(row) + 0.5) * cell;
        let mut crossings: Vec<f64> = edges
            .iter()
            .filter(|(a, b)| (a[1] <= y) != (b[1] <= y))
            .map(|(a, b)| a[0] + (y - a[1]) / (b[1] - a[1]) * (b[0] - a[0]))
            .collect();
        crossings.sort_by(f64::total_cmp);
        for &[from, to] in crossings.as_chunks::<2>().0 {
            // A cell is in when its middle is.
            let first = ((from / cell) - 0.5).ceil() as i32;
            let last = ((to / cell) - 0.5).floor() as i32;
            for column in first..=last {
                cells.insert((column, row, block));
            }
        }
    }
}

/// The index of the cell that holds the coordinate `v`.
fn index_of(v: f64, cell: f64) -> i32 {
    (v / cell).floor() as i32
}

/// `cells` and every cell within `radius` cells of one along each axis.
fn dilated(cells: HashSet<Cell>, radius: usize) -> HashSet<Cell> {
    let radius = i32::try_from(radius).unwrap_or(0);
    let mut grown = cells;
    for axis in 0..3 {
        let mut next = HashSet::with_capacity(grown.len() * (2 * radius as usize + 1));
        for &(x, y, z) in &grown {
            for d in -radius..=radius {
                next.insert(match axis {
                    0 => (x + d, y, z),
                    1 => (x, y + d, z),
                    _ => (x, y, z + d),
                });
            }
        }
        grown = next;
    }
    grown
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    /// A box as a region.
    fn region(x0: f64, x1: f64, y0: f64, y1: f64) -> Shapes {
        vec![vec![vec![[x0, y0], [x1, y0], [x1, y1], [x0, y1]]]]
    }

    fn params() -> Params {
        Params {
            beam_width: 0.8,
            rotation_deg: 0.0,
            beam_layers: 2,
            depth: 2,
            avoidance: 0,
        }
    }

    #[test]
    fn two_regions_that_meet_reach_into_each_other() {
        let mut a = vec![region(0.0, 20.0, 0.0, 20.0); 8];
        let mut b = vec![region(20.0, 40.0, 0.0, 20.0); 8];
        interlock(&mut a, &mut b, &params());
        for layer in 0..8 {
            let (area_a, area_b) = (polygon::area(&a[layer]), polygon::area(&b[layer]));
            // Together they still cover the same area, and they do not
            // overlap.
            assert!(
                (area_a + area_b - 800.0).abs() < 1e-3,
                "{layer}: {area_a} {area_b}"
            );
            assert!(polygon::area(&polygon::intersection(&a[layer], &b[layer])) < 1e-3);
            // Each took a piece of the other's side: neither is a box.
            let box_a = region(0.0, 20.0, 0.0, 20.0);
            let changed = polygon::area(&polygon::difference(&a[layer], &box_a));
            assert!(changed > 1.0, "layer {layer}: {changed}");
            // Far from the boundary nothing changes.
            let far = polygon::intersection(&a[layer], &region(0.0, 10.0, 0.0, 20.0));
            assert!((polygon::area(&far) - 200.0).abs() < 1e-3);
        }
    }

    #[test]
    fn the_beams_run_across_on_the_next_beam_layer() {
        let mut a = vec![region(0.0, 20.0, 0.0, 20.0); 4];
        let mut b = vec![region(20.0, 40.0, 0.0, 20.0); 4];
        interlock(&mut a, &mut b, &params());
        // Layers 0 and 1 are one beam layer, 2 and 3 the next.
        assert_eq!(a[0], a[1]);
        assert_eq!(a[2], a[3]);
        assert_ne!(polygon::area(&polygon::difference(&a[0], &a[2])), 0.0);
    }

    #[test]
    fn regions_far_apart_stay_as_they_are() {
        let mut a = vec![region(0.0, 10.0, 0.0, 10.0); 4];
        let mut b = vec![region(60.0, 70.0, 0.0, 10.0); 4];
        let (before_a, before_b) = (a.clone(), b.clone());
        interlock(&mut a, &mut b, &params());
        assert_eq!((a, b), (before_a, before_b));
    }

    #[test]
    fn nothing_is_made_near_the_outside_with_avoidance() {
        let mut free = (
            vec![region(0.0, 4.0, 0.0, 4.0); 4],
            vec![region(4.0, 8.0, 0.0, 4.0); 4],
        );
        let mut kept = free.clone();
        interlock(&mut free.0, &mut free.1, &params());
        interlock(
            &mut kept.0,
            &mut kept.1,
            &Params {
                avoidance: 3,
                ..params()
            },
        );
        // A model of 8 mm is all within three cells (4.8 mm) of the outside.
        let plain = polygon::area(&polygon::difference(
            &kept.0[0],
            &region(0.0, 4.0, 0.0, 4.0),
        ));
        assert!(plain < 1e-6, "{plain}");
        let reached = polygon::area(&polygon::difference(
            &free.0[0],
            &region(0.0, 4.0, 0.0, 4.0),
        ));
        assert!(reached > 0.1, "{reached}");
    }

    #[test]
    fn turned_beams_keep_the_total_area() {
        let mut a = vec![region(0.0, 20.0, 0.0, 20.0); 4];
        let mut b = vec![region(20.0, 40.0, 0.0, 20.0); 4];
        interlock(
            &mut a,
            &mut b,
            &Params {
                rotation_deg: 22.5,
                ..params()
            },
        );
        let total = polygon::area(&a[0]) + polygon::area(&b[0]);
        assert!((total - 800.0).abs() < 1e-2, "{total}");
    }
}
