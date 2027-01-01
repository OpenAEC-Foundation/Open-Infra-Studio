use std::collections::{HashMap, HashSet};

use crate::{cores, lang::tr, quick_hash::QuickHash};

pub type P3 = [f64; 3];

#[derive(Clone, Copy, Debug)]
struct Cell<T> {
    keep: (P3, T),
    keep_d: f64,
    low: (P3, T),
}

pub struct CellGrid<T> {
    cell: f64,
    cells: HashMap<(i64, i64), Cell<T>, QuickHash>,
    max_cells: usize,
    track_low: bool,
    priority: fn(T) -> bool,
}

impl<T: Copy> CellGrid<T> {
    pub fn new(cell: f64, max_cells: usize, track_low: bool) -> CellGrid<T> {
        CellGrid { cell: cell.max(1e-9), cells: HashMap::default(), max_cells: max_cells.max(16), track_low, priority: |_| false }
    }

    pub(super) fn prefer(&mut self, preferred: fn(T) -> bool) {
        self.priority = preferred;
    }

    pub fn cell(&self) -> f64 {
        self.cell
    }

    pub fn len(&self) -> usize {
        self.cells.len()
    }

    pub fn is_empty(&self) -> bool {
        self.cells.is_empty()
    }

    fn key(&self, p: P3) -> (i64, i64) {
        ((p[0] / self.cell).floor() as i64, (p[1] / self.cell).floor() as i64)
    }

    fn score(&self, k: (i64, i64), p: P3, source: T) -> f64 {
        let c = [(k.0 as f64 + 0.5) * self.cell, (k.1 as f64 + 0.5) * self.cell];
        let d = (p[0] - c[0]).powi(2) + (p[1] - c[1]).powi(2);
        if (self.priority)(source) { d - self.cell * self.cell } else { d }
    }

    pub fn add(&mut self, p: P3, from: T, wanted: bool) {
        if !wanted && !self.track_low {
            return;
        }
        let k = self.key(p);
        let d = self.score(k, p, from);
        let track_low = self.track_low;
        let e = self.cells.entry(k).or_insert(Cell { keep: (p, from), keep_d: f64::INFINITY, low: ([p[0], p[1], f64::INFINITY], from) });
        if wanted && d < e.keep_d {
            e.keep = (p, from);
            e.keep_d = d;
        }
        if track_low && p[2] < e.low.0[2] {
            e.low = (p, from);
        }
        if self.cells.len() > self.max_cells {
            self.coarsen();
        }
    }

    fn coarsen(&mut self) {
        self.cell *= 2.0;
        let old = std::mem::take(&mut self.cells);
        for ((i, j), c) in old {
            let k = (i.div_euclid(2), j.div_euclid(2));
            let d = if c.keep_d.is_finite() { self.score(k, c.keep.0, c.keep.1) } else { f64::INFINITY };
            match self.cells.get_mut(&k) {
                Some(e) => {
                    if d < e.keep_d {
                        e.keep = c.keep;
                        e.keep_d = d;
                    }
                    if c.low.0[2] < e.low.0[2] {
                        e.low = c.low;
                    }
                }
                None => {
                    self.cells.insert(k, Cell { keep: c.keep, keep_d: d, low: c.low });
                }
            }
        }
    }

    pub fn kept(&self) -> Vec<(P3, T)> {
        let mut v: Vec<(P3, T)> = self.cells.values().filter(|c| c.keep_d.is_finite()).map(|c| c.keep).collect();
        v.sort_by(|(a, _), (b, _)| a[0].total_cmp(&b[0]).then(a[1].total_cmp(&b[1])));
        v
    }

    pub fn lowest(&self) -> Vec<(P3, T)> {
        let mut v: Vec<(P3, T)> = self.cells.values().filter(|c| c.low.0[2].is_finite()).map(|c| c.low).collect();
        v.sort_by(|(a, _), (b, _)| a[0].total_cmp(&b[0]).then(a[1].total_cmp(&b[1])));
        v
    }
}

#[derive(Debug, Clone)]
pub struct Greedy {
    pub points: Vec<P3>,
    pub triangles: Vec<[usize; 3]>,
    pub max_error: f64,
    pub gap_area: f64,
    pub worst_at: Option<P3>,
    pub usual_error: f64,
    pub capped: bool,
    pub passes: usize,
}

const CELL_OF_GAP: f64 = 2.0 / 3.0;
const LOST_HEIGHT: f64 = 0.075;

fn area2(a: P3, b: P3, c: P3) -> f64 {
    (b[0] - a[0]) * (c[1] - a[1]) - (c[0] - a[0]) * (b[1] - a[1])
}

pub(crate) fn hull(pts: &[P3]) -> Vec<usize> {
    let mut idx: Vec<usize> = (0..pts.len()).collect();
    idx.sort_by(|&a, &b| pts[a][0].total_cmp(&pts[b][0]).then(pts[a][1].total_cmp(&pts[b][1])));
    let cross = |o: usize, a: usize, b: usize| area2(pts[o], pts[a], pts[b]);
    let mut lower: Vec<usize> = Vec::new();
    for &i in &idx {
        while lower.len() >= 2 && cross(lower[lower.len() - 2], lower[lower.len() - 1], i) <= 0.0 {
            lower.pop();
        }
        lower.push(i);
    }
    let mut upper: Vec<usize> = Vec::new();
    for &i in idx.iter().rev() {
        while upper.len() >= 2 && cross(upper[upper.len() - 2], upper[upper.len() - 1], i) <= 0.0 {
            upper.pop();
        }
        upper.push(i);
    }
    lower.pop();
    upper.pop();
    lower.extend(upper);
    lower
}

struct Occupancy {
    cell: f64,
    reach: f64,
    set: HashSet<(i64, i64), QuickHash>,
}

impl Occupancy {
    fn new(pts: &[P3], reach: f64) -> Occupancy {
        let cell = (reach / 2.0).max(1e-9);
        let set = pts.iter().map(|p| ((p[0] / cell).floor() as i64, (p[1] / cell).floor() as i64)).collect();
        Occupancy { cell, reach, set }
    }

    fn near(&self, p: [f64; 2]) -> bool {
        let (i, j) = ((p[0] / self.cell).floor() as i64, (p[1] / self.cell).floor() as i64);
        if self.set.contains(&(i, j)) {
            return true;
        }
        let k = (self.reach / self.cell).ceil() as i64;
        for di in -k..=k {
            for dj in -k..=k {
                if !self.set.contains(&(i + di, j + dj)) {
                    continue;
                }
                let x0 = (i + di) as f64 * self.cell;
                let y0 = (j + dj) as f64 * self.cell;
                let dx = (x0 - p[0]).max(0.0).max(p[0] - (x0 + self.cell));
                let dy = (y0 - p[1]).max(0.0).max(p[1] - (y0 + self.cell));
                if dx.hypot(dy) <= self.reach {
                    return true;
                }
            }
        }
        false
    }
}

struct Rim {
    cell: f64,
    filled: HashSet<(i64, i64)>,
}

impl Rim {
    fn new(pts: &[P3], cell: f64) -> Rim {
        let mut rim = Rim { cell, filled: HashSet::with_capacity(pts.len()) };
        rim.filled = pts.iter().map(|p| rim.key(*p)).collect();
        rim
    }

    fn key(&self, p: P3) -> (i64, i64) {
        ((p[0] / self.cell).floor() as i64, (p[1] / self.cell).floor() as i64)
    }

    fn holds(&self, p: P3) -> bool {
        let (i, j) = self.key(p);
        (-1..=1).any(|di| (-1..=1).any(|dj| !self.filled.contains(&(i + di, j + dj))))
    }
}

struct Locator {
    origin: [f64; 2],
    cell: f64,
    cols: usize,
    rows: usize,
    cells: Vec<Vec<u32>>,
}

impl Locator {
    fn new(pts: &[P3], tris: &[[usize; 3]], bbox: [f64; 4]) -> Locator {
        let n = (tris.len() as f64).sqrt().ceil().max(1.0);
        let size = (bbox[2] - bbox[0]).max(bbox[3] - bbox[1]).max(1e-9);
        let cell = size / n;
        let cols = ((bbox[2] - bbox[0]) / cell).floor() as usize + 1;
        let rows = ((bbox[3] - bbox[1]) / cell).floor() as usize + 1;
        let mut cells = vec![Vec::new(); cols * rows];
        for (t, tri) in tris.iter().enumerate() {
            let [a, b, c] = tri.map(|i| pts[i]);
            let c0 = (((a[0].min(b[0]).min(c[0])) - bbox[0]) / cell).floor().max(0.0) as usize;
            let c1 = (((a[0].max(b[0]).max(c[0])) - bbox[0]) / cell).floor().max(0.0) as usize;
            let r0 = (((a[1].min(b[1]).min(c[1])) - bbox[1]) / cell).floor().max(0.0) as usize;
            let r1 = (((a[1].max(b[1]).max(c[1])) - bbox[1]) / cell).floor().max(0.0) as usize;
            for r in r0..=r1.min(rows - 1) {
                for cc in c0..=c1.min(cols - 1) {
                    cells[r * cols + cc].push(t as u32);
                }
            }
        }
        Locator { origin: [bbox[0], bbox[1]], cell, cols, rows, cells }
    }

    fn find(&self, pts: &[P3], tris: &[[usize; 3]], holes: &[bool], p: P3) -> Option<(usize, f64)> {
        let c = ((p[0] - self.origin[0]) / self.cell).floor();
        let r = ((p[1] - self.origin[1]) / self.cell).floor();
        if c < 0.0 || r < 0.0 || c as usize >= self.cols || r as usize >= self.rows {
            return None;
        }
        let mut in_hole = None;
        for &t in &self.cells[r as usize * self.cols + c as usize] {
            let [a, b, cc] = tris[t as usize].map(|i| pts[i]);
            let d = area2(a, b, cc);
            if d.abs() < 1e-18 {
                continue;
            }
            let (u, v, w) = (area2(p, b, cc) / d, area2(a, p, cc) / d, area2(a, b, p) / d);
            let eps = -1e-9;
            if u >= eps && v >= eps && w >= eps {
                let found = Some((t as usize, u * a[2] + v * b[2] + w * cc[2]));
                if !holes.get(t as usize).is_some_and(|&hole| hole) {
                    return found;
                }
                in_hole = found;
            }
        }
        in_hole
    }
}

#[derive(Clone, Copy)]
struct Place {
    triangle: u32,
    z: f64,
    clear_of_edges: bool,
}

fn clear_of_edges([a, b, c]: [P3; 3], p: P3, margin: f64) -> bool {
    [(a, b), (b, c), (c, a)].into_iter().all(|(q, r)| area2(p, q, r).abs() > margin * (r[0] - q[0]).hypot(r[1] - q[1]))
}

fn over_gap(o: &Occupancy, a: P3, b: P3, c: P3) -> bool {
    let longest = [(a, b), (b, c), (c, a)].iter().map(|(p, q)| (q[0] - p[0]).hypot(q[1] - p[1])).fold(0.0, f64::max);
    let n = ((longest / o.reach).ceil() as usize).clamp(1, 64);
    let at = |u: f64, v: f64| [a[0] + (b[0] - a[0]) * u + (c[0] - a[0]) * v, a[1] + (b[1] - a[1]) * u + (c[1] - a[1]) * v];
    if !o.near(at(1.0 / 3.0, 1.0 / 3.0)) {
        return true;
    }
    for i in 0..=n {
        for j in 0..=(n - i) {
            let (u, v) = (i as f64 / n as f64, j as f64 / n as f64);
            if !o.near(at(u, v)) {
                return true;
            }
        }
    }
    false
}

fn triangulate(pts: &[P3], chosen: &[usize], centre: [f64; 2]) -> Vec<[usize; 3]> {
    let d: Vec<delaunator::Point> = chosen.iter().map(|&i| delaunator::Point { x: pts[i][0] - centre[0], y: pts[i][1] - centre[1] }).collect();
    let tri = delaunator::triangulate(&d);
    let mut tris: Vec<[usize; 3]> = tri.triangles.as_chunks::<3>().0.iter().map(|t| t.map(|i| chosen[i])).collect();
    tris.retain(|t| {
        let [a, b, c] = t.map(|i| pts[i]);
        area2(a, b, c).abs() >= 1e-12
    });
    tris
}

pub fn greedy_tin(pts: &[P3], tol: f64, max_triangles: usize, gap: f64) -> Result<Greedy, String> {
    greedy_tin_until_cancelled(pts, tol, max_triangles, gap, &[], &|| false)
}

pub(super) fn greedy_tin_until_cancelled(pts: &[P3], tol: f64, max_triangles: usize, gap: f64, bank: &[usize], cancelled: &dyn Fn() -> bool) -> Result<Greedy, String> {
    if pts.len() < 3 {
        return Err(trf!("een terrein heeft minstens drie punten nodig ({} gevonden)", "a terrain needs at least three points ({} found)", pts.len()));
    }
    let bbox = pts.iter().fold([f64::MAX, f64::MAX, f64::MIN, f64::MIN], |b, p| [b[0].min(p[0]), b[1].min(p[1]), b[2].max(p[0]), b[3].max(p[1])]);
    let centre = [(bbox[0] + bbox[2]) / 2.0, (bbox[1] + bbox[3]) / 2.0];
    let occ = (gap > 0.0).then(|| Occupancy::new(pts, gap));
    let max_points = (max_triangles / 2).max(4);
    let rim = Rim::new(pts, if gap > 0.0 { gap * CELL_OF_GAP } else { f64::INFINITY });
    let on_rim: Vec<bool> = pts.iter().map(|p| gap > 0.0 && rim.holds(*p)).collect();
    let lost_per_point = LOST_HEIGHT * rim.cell * CELL_OF_GAP;
    let mut chosen: Vec<usize> = hull(pts);
    if chosen.len() < 3 {
        return Err(tr("geen driehoeken: de punten liggen op één lijn", "no triangles: the points lie on one line").into());
    }
    let mut in_set = vec![false; pts.len()];
    for &i in &chosen {
        in_set[i] = true;
    }
    let mut skipped_bank = false;
    for &i in bank {
        if in_set[i] { continue; }
        if chosen.len() >= max_points {
            skipped_bank = true;
            break;
        }
        in_set[i] = true;
        chosen.push(i);
    }
    let block = ((bbox[2] - bbox[0]).max(bbox[3] - bbox[1]) / 8.0).max(1e-9);
    let mut sample: HashMap<(i64, i64), (f64, usize)> = HashMap::new();
    for (i, p) in pts.iter().enumerate() {
        let k = ((p[0] / block).floor() as i64, (p[1] / block).floor() as i64);
        let c = [(k.0 as f64 + 0.5) * block, (k.1 as f64 + 0.5) * block];
        let d = (p[0] - c[0]).powi(2) + (p[1] - c[1]).powi(2);
        let e = sample.entry(k).or_insert((f64::INFINITY, i));
        if d < e.0 {
            *e = (d, i);
        }
    }
    let mut extra: Vec<usize> = sample.values().map(|v| v.1).filter(|i| !in_set[*i]).collect();
    extra.sort_unstable();
    if chosen.len() + extra.len() > max_points {
        extra.truncate(max_points.saturating_sub(chosen.len()));
    }
    for i in extra {
        in_set[i] = true;
        chosen.push(i);
    }
    let mut passes = 0;
    let margin = 1e-8 * (bbox[2] - bbox[0]).hypot(bbox[3] - bbox[1]);
    let mut former: Vec<[usize; 3]> = Vec::new();
    let mut holes: Vec<bool> = Vec::new();
    let mut places: Vec<Option<Place>> = vec![None; pts.len()];
    loop {
        if cancelled() { return Err(tr("Geannuleerd", "Cancelled").into()); }
        passes += 1;
        let tris = triangulate(pts, &chosen, centre);
        if tris.is_empty() {
            return Err(tr("geen driehoeken: liggen de punten op één lijn?", "no triangles: do the points lie on one line?").into());
        }
        let loc = Locator::new(pts, &tris, bbox);
        let now: HashMap<[usize; 3], u32, QuickHash> = tris.iter().copied().zip(0..).collect();
        let kept: Vec<Option<u32>> = former.iter().map(|t| now.get(t).copied()).collect();
        let mut hole_known: Vec<Option<bool>> = vec![None; tris.len()];
        for (t, hole) in kept.iter().zip(&holes) {
            if let Some(t) = t {
                hole_known[*t as usize] = Some(*hole);
            }
        }
        holes = cores::map(tris.len(), |t| {
            let [a, b, c] = tris[t].map(|i| pts[i]);
            hole_known[t].unwrap_or_else(|| occ.as_ref().is_some_and(|o| over_gap(o, a, b, c)))
        });
        places = cores::map(pts.len(), |i| {
            if in_set[i] {
                return None;
            }
            let stays = places[i].filter(|place| place.clear_of_edges).and_then(|place| Some(Place { triangle: kept[place.triangle as usize]?, ..place }));
            stays.or_else(|| {
                let (t, z) = loc.find(pts, &tris, &holes, pts[i])?;
                Some(Place { triangle: t as u32, z, clear_of_edges: clear_of_edges(tris[t].map(|v| pts[v]), pts[i], margin) })
            })
        });
        let mut worst: Vec<(f64, usize)> = vec![(0.0, usize::MAX); tris.len()];
        let mut lost = vec![0u32; tris.len()];
        let mut max_error: f64 = 0.0;
        let mut worst_at = None;
        let mut errors: Vec<f64> = Vec::with_capacity(pts.len());
        for (i, place) in places.iter().enumerate() {
            let Some(Place { triangle, z, .. }) = *place else { continue };
            let (t, p) = (triangle as usize, pts[i]);
            let err = if holes[t] {
                lost[t] += 1;
                let from_corners = tris[t].iter().map(|&c| (pts[c][0] - p[0]).hypot(pts[c][1] - p[1])).fold(f64::INFINITY, f64::min);
                if on_rim[i] { from_corners + bbox[2] - bbox[0] + bbox[3] - bbox[1] } else { from_corners }
            } else {
                let err = (p[2] - z).abs();
                if err > max_error {
                    (max_error, worst_at) = (err, Some(p));
                }
                errors.push(err);
                err
            };
            if err > worst[t].0 {
                worst[t] = (err, i);
            }
        }
        for t in (0..tris.len()).filter(|&t| holes[t]) {
            worst[t].0 = f64::from(lost[t]) * lost_per_point;
        }
        let mut add: Vec<(f64, usize)> = worst.into_iter().zip(&holes).filter(|((e, i), hole)| *i != usize::MAX && (**hole || *e > tol)).map(|(found, _)| found).collect();
        let room = max_points.saturating_sub(chosen.len());
        let capped = add.len() > room;
        let done = add.is_empty() || capped && room <= max_points / 200;
        if done {
            let triangles: Vec<[usize; 3]> = tris.iter().zip(&holes).filter(|(_, h)| !**h).map(|(t, _)| *t).collect();
            if triangles.is_empty() {
                return Err(tr("geen driehoeken over: de punten liggen te ver uit elkaar voor de gatgrootte (GAT)", "no triangles left: the points lie too far apart for the gap size (GAT)").into());
            }
            errors.resize(errors.len() + chosen.len(), 0.0);
            let usual = errors.len() * 95 / 100;
            let (_, usual_error, _) = errors.select_nth_unstable_by(usual, f64::total_cmp);
            let gap_area = tris.iter().zip(&holes).filter(|(_, hole)| **hole).map(|(t, _)| {
                let [a, b, c] = t.map(|i| pts[i]);
                area2(a, b, c).abs() * 0.5
            }).sum();
            return Ok(Greedy { points: pts.to_vec(), triangles, max_error, gap_area, worst_at, usual_error: *usual_error, capped: capped || skipped_bank, passes });
        }
        if add.len() > room / 2 {
            add.sort_by(|a, b| b.0.total_cmp(&a.0));
            add.truncate(room.div_ceil(2));
        }
        for (_, i) in add {
            in_set[i] = true;
            chosen.push(i);
        }
        former = tris;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn field(n: usize, step: f64, z: impl Fn(f64, f64) -> f64) -> Vec<P3> {
        let mut v = Vec::new();
        for i in 0..n {
            for j in 0..n {
                let (x, y) = (i as f64 * step, j as f64 * step);
                v.push([x, y, z(x, y)]);
            }
        }
        v
    }

    fn errors(g: &Greedy, pts: &[P3]) -> Vec<Option<f64>> {
        let tin_pts = &g.points;
        let bbox = pts.iter().fold([f64::MAX, f64::MAX, f64::MIN, f64::MIN], |b, p| [b[0].min(p[0]), b[1].min(p[1]), b[2].max(p[0]), b[3].max(p[1])]);
        let loc = Locator::new(tin_pts, &g.triangles, bbox);
        pts.iter().map(|p| loc.find(tin_pts, &g.triangles, &[], *p).map(|(_, z)| (p[2] - z).abs())).collect()
    }

    #[test]
    fn cells_keep_the_centre_point_and_the_lowest() {
        let mut g = CellGrid::new(1.0, 1000, true);
        g.add([0.1, 0.1, 5.0], (), true);
        g.add([0.45, 0.55, 6.0], (), true);
        g.add([0.9, 0.9, 1.0], (), false);
        assert_eq!(g.len(), 1);
        assert_eq!(g.kept(), vec![([0.45, 0.55, 6.0], ())]);
        assert_eq!(g.lowest(), vec![([0.9, 0.9, 1.0], ())]);
        g.add([3.5, 3.5, 2.0], (), false);
        assert_eq!(g.kept().len(), 1);
        assert_eq!(g.lowest().len(), 2);
    }

    #[test]
    fn a_full_grid_coarsens() {
        let mut g = CellGrid::new(0.5, 100, false);
        for p in field(40, 0.25, |_, _| 0.0) {
            g.add(p, (), true);
        }
        assert!(g.len() <= 100, "{}", g.len());
        assert_eq!(g.cell(), 1.0);
        assert_eq!(g.kept().len(), g.len());
    }

    #[test]
    fn a_plane_needs_few_points() {
        let pts = field(41, 0.5, |x, y| 1.0 + 0.02 * x - 0.01 * y);
        let g = greedy_tin(&pts, 0.01, 100_000, 0.0).unwrap();
        let used: HashSet<usize> = g.triangles.iter().flatten().copied().collect();
        assert!(used.len() < 100, "{} points for a plane", used.len());
        assert!(g.max_error < 1e-9);
        assert!(errors(&g, &pts).iter().all(|e| e.is_some_and(|e| e < 1e-9)));
    }

    #[test]
    fn every_point_lies_within_the_tolerance() {
        let z = |x: f64, y: f64| 0.3 * (x / 7.0).sin() + 0.2 * (y / 5.0).cos() + if (x - 10.0).abs() < 1.5 { -1.0 } else { 0.0 } + (1.5 - (y - 14.0).abs()).max(0.0);
        let pts = field(61, 0.4, z);
        let g = greedy_tin(&pts, 0.05, 1_000_000, 0.0).unwrap();
        assert!(!g.capped);
        let errs = errors(&g, &pts);
        assert!(errs.iter().all(|e| e.is_some_and(|e| e <= 0.05 + 1e-9)), "max {:?}", errs.iter().flatten().cloned().fold(0.0, f64::max));
        let used: HashSet<usize> = g.triangles.iter().flatten().copied().collect();
        assert!(used.len() < pts.len() / 2, "{} of {}", used.len(), pts.len());
    }

    #[test]
    fn the_budget_caps_the_triangles() {
        let pts = field(61, 0.4, |x, y| (x * 1.3).sin() + (y * 0.7).cos());
        let g = greedy_tin(&pts, 0.001, 400, 0.0).unwrap();
        assert!(g.capped);
        assert!(g.triangles.len() <= 450, "{}", g.triangles.len());
    }

    #[test]
    fn measured_ground_beside_a_hole_stays() {
        let pts = [[0.0, 0.0, 0.0], [0.0, 1.0, 0.0], [1.0, 0.0, 2.0], [1.0, 1.0, 0.0], [16.0, 0.0, 0.0], [16.0, 1.0, 0.0]];
        let g = greedy_tin(&pts, 0.10, 200_000, 2.0).unwrap();
        let area: f64 = g.triangles.iter().map(|t| area2(pts[t[0]], pts[t[1]], pts[t[2]]).abs() / 2.0).sum();
        assert_eq!(area, 1.0);
        assert!(g.triangles.iter().flatten().any(|&i| g.points[i][2] == 2.0));
    }

    #[test]
    fn a_gap_in_the_cloud_stays_a_hole() {
        let pts: Vec<P3> = field(61, 0.5, |_, _| 1.0).into_iter().filter(|p| !(p[0] > 11.0 && p[0] < 19.0 && p[1] > 11.0 && p[1] < 19.0)).collect();
        let g = greedy_tin(&pts, 0.05, 100_000, 2.0).unwrap();
        let hit = |x: f64, y: f64| {
            g.triangles.iter().any(|t| {
                let [a, b, c] = t.map(|i| g.points[i]);
                let p = [x, y, 0.0];
                let d = area2(a, b, c);
                let (u, v, w) = (area2(p, b, c) / d, area2(a, p, c) / d, area2(a, b, p) / d);
                u >= 0.0 && v >= 0.0 && w >= 0.0
            })
        };
        assert!(!hit(15.0, 15.0), "the TIN spans the building");
        assert!(hit(5.0, 5.0) && hit(25.0, 25.0));
        assert!(errors(&g, &pts).iter().all(|e| e.is_some()));
    }
}
