//! Elevation analysis (`CIV_ELEVATION_ANALYSIS`): the terrain in plan,
//! filled in height bands, with a legend of each band's plan area.
//!
//! Each triangle is cut at the band heights. The edge of a piece along a
//! triangle edge that another triangle shares lies inside its band and is
//! left out; what is left are the contour segments between bands and the
//! edges along the outline of the terrain. Those along an outline meet the
//! outline of another survey across a seam: they are joined where their
//! ends coincide in plan, and split where the end of one lies on the other
//! (a T-junction), so that a band on both sides of a seam is one region,
//! also across a step in height. The edges of a band then chain into
//! rings, counter-clockwise outlines and clockwise holes, and each region
//! (an outline with its holes) is drawn as one solid-fill HATCH: filled in
//! plan in AutoCAD, Civil 3D and Open CAD Studio alike.
//!
//! A band runs from its lower height up to, not including, the next: a
//! flat triangle exactly at a band height lies in the band above it. The
//! first band has no lower bound, the last no upper one.

use std::collections::HashMap;

use ocs_plugin_api::host::codec::entities::{BoundaryEdge, TextHorizontalAlignment, TextVerticalAlignment};
use ocs_plugin_api::host::codec::{Color, EntityType, Handle};

use super::terrein::{Surface, Tin};
use super::{Ctx, Out};
use crate::gis::crs::XY;
use crate::nlcs::LayerSpec;

/// Colours from low (blue) to high (red), as ACI colour indices.
const RAMP: [u8; 9] = [170, 150, 130, 110, 90, 70, 50, 30, 10];

/// Ends of edges along an outline closer than this (metres) are one point.
pub(crate) const WELD_M: f64 = 0.001;

/// A point of a piece: a terrain vertex, or where edge (i, j), i < j,
/// crosses band height `level`.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Key {
    Vertex(u32),
    Cut(u32, u32, u32),
}

/// The regions of a terrain between band heights.
pub(crate) struct Regions {
    /// Per region its band and rings: the outline first, then its holes,
    /// in drawing units.
    pub regions: Vec<(usize, Vec<Vec<XY>>)>,
    /// Plan area per band, drawing units².
    pub areas: Vec<f64>,
    /// Outlines that did not close and holes without an outline around
    /// them: 0 on any sound terrain.
    pub open: usize,
}

/// Cut `tin` at the interior band heights `levels` (drawing units,
/// ascending): `levels.len() + 1` bands. `tol`: ends of edges along an
/// outline closer than this coincide (drawing units).
pub(crate) fn regions(tin: &Tin, levels: &[f64], tol: f64) -> Regions {
    let n = levels.len() + 1;
    let pts = &tin.points;
    let band = |z: f64| levels.partition_point(|l| *l <= z);
    let plan = |t: &[usize; 3]| {
        let [a, b, c] = t.map(|i| pts[i]);
        (b[0] - a[0]) * (c[1] - a[1]) - (c[0] - a[0]) * (b[1] - a[1])
    };
    // A vertical triangle has no plan area: it draws nothing, and the
    // triangles beside it meet across it as across a seam.
    let flat: Vec<&[usize; 3]> = tin.triangles.iter().filter(|t| plan(t) > 0.0).collect();
    // How each edge is used: (count, sum of directions).
    let mut uses: HashMap<(u32, u32), (u8, i8)> = HashMap::with_capacity(flat.len() * 3 / 2 + 8);
    for t in &flat {
        for m in 0..3 {
            let (i, j) = (t[m] as u32, t[(m + 1) % 3] as u32);
            let e = uses.entry((i.min(j), i.max(j))).or_insert((0, 0));
            e.0 = e.0.saturating_add(1);
            e.1 += if i < j { 1 } else { -1 };
        }
    }
    let at_level = |z: f64| levels.binary_search_by(|l| l.total_cmp(&z)).is_ok();
    // An edge two triangles share, on opposite sides, lies inside the band
    // of both; unless it lies wholly at a band height, where the triangle
    // under it is the band below.
    let inner = |i: usize, j: usize| {
        let (a, b) = (i.min(j) as u32, i.max(j) as u32);
        uses.get(&(a, b)) == Some(&(2, 0)) && !(pts[i][2] == pts[j][2] && at_level(pts[i][2]))
    };
    let position = |k: Key| -> XY {
        match k {
            Key::Vertex(i) => [pts[i as usize][0], pts[i as usize][1]],
            Key::Cut(i, j, l) => {
                let (p, q) = (pts[i as usize], pts[j as usize]);
                let s = (levels[l as usize] - p[2]) / (q[2] - p[2]);
                [p[0] + (q[0] - p[0]) * s, p[1] + (q[1] - p[1]) * s]
            }
        }
    };
    // Where edge p→q crosses level `l`: the vertex itself when it lies at
    // that height, so that both triangles of the edge name the same point.
    let crossing = |p: usize, q: usize, l: usize| -> Key {
        let level = levels[l];
        if pts[p][2] == level {
            Key::Vertex(p as u32)
        } else if pts[q][2] == level {
            Key::Vertex(q as u32)
        } else {
            Key::Cut(p.min(q) as u32, p.max(q) as u32, l as u32)
        }
    };

    let mut areas = vec![0.0; n];
    // (band, from, to): contour segments inside triangles, and edges along
    // an outline.
    let mut contour: Vec<(u32, Key, Key)> = Vec::new();
    let mut outline: Vec<(u32, Key, Key)> = Vec::new();
    let mut piece: Vec<(Key, u8)> = Vec::with_capacity(8);
    for t in flat {
        let z = t.map(|i| pts[i][2]);
        let (lo, hi) = (band(z[0].min(z[1]).min(z[2])), band(z[0].max(z[1]).max(z[2])));
        for k in lo..=hi {
            piece.clear();
            if lo == hi {
                piece.extend((0..3).map(|m| (Key::Vertex(t[m] as u32), (1 << m) | (1 << ((m + 2) % 3)))));
            } else {
                let inside = |z: f64| (k == 0 || z >= levels[k - 1]) && (k == n - 1 || z < levels[k]);
                for m in 0..3 {
                    let (p, q) = (t[m], t[(m + 1) % 3]);
                    if inside(z[m]) {
                        piece.push((Key::Vertex(p as u32), (1 << m) | (1 << ((m + 2) % 3))));
                    }
                    // The band's heights crossed along the edge, in order.
                    let mut cross = |l: usize| {
                        if (z[m] >= levels[l]) != (z[(m + 1) % 3] >= levels[l]) {
                            let key = crossing(p, q, l);
                            let mask = match key {
                                Key::Vertex(v) if v as usize == p => (1 << m) | (1 << ((m + 2) % 3)),
                                Key::Vertex(_) => (1 << m) | (1 << ((m + 1) % 3)),
                                Key::Cut(..) => 1 << m,
                            };
                            piece.push((key, mask));
                        }
                    };
                    let (below, above) = ((k > 0).then(|| k - 1), (k < n - 1).then_some(k));
                    if z[m] < z[(m + 1) % 3] {
                        below.into_iter().chain(above).for_each(&mut cross);
                    } else {
                        above.into_iter().chain(below).for_each(&mut cross);
                    }
                }
                piece.dedup_by_key(|p| p.0);
                while piece.len() > 1 && piece[0].0 == piece[piece.len() - 1].0 {
                    piece.pop();
                }
                if piece.len() < 3 {
                    continue;
                }
            }
            let ring: Vec<XY> = piece.iter().map(|p| position(p.0)).collect();
            areas[k] += shoelace(&ring);
            for s in 0..piece.len() {
                let ((u, mu), (w, mw)) = (piece[s], piece[(s + 1) % piece.len()]);
                let common = mu & mw;
                if common == 0 {
                    contour.push((k as u32, u, w));
                } else {
                    let m = common.trailing_zeros() as usize;
                    if !inner(t[m], t[(m + 1) % 3]) {
                        outline.push((k as u32, u, w));
                    }
                }
            }
        }
    }

    // Points by key; those along an outline welded in plan.
    let mut ids: HashMap<Key, u32> = HashMap::new();
    let mut at: Vec<XY> = Vec::new();
    let mut weld: HashMap<(i64, i64), Vec<u32>> = HashMap::new();
    let cell_of = |p: XY| ((p[0] / tol).floor() as i64, (p[1] / tol).floor() as i64);
    let mut welded = |k: Key, at: &mut Vec<XY>| -> u32 {
        if let Some(&id) = ids.get(&k) {
            return id;
        }
        let p = position(k);
        let (cx, cy) = cell_of(p);
        let near = (cx - 1..=cx + 1).flat_map(|x| (cy - 1..=cy + 1).map(move |y| (x, y))).find_map(|c| {
            weld.get(&c)?.iter().copied().find(|&id| {
                let q = at[id as usize];
                (q[0] - p[0]).hypot(q[1] - p[1]) <= tol
            })
        });
        let id = near.unwrap_or_else(|| {
            at.push(p);
            let id = (at.len() - 1) as u32;
            weld.entry((cx, cy)).or_default().push(id);
            id
        });
        ids.insert(k, id);
        id
    };
    let mut loose: Vec<(u32, u32, u32)> = Vec::with_capacity(outline.len());
    for (k, u, w) in outline {
        let (a, b) = (welded(u, &mut at), welded(w, &mut at));
        if a != b {
            loose.push((k, a, b));
        }
    }
    let loose = cancel(split_at_t_junctions(loose, &at, tol));
    let mut edges: Vec<(u32, u32, u32)> = loose;
    for (k, u, w) in contour {
        let mut id = |key: Key| -> u32 {
            *ids.entry(key).or_insert_with(|| {
                at.push(position(key));
                (at.len() - 1) as u32
            })
        };
        let (a, b) = (id(u), id(w));
        if a != b {
            edges.push((k, a, b));
        }
    }
    let (regions, open) = rings(edges, &at, n, tol);
    Regions { regions, areas, open }
}

/// The signed area of a ring (positive counter-clockwise), measured from
/// its first point: precise far from the origin.
fn shoelace(ring: &[XY]) -> f64 {
    let o = ring[0];
    let mut s = 0.0;
    for i in 1..ring.len().saturating_sub(1) {
        let (a, b) = (ring[i], ring[i + 1]);
        s += (a[0] - o[0]) * (b[1] - o[1]) - (b[0] - o[0]) * (a[1] - o[1]);
    }
    s / 2.0
}

/// Split each edge where the end of another lies on it (a T-junction).
fn split_at_t_junctions(edges: Vec<(u32, u32, u32)>, at: &[XY], tol: f64) -> Vec<(u32, u32, u32)> {
    if edges.is_empty() {
        return edges;
    }
    let mean = edges.iter().map(|&(_, a, b)| dist(at[a as usize], at[b as usize])).sum::<f64>() / edges.len() as f64;
    let size = mean.max(tol * 4.0);
    let cell = |p: XY| ((p[0] / size).floor() as i64, (p[1] / size).floor() as i64);
    // Each edge in the cells it passes through.
    let mut grid: HashMap<(i64, i64), Vec<u32>> = HashMap::new();
    for (e, &(_, a, b)) in edges.iter().enumerate() {
        let (p, q) = (at[a as usize], at[b as usize]);
        let steps = (dist(p, q) / (size / 4.0)).ceil().max(1.0) as usize;
        let mut last = None;
        for s in 0..=steps {
            let f = s as f64 / steps as f64;
            let c = cell([p[0] + (q[0] - p[0]) * f, p[1] + (q[1] - p[1]) * f]);
            if last != Some(c) {
                grid.entry(c).or_default().push(e as u32);
                last = Some(c);
            }
        }
    }
    let mut ends: Vec<u32> = edges.iter().flat_map(|&(_, a, b)| [a, b]).collect();
    ends.sort_unstable();
    ends.dedup();
    let mut cuts: HashMap<u32, Vec<(f64, u32)>> = HashMap::new();
    for v in ends {
        let p = at[v as usize];
        let (cx, cy) = cell(p);
        let mut seen = Vec::new();
        for x in cx - 1..=cx + 1 {
            for y in cy - 1..=cy + 1 {
                for &e in grid.get(&(x, y)).into_iter().flatten() {
                    if seen.contains(&e) {
                        continue;
                    }
                    seen.push(e);
                    let (_, a, b) = edges[e as usize];
                    if a == v || b == v {
                        continue;
                    }
                    let (s, q) = (at[a as usize], at[b as usize]);
                    let len = dist(s, q);
                    let along = ((p[0] - s[0]) * (q[0] - s[0]) + (p[1] - s[1]) * (q[1] - s[1])) / len;
                    let off = ((q[0] - s[0]) * (p[1] - s[1]) - (q[1] - s[1]) * (p[0] - s[0])).abs() / len;
                    if off <= tol && along > tol && along < len - tol {
                        cuts.entry(e).or_default().push((along, v));
                    }
                }
            }
        }
    }
    let mut out = Vec::with_capacity(edges.len() + cuts.len());
    for (e, &(k, a, b)) in edges.iter().enumerate() {
        match cuts.get_mut(&(e as u32)) {
            None => out.push((k, a, b)),
            Some(list) => {
                list.sort_by(|x, y| x.0.total_cmp(&y.0));
                let mut from = a;
                for &(_, v) in list.iter() {
                    if v != from {
                        out.push((k, from, v));
                        from = v;
                    }
                }
                out.push((k, from, b));
            }
        }
    }
    out
}

/// Take out each pair of opposite edges of one band: the same band on
/// both sides.
fn cancel(edges: Vec<(u32, u32, u32)>) -> Vec<(u32, u32, u32)> {
    let mut net: HashMap<(u32, u32, u32), i32> = HashMap::new();
    for &(k, a, b) in &edges {
        *net.entry((k, a.min(b), a.max(b))).or_default() += if a < b { 1 } else { -1 };
    }
    let mut out = Vec::new();
    for &(k, a, b) in &edges {
        let key = (k, a.min(b), a.max(b));
        let left = net[&key];
        // One edge for each that has no opposite, in its own direction.
        if left != 0 && (left > 0) == (a < b) {
            out.push((k, a, b));
            *net.get_mut(&key).unwrap() -= left.signum();
        }
    }
    out
}

fn dist(a: XY, b: XY) -> f64 {
    (b[0] - a[0]).hypot(b[1] - a[1])
}

/// Chain the edges of each band (its region on their left) into rings, and
/// give each hole to the smallest outline around it. Where a band touches
/// itself in a point, the turn furthest to the right keeps the rings apart.
fn rings(mut edges: Vec<(u32, u32, u32)>, at: &[XY], n: usize, tol: f64) -> (Vec<(usize, Vec<Vec<XY>>)>, usize) {
    edges.sort_unstable();
    let mut out = Vec::new();
    let mut open = 0;
    let min_area = tol * tol;
    let mut start = 0;
    for k in 0..n as u32 {
        let end = start + edges[start..].partition_point(|e| e.0 == k);
        let band = &edges[start..end];
        start = end;
        if band.is_empty() {
            continue;
        }
        // Edges sorted by their start: the edges from a point are a run.
        let from = |v: u32| {
            let i = band.partition_point(|e| e.1 < v);
            i..i + band[i..].partition_point(|e| e.1 == v)
        };
        let mut used = vec![false; band.len()];
        let (mut outer, mut holes): (Vec<(f64, Vec<XY>)>, Vec<Vec<XY>>) = (Vec::new(), Vec::new());
        for first in 0..band.len() {
            if used[first] {
                continue;
            }
            let mut ring = vec![at[band[first].1 as usize]];
            let mut e = first;
            let closed = loop {
                used[e] = true;
                let (_, a, b) = band[e];
                let back = [at[a as usize][0] - at[b as usize][0], at[a as usize][1] - at[b as usize][1]];
                let next = from(b).filter(|&c| !used[c] || c == first).min_by(|&x, &y| {
                    clockwise(back, at[b as usize], at[band[x].2 as usize]).total_cmp(&clockwise(back, at[b as usize], at[band[y].2 as usize]))
                });
                match next {
                    Some(c) if c == first => break true,
                    Some(c) => {
                        ring.push(at[b as usize]);
                        e = c;
                    }
                    None => {
                        ring.push(at[b as usize]);
                        break false;
                    }
                }
            };
            if !closed {
                open += 1;
            }
            let ring = straight(ring, tol);
            if ring.len() < 3 {
                continue;
            }
            let a = shoelace(&ring);
            if a > min_area {
                outer.push((a, ring));
            } else if a < -min_area {
                holes.push(ring);
            }
        }
        // Smallest outline first: a hole belongs to the first around it.
        outer.sort_by(|x, y| x.0.total_cmp(&y.0));
        let boxes: Vec<[f64; 4]> = outer.iter().map(|(_, r)| extent(r)).collect();
        let mut regions: Vec<Vec<Vec<XY>>> = outer.into_iter().map(|(_, r)| vec![r]).collect();
        for hole in holes {
            // The middle of its longest edge lies inside the band, next
            // to the hole, and on no other ring of the band.
            let i = (0..hole.len()).max_by(|&x, &y| dist(hole[x], hole[(x + 1) % hole.len()]).total_cmp(&dist(hole[y], hole[(y + 1) % hole.len()]))).unwrap_or(0);
            let (p, q) = (hole[i], hole[(i + 1) % hole.len()]);
            let mid = [(p[0] + q[0]) / 2.0, (p[1] + q[1]) / 2.0];
            let around = (0..regions.len()).find(|&r| {
                let b = boxes[r];
                mid[0] >= b[0] && mid[0] <= b[2] && mid[1] >= b[1] && mid[1] <= b[3] && contains(&regions[r][0], mid)
            });
            match around {
                Some(r) => regions[r].push(hole),
                None => open += 1,
            }
        }
        out.extend(regions.into_iter().map(|r| (k as usize, r)));
    }
    (out, open)
}

/// The angle from `back` (the way an edge came in, reversed) clockwise to
/// the way out from `p` to `q`; straight back is the full turn.
fn clockwise(back: XY, p: XY, q: XY) -> f64 {
    let d = [q[0] - p[0], q[1] - p[1]];
    let ccw = (back[0] * d[1] - back[1] * d[0]).atan2(back[0] * d[0] + back[1] * d[1]);
    let cw = -ccw;
    if cw <= 0.0 { cw + std::f64::consts::TAU } else { cw }
}

/// A ring without the points that lie on the straight line between their
/// neighbours, as along the outline of a regular grid.
fn straight(ring: Vec<XY>, tol: f64) -> Vec<XY> {
    let eps = tol * 1e-3;
    let mut out: Vec<XY> = Vec::with_capacity(ring.len());
    for p in ring {
        while out.len() >= 2 {
            let (a, b) = (out[out.len() - 2], out[out.len() - 1]);
            if on_segment(a, b, p, eps) {
                out.pop();
            } else {
                break;
            }
        }
        out.push(p);
    }
    // Around the start.
    while out.len() >= 3 {
        let len = out.len();
        if on_segment(out[len - 2], out[len - 1], out[0], eps) {
            out.pop();
        } else if on_segment(out[len - 1], out[0], out[1], eps) {
            out.remove(0);
        } else {
            break;
        }
    }
    out
}

/// Whether `b` lies on the segment from `a` to `c`, strictly between.
fn on_segment(a: XY, b: XY, c: XY, eps: f64) -> bool {
    let len = dist(a, c);
    if len <= eps {
        return false;
    }
    let off = ((c[0] - a[0]) * (b[1] - a[1]) - (c[1] - a[1]) * (b[0] - a[0])).abs() / len;
    let along = ((b[0] - a[0]) * (c[0] - a[0]) + (b[1] - a[1]) * (c[1] - a[1])) / len;
    off <= eps && along > 0.0 && along < len
}

fn extent(ring: &[XY]) -> [f64; 4] {
    ring.iter().fold([f64::MAX, f64::MAX, f64::MIN, f64::MIN], |b, p| [b[0].min(p[0]), b[1].min(p[1]), b[2].max(p[0]), b[3].max(p[1])])
}

/// Even-odd: whether `p` lies inside `ring`.
fn contains(ring: &[XY], p: XY) -> bool {
    let mut inside = false;
    let mut j = ring.len() - 1;
    for i in 0..ring.len() {
        let (a, b) = (ring[i], ring[j]);
        if (a[1] > p[1]) != (b[1] > p[1]) && p[0] < (b[0] - a[0]) * (p[1] - a[1]) / (b[1] - a[1]) + a[0] {
            inside = !inside;
        }
        j = i;
    }
    inside
}

/// A plain tool layer (no NLCS object) in a colour index.
fn tool_layer(name: &str, aci: u8) -> LayerSpec {
    LayerSpec { name: name.to_string(), color: aci, rgb: crate::nlcs::color_rgb(aci), true_color: None, lineweight: None, linetype: "CONTINUOUS".into(), object_id: 0 }
}

/// A height with two decimals, the Dutch way (`+2,43`) or the English one.
fn height(z: f64) -> String {
    match crate::lang::current() {
        crate::lang::Lang::Nl => crate::hoogte::nap(z, 2),
        crate::lang::Lang::En => format!("{z:+.2}"),
    }
}

fn left(mut t: EntityType) -> EntityType {
    if let EntityType::Text(tx) = &mut t {
        tx.horizontal_alignment = TextHorizontalAlignment::Left;
        tx.vertical_alignment = TextVerticalAlignment::Middle;
    }
    t
}

/// What an analysis drew before it was kept by its subject: its runs under
/// the one key of that version, and what lies on its layers without a
/// subject (`OI-ANALYSE-HOOGTE-nn`, `OI-ANALYSE-HOOGTE-LEGENDA`). It is
/// this subject's only when its bands cover the plan extent of `extent`;
/// else it stays, and how many entities that are comes back.
fn drawn_before(extent: [f64; 4], tol: f64) -> Result<(Vec<Handle>, usize), String> {
    let mut found = super::rerun::drawn(&super::rerun::key(TOOL, ""));
    let mut covered: Option<[f64; 4]> = None;
    crate::bridge::visit_query_pages(serde_json::json!({"layer": "OI-ANALYSE-HOOGTE-*"}), 5000, |e| {
        let rest = e.common().layer.trim_start_matches("OI-ANALYSE-HOOGTE-").to_owned();
        let band = rest.len() == 2 && rest.chars().all(|c| c.is_ascii_digit());
        if rest == "LEGENDA" || band {
            found.push(e.common().handle);
        }
        if let (true, Some(b)) = (band, band_extent(&e)) {
            covered = Some(covered.map_or(b, |c| [c[0].min(b[0]), c[1].min(b[1]), c[2].max(b[2]), c[3].max(b[3])]));
        }
        Ok(())
    })?;
    let mut seen = std::collections::HashSet::new();
    found.retain(|h| seen.insert(*h));
    match covered {
        Some(c) if (0..4).all(|i| (c[i] - extent[i]).abs() <= tol) => Ok((found, 0)),
        _ => Ok((Vec::new(), found.len())),
    }
}

fn band_extent(e: &EntityType) -> Option<[f64; 4]> {
    let corners: Vec<[f64; 2]> = match e {
        EntityType::Solid(s) if s.third_corner == s.fourth_corner => [s.first_corner, s.second_corner, s.third_corner].iter().map(|p| [p.x, p.y]).collect(),
        EntityType::Hatch(h) => h
            .paths
            .iter()
            .flat_map(|p| &p.edges)
            .flat_map(|edge| match edge {
                BoundaryEdge::Polyline(pl) => pl.vertices.iter().map(|v| [v.x, v.y]).collect(),
                BoundaryEdge::Line(l) => vec![[l.start.x, l.start.y], [l.end.x, l.end.y]],
                _ => Vec::new(),
            })
            .collect(),
        _ => return None,
    };
    (!corners.is_empty()).then(|| corners.iter().fold([f64::MAX, f64::MAX, f64::MIN, f64::MIN], |b, p| [b[0].min(p[0]), b[1].min(p[1]), b[2].max(p[0]), b[3].max(p[1])]))
}

const TOOL: &str = "hoogteanalyse";

/// `CIV_ELEVATION_ANALYSIS`: the terrain filled in height bands, with a
/// legend beside it. Run again on the same subject (the existing ground,
/// the design, a selection of faces) it replaces the analysis before it; on
/// another, both stay, each on its own layers OI-ANALYSE-HOOGTE-<subject>-nn
/// with its legend on OI-ANALYSE-HOOGTE-<subject>-LEGENDA, clear of the
/// other's.
pub fn analysis(opt: &super::CivielOptions, which: Surface) -> Result<String, String> {
    use crate::lang::{tr, tr_format};
    let opt = opt.clone();
    let ctx = Ctx::new(&opt)?;
    let doc = super::document(&["tin"], &[])?;
    let (tin, said, subject) = super::terrein::surface_tin(&doc, which)?
        .ok_or(tr("geen terrein: maak eerst een TIN of selecteer 3D-vlakken", "no terrain: make a TIN first or select 3D faces"))?;
    if !said.is_empty() {
        super::api::note("bestaand_maaiveld", said.trim().to_owned());
    }
    let tag = subject.tag();
    let what = match (subject.status, subject.faces.is_empty()) {
        ('B', true) => tr("bestaand terrein", "existing ground").to_string(),
        ('N', true) => tr("ontwerp", "design").to_string(),
        (_, true) => tr_format!("status {}", "status {}", subject.status),
        (_, false) => tr_format!("selectie {}", "selection {}", tag),
    };
    let (f, k) = (ctx.f, ctx.k);
    let (lo, hi) = tin.range();
    let (lo, hi) = (lo / f, hi / f);
    let wanted = opt.bands.clamp(2, RAMP.len());
    let step = super::nice_step(((hi - lo) / wanted as f64).max(0.01));
    let base = (lo / step).floor() * step;
    let n = (((hi - base) / step).ceil() as usize).clamp(1, 40);
    let colour = |i: usize| RAMP[if n == 1 { 0 } else { i * (RAMP.len() - 1) / (n - 1) }];
    let prefix = format!("OI-ANALYSE-HOOGTE-{tag}");
    let layers: Vec<LayerSpec> = (0..n).map(|i| tool_layer(&format!("{prefix}-{:02}", i + 1), colour(i))).collect();
    let legend_l = tool_layer(&format!("{prefix}-LEGENDA"), 7);
    let levels: Vec<f64> = (1..n).map(|i| (base + i as f64 * step) * f).collect();
    let Regions { regions, areas, open } = regions(&tin, &levels, WELD_M * f);
    let mut out = Out::default();
    let mut count = vec![0usize; n];
    for (band, rings) in &regions {
        let mut h = EntityType::Hatch(Box::new(crate::plannen::hatch(rings, false, 1.0)));
        let c = h.common_mut();
        c.layer = layers[*band].name.clone();
        c.color = Color::ByLayer;
        out.put(&layers[*band], [h]);
        count[*band] += 1;
    }
    // Legend to the right of the terrain: per band its plan area and its
    // share of the whole. Clear of the legends of other subjects.
    let total: f64 = areas.iter().sum::<f64>().max(f64::MIN_POSITIVE);
    let (x1, y1) = tin.points.iter().fold((f64::MIN, f64::MIN), |(x, y), p| (x.max(p[0]), y.max(p[1])));
    let box_h = 5.0 * k;
    let labels: Vec<String> = (0..n)
        .map(|i| {
            let (from, to) = (base + i as f64 * step, base + (i + 1) as f64 * step);
            let share = areas[i] / total * 100.0;
            // To one decimal, a half up: 6.25 % reads 6.3 %.
            let percent = format!("{:.1}", (share * 10.0).round() / 10.0);
            let percent = if crate::lang::current() == crate::lang::Lang::Nl { percent.replace('.', ",") } else { percent };
            tr_format!("{} tot {} m · {} m² · {} %", "{} to {} m · {} m² · {} %", height(from), height(to), super::percelen::m2(areas[i] / (f * f)), percent)
        })
        .collect();
    let title_text = tr_format!("Hoogteanalyse {}", "Elevation analysis {}", what);
    let wide = labels.iter().map(|l| l.chars().count() as f64 * 1.8 * 0.8 + 10.0).chain([title_text.chars().count() as f64 * 2.5 * 0.8]).fold(0.0, f64::max) * k;
    let want = [x1 + 10.0 * k, y1 - n as f64 * (box_h + 1.5 * k), x1 + 10.0 * k + wide, y1 + 4.0 * k + 2.5 * k];
    let run = super::rerun::key(TOOL, &subject.key());
    let [dx, _] = super::clear_of(&["OI-ANALYSE-HOOGTE-*-LEGENDA"], &super::rerun::drawn(&run), want, false, 5.0 * k);
    let lx = want[0] + dx;
    let mut rows = Vec::new();
    for (i, label) in labels.iter().enumerate() {
        let y = y1 - (n - i) as f64 * (box_h + 1.5 * k);
        let mut swatch = super::terrein::solid([[lx, y], [lx + 8.0 * k, y], [lx + 8.0 * k, y + box_h], [lx, y + box_h]], &legend_l.name);
        swatch.common_mut().color = Color::Index(layers[i].color);
        let text = left(ctx.text([lx + 10.0 * k, y + box_h / 2.0], label, 1.8, 0.0, &legend_l, None));
        out.put(&legend_l, [swatch, text]);
        let (from, to) = (base + i as f64 * step, base + (i + 1) as f64 * step);
        rows.push(serde_json::json!({"laag": layers[i].name, "van_m": from, "tot_m": to, "oppervlak_m2": areas[i] / (f * f), "procent": areas[i] / total * 100.0, "gebieden": count[i]}));
    }
    let title = left(ctx.text([lx, y1 + 4.0 * k], &title_text, 2.5, 0.0, &legend_l, None));
    out.put(&legend_l, [title]);
    super::api::note("onderwerp", tag.clone());
    super::api::note("banden", rows);
    super::api::note("gebieden", regions.len());
    super::api::note("open_randen", open);
    let label = tr("Hoogteanalyse", "Elevation analysis");
    let left_before = std::cell::Cell::new(0);
    let earlier = |earlier: Vec<Handle>| {
        if !earlier.is_empty() {
            return Ok(earlier);
        }
        let (before, left) = drawn_before(tin.extent(), 1e-3 * f)?;
        left_before.set(left);
        Ok(before)
    };
    let (written, _, _) = super::rerun::replace(label, Some(&run), earlier, || out.write_handles(label))?;
    let written = written.len();
    let left_before = left_before.get();
    let mut warning = if open > 0 {
        tr_format!(
            " Let op: {open} rand(en) sloten niet; controleer de vlakken met de hoogtelijnen.",
            " Note: {open} outline(s) did not close; check the areas against the contours.",
        )
    } else {
        String::new()
    };
    if left_before > 0 {
        super::api::note("eerdere_niet_herkend", left_before);
        warning.push_str(&tr_format!(
            " Een analyse van een eerdere versie ({left_before} elementen op OI-ANALYSE-HOOGTE-nn) is niet van dit terrein te herkennen en blijft staan; een analyse van het terrein dat ze besloeg vervangt haar, of wis haar met de hand.",
            " An analysis of an earlier version ({left_before} entities on OI-ANALYSE-HOOGTE-nn) cannot be known to be of this terrain and stays; an analysis of the terrain it covered replaces it, or erase it by hand.",
        ));
    }
    Ok(tr_format!(
        "Hoogteanalyse {what}: {n} banden van {} m, {} tot {} m — {} gebieden, {written} elementen (lagen {prefix}-..).",
        "Elevation analysis {what}: {n} bands of {} m, {} to {} m — {} regions, {written} entities (layers {prefix}-..).",
        if crate::lang::current() == crate::lang::Lang::Nl { format!("{step}").replace('.', ",") } else { format!("{step}") },
        height(base),
        height(base + n as f64 * step),
        regions.len(),
    ) + &warning)
}
