//! Partly painted triangles, split as their paint code says. Ported from Orca Slicer (AGPL-3.0), src/libslic3r/TriangleSelector.cpp (`perform_split`, `deserialize`), commit 73b509bae6e2c43388be1c17ec69117b35bbc3fa.

use std::collections::HashMap;

/// Whose paint codes: they differ in the states from 17 on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Codes {
    /// Orca Slicer and Bambu Studio (`paint_color` and the like), which
    /// write the states from 18 on in further four bits after 15.
    Orca,
    /// PrusaSlicer (`mmu_segmentation` and the like), which since version
    /// 2.9.6 writes the states 17 to 255 in eight bits of their own.
    Prusa,
}

/// The state of a triangle that is not split, whose first four bits are
/// `node`; `next` gives the following ones. None if they are missing or the
/// state is none the slicer has.
// The long states of PrusaSlicer are taken from it (AGPL-3.0),
// src/libslic3r/TriangleSelector.cpp, `decode_leaf_state`, version 2.9.8,
// commit 9d6d12461f0ac466fa3f923a266a6ba818ef464a; those of Orca Slicer and
// Bambu Studio from Bambu Studio (AGPL-3.0), the same file, `deserialize`,
// version 02.09.02.62, commit 23a33758933e712c6041e1f8f135f7d6b50004aa.
// Orca Slicer 2.5.5 writes the same up to its last state, 32.
pub(crate) fn leaf_state(
    node: u32,
    codes: Codes,
    mut next: impl FnMut() -> Option<u32>,
) -> Option<u32> {
    if node >> 2 != 3 {
        return Some(node >> 2);
    }
    let state = match (next()?, codes) {
        (0b1110, Codes::Prusa) => {
            let low = next()?;
            17 + (low | next()? << 4)
        }
        (mut more, Codes::Orca) => {
            let mut state = 3;
            while more == 0b1111 {
                state += 15;
                more = next()?;
            }
            state + more
        }
        (more, Codes::Prusa) => 3 + more,
    };
    (state <= 255).then_some(state)
}

/// Midpoint cache: key is the edge's vertex indices, smaller first.
pub(crate) type Midpoints = HashMap<(u32, u32), u32>;

/// The index of the vertex in the middle of edge a-b, added to `vertices` if it is new.
pub(crate) fn midpoint(
    a: u32,
    b: u32,
    vertices: &mut Vec<[f64; 3]>,
    midpoints: &mut Midpoints,
) -> u32 {
    let key = if a < b { (a, b) } else { (b, a) };
    if let Some(&m) = midpoints.get(&key) {
        return m;
    }
    let (va, vb) = (vertices[a as usize], vertices[b as usize]);
    let m = [
        (va[0] + vb[0]) * 0.5,
        (va[1] + vb[1]) * 0.5,
        (va[2] + vb[2]) * 0.5,
    ];
    let idx = vertices.len() as u32;
    vertices.push(m);
    midpoints.insert(key, idx);
    idx
}

/// The leaves of the paint code of a triangle: corners and state. None for a code that cannot be read.
pub(crate) fn split(
    code: &str,
    codes: Codes,
    corners: [u32; 3],
    vertices: &mut Vec<[f64; 3]>,
    midpoints: &mut Midpoints,
) -> Option<Vec<([u32; 3], u32)>> {
    let mut nibbles: Vec<u8> = Vec::with_capacity(code.len());
    for ch in code.chars().rev() {
        nibbles.push(ch.to_digit(16)? as u8);
    }
    let mut pos = 0usize;
    let mut out = Vec::new();
    node(
        &nibbles, codes, &mut pos, corners, 0, vertices, midpoints, &mut out,
    )?;
    Some(out)
}

/// Reads one node (and its subtrees) from `nibbles` at `pos`, appending leaves to `out`.
#[allow(clippy::too_many_arguments)]
fn node(
    nibbles: &[u8],
    codes: Codes,
    pos: &mut usize,
    c: [u32; 3],
    depth: u32,
    vertices: &mut Vec<[f64; 3]>,
    midpoints: &mut Midpoints,
    out: &mut Vec<([u32; 3], u32)>,
) -> Option<()> {
    if depth > 32 {
        return None;
    }
    let n = *nibbles.get(*pos)?;
    *pos += 1;
    let sides = n & 3;
    let special = n >> 2;
    if sides == 0 {
        let state = leaf_state(u32::from(n), codes, || {
            let next = *nibbles.get(*pos)?;
            *pos += 1;
            Some(u32::from(next))
        })?;
        out.push((c, state));
        return Some(());
    }
    if special >= 3 || (sides == 3 && special != 0) {
        return None;
    }
    let s = special as usize;
    let v = [c[s], c[(s + 1) % 3], c[(s + 2) % 3]];
    let children: Vec<[u32; 3]> = match sides {
        1 => {
            let m = midpoint(v[2], v[1], vertices, midpoints);
            vec![[v[0], v[1], m], [m, v[2], v[0]]]
        }
        2 => {
            let a = midpoint(v[1], v[0], vertices, midpoints);
            let b = midpoint(v[0], v[2], vertices, midpoints);
            vec![[v[0], a, b], [a, v[1], b], [v[1], v[2], b]]
        }
        _ => {
            let a = midpoint(v[1], v[0], vertices, midpoints);
            let b = midpoint(v[2], v[1], vertices, midpoints);
            let d = midpoint(v[0], v[2], vertices, midpoints);
            vec![[v[0], a, d], [a, v[1], b], [b, v[2], d], [a, b, d]]
        }
    };
    for child in children.into_iter().rev() {
        node(
            nibbles,
            codes,
            pos,
            child,
            depth + 1,
            vertices,
            midpoints,
            out,
        )?;
    }
    Some(())
}

/// Splits every triangle that has a midpoint of `midpoints` on one of its edges, so that no edge ends in the middle of a neighbour's. `of` carries the data of each triangle and is copied to the halves.
pub(crate) fn close_gaps<T: Clone>(
    triangles: &mut Vec<[u32; 3]>,
    of: &mut Vec<T>,
    midpoints: &Midpoints,
) {
    let mut i = 0usize;
    while i < triangles.len() {
        let [a, b, c] = triangles[i];
        let edges = [(a, b, c), (b, c, a), (c, a, b)];
        let mut hit = None;
        for (p, q, r) in edges {
            let key = if p < q { (p, q) } else { (q, p) };
            if let Some(&m) = midpoints.get(&key) {
                hit = Some((p, q, r, m));
                break;
            }
        }
        match hit {
            Some((p, q, r, m)) => {
                triangles[i] = [p, m, r];
                triangles.push([m, q, r]);
                let data = of[i].clone();
                of.push(data);
            }
            None => i += 1,
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    /// A unit triangle with three vertices.
    fn tri() -> (Vec<[f64; 3]>, Midpoints) {
        (
            vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
            Midpoints::new(),
        )
    }

    #[test]
    fn single_leaves() {
        let (mut v, mut m) = tri();
        let r = split("4", Codes::Orca, [0, 1, 2], &mut v, &mut m).unwrap();
        assert_eq!(r, vec![([0, 1, 2], 1)]);
        let r = split("8", Codes::Orca, [0, 1, 2], &mut v, &mut m).unwrap();
        assert_eq!(r, vec![([0, 1, 2], 2)]);
        let r = split("0C", Codes::Orca, [0, 1, 2], &mut v, &mut m).unwrap();
        assert_eq!(r, vec![([0, 1, 2], 3)]);
    }

    #[test]
    fn one_split_side() {
        let (mut v, mut m) = tri();
        let r = split("841", Codes::Orca, [0, 1, 2], &mut v, &mut m).unwrap();
        assert_eq!(r.len(), 2);
        assert_eq!(v.len(), 4);
        let mid = 3;
        assert_eq!(r[0], ([mid, 2, 0], 1));
        assert_eq!(r[1], ([0, 1, mid], 2));
    }

    #[test]
    fn long_states_of_prusaslicer() {
        // Split on three sides; the third part read has state 18.
        let code = "401EC443";
        let (mut v, mut m) = tri();
        let r = split(code, Codes::Prusa, [0, 1, 2], &mut v, &mut m).unwrap();
        let states: Vec<u32> = r.iter().map(|leaf| leaf.1).collect();
        assert_eq!(states, [1, 1, 18, 1]);
        // To Orca Slicer the same bits are state 17 and then a part split
        // on one side, so the codes must not be mixed up.
        let (mut v, mut m) = tri();
        let r = split(code, Codes::Orca, [0, 1, 2], &mut v, &mut m).unwrap();
        let states: Vec<u32> = r.iter().map(|leaf| leaf.1).collect();
        assert_eq!(states, [1, 1, 17, 0, 1]);
        // There E is state 17 by itself.
        let r = split("4EC443", Codes::Orca, [0, 1, 2], &mut v, &mut m).unwrap();
        let states: Vec<u32> = r.iter().map(|leaf| leaf.1).collect();
        assert_eq!(states, [1, 1, 17, 1]);
    }

    #[test]
    fn long_states_of_orca_slicer() {
        // Split on three sides; the third part read has state 19.
        let (mut v, mut m) = tri();
        let r = split("41FC443", Codes::Orca, [0, 1, 2], &mut v, &mut m).unwrap();
        let states: Vec<u32> = r.iter().map(|leaf| leaf.1).collect();
        assert_eq!(states, [1, 1, 19, 1]);
    }

    #[test]
    fn truncated_is_none() {
        let (mut v, mut m) = tri();
        assert!(split("3", Codes::Orca, [0, 1, 2], &mut v, &mut m).is_none());
    }

    #[test]
    fn gaps_are_closed() {
        let mut v = vec![
            [0.0, 0.0, 0.0],
            [1.0, 0.0, 0.0],
            [0.0, 1.0, 0.0],
            [1.0, 1.0, 0.0],
        ];
        let mut m = Midpoints::new();
        let mid = midpoint(1, 2, &mut v, &mut m);
        let mut tris = vec![[0, 1, 2], [1, 3, 2]];
        let mut of = vec![10u32, 20u32];
        close_gaps(&mut tris, &mut of, &m);
        assert_eq!(tris.len(), 4);
        assert_eq!(of.len(), 4);
        assert_eq!(of[0], 10);
        assert_eq!(of[1], 20);
        assert_eq!(of[2], 10);
        assert_eq!(of[3], 20);
        for t in &tris {
            for (p, q) in [(t[0], t[1]), (t[1], t[2]), (t[2], t[0])] {
                let key = if p < q { (p, q) } else { (q, p) };
                assert!(!m.contains_key(&key) || p == mid || q == mid);
            }
        }
    }
}
