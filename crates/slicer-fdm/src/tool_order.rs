//! The order in which the extruders print a layer. The cyclic order and the first layer sequence follow Orca Slicer (AGPL-3.0), src/libslic3r/GCode/ToolOrdering.cpp (`parse_cyclic_order`, `reorder_extruders_for_minimum_flush_volume`), commit 73b509bae6e2c43388be1c17ec69117b35bbc3fa.

use slicer_profiles::{Settings, ToolchangeOrdering};

/// The order in which the extruders print a layer.
#[derive(Debug, Clone, Default)]
pub(crate) struct ToolOrder {
    /// Use the same sequence on every layer.
    pub cyclic: bool,
    /// The cyclic sequence, extruders from 0; those it does not name follow in ascending order.
    pub sequence: Vec<u32>,
    /// Whether the cyclic sequence holds on the first layer too.
    pub cyclic_first_layer: bool,
    /// The sequence of the first layer, extruders from 0; empty for none.
    pub first_layer: Vec<u32>,
}

/// "3, 2,1" (numbers from 1) -> [2,1,0]; entries that are not numbers from 1 to `count`, and repeats, are dropped.
pub(crate) fn parse_extruders(text: &str, count: u32) -> Vec<u32> {
    let mut out: Vec<u32> = Vec::new();
    for part in text.split(',') {
        let Ok(n) = part.trim().parse::<u32>() else {
            continue;
        };
        if n == 0 || n > count {
            continue;
        }
        let e = n - 1;
        if !out.contains(&e) {
            out.push(e);
        }
    }
    out
}

impl ToolOrder {
    /// The order the settings ask for.
    pub(crate) fn new(settings: &Settings) -> Self {
        let parse = |text| parse_extruders(text, settings.extruder_count);
        Self {
            cyclic: settings.toolchange_ordering == ToolchangeOrdering::Cyclic,
            sequence: parse(&settings.toolchange_cyclic_order),
            cyclic_first_layer: settings.toolchange_cyclic_first_layer,
            first_layer: parse(&settings.first_layer_print_sequence),
        }
    }

    /// The extruders of `layer` (each once, in any order) as they print layer `index` (0 is the first), when `tool` is in the nozzle and `flush[from][to]` is the purge volume of a change.
    pub(crate) fn order(
        &self,
        index: usize,
        layer: Vec<u32>,
        tool: u32,
        flush: &[Vec<f64>],
    ) -> Vec<u32> {
        if index == 0 && !self.first_layer.is_empty() {
            let mut order = layer;
            order.sort_by_key(|e| {
                self.first_layer
                    .iter()
                    .position(|f| f == e)
                    .unwrap_or(usize::MAX)
            });
            return order;
        }
        if self.cyclic && (index > 0 || self.cyclic_first_layer) {
            let mut order = layer;
            order.sort_unstable();
            order.sort_by_key(|e| {
                self.sequence
                    .iter()
                    .position(|s| s == e)
                    .unwrap_or(usize::MAX)
            });
            return order;
        }
        by_least_purge(layer, tool, flush)
    }
}

/// The default order: start with the extruder in the nozzle, then always the one with the least purge volume.
pub(crate) fn by_least_purge(mut order: Vec<u32>, tool: u32, flush: &[Vec<f64>]) -> Vec<u32> {
    let purge = |from: u32, to: u32| {
        let row = flush.get(from as usize);
        row.and_then(|row| row.get(to as usize))
            .copied()
            .unwrap_or(0.0)
    };
    let mut out = Vec::with_capacity(order.len());
    let mut at = tool;
    if let Some(i) = order.iter().position(|&e| e == tool) {
        out.push(order.remove(i));
    }
    while !order.is_empty() {
        let mut next = 0;
        for (i, &e) in order.iter().enumerate() {
            if purge(at, e) < purge(at, order[next]) {
                next = i;
            }
        }
        at = order.remove(next);
        out.push(at);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_extruders() {
        assert_eq!(parse_extruders("3, 2,x,2,9,1", 4), vec![2, 1, 0]);
    }

    #[test]
    fn default_starts_with_tool() {
        let o = ToolOrder::default();
        assert_eq!(o.order(0, vec![0, 1, 2], 2, &[]), vec![2, 0, 1]);
    }

    #[test]
    fn cyclic_empty_sequence() {
        let o = ToolOrder {
            cyclic: true,
            ..ToolOrder::default()
        };
        assert_eq!(o.order(1, vec![2, 0, 1], 2, &[]), vec![0, 1, 2]);
        assert_eq!(o.order(0, vec![0, 1, 2], 2, &[]), vec![2, 0, 1]);
    }

    #[test]
    fn cyclic_sequence() {
        let o = ToolOrder {
            cyclic: true,
            sequence: vec![2, 0],
            ..ToolOrder::default()
        };
        assert_eq!(o.order(1, vec![0, 1, 2, 3], 0, &[]), vec![2, 0, 1, 3]);
    }

    #[test]
    fn first_layer_only() {
        let o = ToolOrder {
            first_layer: vec![1],
            ..ToolOrder::default()
        };
        assert_eq!(o.order(0, vec![0, 1, 2], 0, &[]), vec![1, 0, 2]);
        assert_eq!(o.order(1, vec![0, 1, 2], 0, &[]), vec![0, 1, 2]);
    }
}
