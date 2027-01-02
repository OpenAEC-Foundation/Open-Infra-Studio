use std::collections::BTreeMap;

use serde::Serialize;

use super::soil::{Params, GAMMA_W};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum Method {
    Bishop,
    Fellenius,
}

impl Method {
    pub fn parse(s: &str) -> Option<Method> {
        match s.to_ascii_lowercase().as_str() {
            "bishop" | "b" => Some(Method::Bishop),
            "fellenius" | "f" | "ordinary" | "omsl" | "zweeds" => Some(Method::Fellenius),
            _ => None,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Method::Bishop => "Bishop",
            Method::Fellenius => "Fellenius",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct SBand {
    pub top: f64,
    pub bottom: f64,
    pub unit: usize,
}

#[derive(Clone, Copy, Debug, Serialize)]
pub struct Load {
    pub q: f64,
    pub from: f64,
    pub to: f64,
}

#[derive(Clone, Debug)]
pub struct Section {
    pub surface: Vec<[f64; 2]>,
    column_ends: Vec<(f64, Vec<SBand>)>,
    boundaries: Vec<Vec<[f64; 2]>>,
    pub units: Vec<Params>,
    pub phreatic: Water,
    pub load: Option<Load>,
    pub base: f64,
}

fn interp(line: &[[f64; 2]], x: f64) -> Option<f64> {
    if line.is_empty() {
        return None;
    }
    if x <= line[0][0] {
        return Some(line[0][1]);
    }
    if x >= line[line.len() - 1][0] {
        return Some(line[line.len() - 1][1]);
    }
    let i = line.partition_point(|p| p[0] < x).clamp(1, line.len() - 1);
    let (a, b) = (line[i - 1], line[i]);
    let d = b[0] - a[0];
    Some(if d.abs() < 1e-12 { b[1] } else { a[1] + (b[1] - a[1]) * (x - a[0]) / d })
}

fn layer_boundaries(columns: &[(f64, Vec<SBand>)]) -> Vec<Vec<[f64; 2]>> {
    let mut ended = Vec::new();
    let mut open: BTreeMap<(usize, usize), Vec<[f64; 2]>> = BTreeMap::new();
    for (x, bands) in columns {
        let mut seen = BTreeMap::new();
        let mut reached = BTreeMap::new();
        for band in bands.iter().rev() {
            let nth = *seen.entry(band.unit).and_modify(|n| *n += 1).or_insert(0);
            let mut line = open.remove(&(band.unit, nth)).unwrap_or_default();
            line.push([*x, band.bottom]);
            reached.insert((band.unit, nth), line);
        }
        ended.extend(std::mem::replace(&mut open, reached).into_values());
    }
    ended.extend(open.into_values());
    let across: Vec<Vec<[f64; 2]>> = ended.iter().filter(|line| line.len() < columns.len()).map(|line| level_to_the_ends(line, columns)).collect();
    ended.extend(across);
    ended
}

fn level_to_the_ends(line: &[[f64; 2]], columns: &[(f64, Vec<SBand>)]) -> Vec<[f64; 2]> {
    let (start, end) = (columns[0].0, columns[columns.len() - 1].0);
    let (left, right) = (line[0], line[line.len() - 1]);
    let mut across = vec![[start, left[1]]];
    across.extend(line);
    across.push([end, right[1]]);
    across.dedup();
    across
}

fn distance(line: &[[f64; 2]], [x, z]: [f64; 2]) -> f64 {
    let to = |[a, b]: [f64; 2]| (x - a).hypot(z - b);
    line.windows(2)
        .map(|pair| {
            let (dx, dz) = (pair[1][0] - pair[0][0], pair[1][1] - pair[0][1]);
            let along = ((x - pair[0][0]) * dx + (z - pair[0][1]) * dz) / (dx * dx + dz * dz);
            let t = along.clamp(0.0, 1.0);
            to([pair[0][0] + t * dx, pair[0][1] + t * dz])
        })
        .fold(to(line[0]), f64::min)
}

impl Section {
    pub fn ground(&self, x: f64) -> f64 {
        interp(&self.surface, x).unwrap_or(0.0)
    }

    pub fn water(&self, x: f64) -> f64 {
        interp(&self.phreatic.line, x).unwrap_or(f64::MIN)
    }

    pub fn new(surface: &[[f64; 2]], columns: Vec<(f64, Vec<SBand>)>, units: Vec<Params>, line: Vec<[f64; 2]>, load: Option<Load>, base: f64) -> Self {
        let mut corners = vec![surface[0]];
        for points in surface.windows(3) {
            let [[x, z], [a, b], [y, h]] = [points[0], points[1], points[2]];
            if ((b - z) * (y - x) - (h - z) * (a - x)).abs() > 1e-9 * (y - x) {
                corners.push([a, b]);
            }
        }
        corners.push(*surface.last().unwrap());
        let phreatic = Water::new(&corners, line);
        let boundaries = layer_boundaries(&columns);
        let mut columns = columns.into_iter().peekable();
        let mut ends: Vec<(f64, Vec<SBand>)> = Vec::new();
        while let Some((x, mut bands)) = columns.next() {
            if let Some(first) = bands.first_mut() {
                first.top = f64::INFINITY;
            }
            let right = columns.peek().map_or(f64::INFINITY, |next| (x + next.0) / 2.0);
            if let Some(last) = ends.last_mut().filter(|last| last.1 == bands) {
                last.0 = right;
            } else {
                ends.push((right, bands));
            }
        }
        Self { surface: corners, column_ends: ends, boundaries, units, phreatic, load, base }
    }

    fn column(&self, x: f64) -> &[SBand] {
        let i = self.column_ends.partition_point(|c| c.0 < x);
        self.column_ends.get(i).map(|c| c.1.as_slice()).unwrap_or(&[])
    }

    pub fn unit_at(&self, x: f64, z: f64) -> usize {
        let c = self.column(x);
        c.iter().find(|b| z <= b.top + 1e-9 && z >= b.bottom - 1e-9).or_else(|| if c.first().is_some_and(|b| z > b.top) { c.first() } else { c.last() }).map(|b| b.unit).unwrap_or(0)
    }

    fn column_weight(&self, x: f64, z_base: f64, z_top: f64) -> f64 {
        let zw = self.water(x);
        let c = self.column(x);
        let mut total = 0.0;
        let part = |lo: f64, hi: f64, p: &Params| -> f64 {
            if hi <= lo {
                return 0.0;
            }
            let wet = (zw.min(hi) - lo).max(0.0);
            let dry = (hi - lo) - wet;
            wet * p.gamma_sat + dry * p.gamma
        };
        let mut covered_top = f64::MIN;
        let mut covered_bottom = f64::MAX;
        for b in c {
            let (lo, hi) = (b.bottom.max(z_base), b.top.min(z_top));
            total += part(lo, hi, &self.units[b.unit]);
            covered_top = covered_top.max(b.top);
            covered_bottom = covered_bottom.min(b.bottom);
        }
        if let (Some(first), Some(last)) = (c.first(), c.last()) {
            if z_top > covered_top {
                total += part(covered_top.max(z_base), z_top, &self.units[first.unit]);
            }
            if z_base < covered_bottom {
                total += part(z_base, covered_bottom.min(z_top), &self.units[last.unit]);
            }
        }
        total
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct Circle {
    pub xc: f64,
    pub zc: f64,
    pub r: f64,
}

#[derive(Clone, Copy, Debug, Default, Serialize)]
pub struct WaterLoad {
    pub horizontal: f64,
    pub downward: f64,
    pub clockwise_moment: f64,
}

impl WaterLoad {
    fn add(&mut self, a: [f64; 3], b: [f64; 3], circle: &Circle) {
        let [x, z, p] = a;
        let [dx, dz] = [b[0] - x, b[1] - z];
        let q = b[2];
        if p + q <= 0.0 { return }
        let mean = GAMMA_W * (p + q) / 2.0;
        let at = (p + 2.0 * q) / (3.0 * (p + q));
        let horizontal = mean * dz;
        let downward = mean * dx;
        self.horizontal += horizontal;
        self.downward += downward;
        self.clockwise_moment += downward * (x + at * dx - circle.xc) + horizontal * (z + at * dz - circle.zc);
    }
}

#[derive(Clone, Debug)]
struct WetFace {
    left: [f64; 3],
    right: [f64; 3],
}

impl WetFace {
    fn at(&self, x: f64) -> [f64; 3] {
        let [a, z, p] = self.left;
        let [b, y, q] = self.right;
        let t = ((x - a) / (b - a)).clamp(0.0, 1.0);
        [a + t * (b - a), z + t * (y - z), p + t * (q - p)]
    }
}

#[derive(Clone, Debug)]
pub struct Water {
    line: Vec<[f64; 2]>,
    faces: Vec<WetFace>,
    pub levels: Option<[f64; 2]>,
}

impl Water {
    pub fn banks(&self, surface: &[[f64; 2]]) -> Option<[Bank; 2]> {
        let start = self.faces.first()?.left[0];
        let end = self.faces.last()?.right[0];
        let [crest, top] = *surface.iter().filter(|p| start < p[0] && p[0] < end).max_by(|a, b| a[1].total_cmp(&b[1]))?;
        let (left, right) = self.faces.split_at(self.faces.partition_point(|f| f.right[0] <= crest));
        let bank = |faces: &[WetFace], [x, z, depth]: [f64; 3]| {
            let mut range = [z, z];
            let mut share = 0.0_f64;
            for face in faces {
                for [_, ground, d] in [face.left, face.right] {
                    range = [range[0].min(ground + d), range[1].max(ground + d)];
                    share = share.max(d / (top - ground));
                }
            }
            (depth == 0.0).then_some(Bank { shore: [x, z], range, share })
        };
        Some([bank(left, left.last()?.right)?, bank(right, right.first()?.left)?])
    }

    pub fn supporting_banks(&self, surface: &[[f64; 2]]) -> Option<[Bank; 2]> {
        self.banks(surface).filter(|banks| banks.iter().all(|bank| bank.share >= SUPPORTING_SHARE - 1e-9))
    }

    pub fn new(surface: &[[f64; 2]], line: Vec<[f64; 2]>) -> Self {
        let mut xs: Vec<_> = surface.iter().map(|p| p[0]).collect();
        if let (Some(&a), Some(&b)) = (xs.first(), xs.last()) {
            xs.extend(line.iter().map(|p| p[0]).filter(|&x| a < x && x < b));
        }
        xs.sort_by(f64::total_cmp);
        xs.dedup();
        let mut low = f64::INFINITY;
        let mut high = f64::NEG_INFINITY;
        let mut faces = Vec::new();
        let points: Vec<_> = xs.into_iter().map(|x| {
            let z = interp(surface, x).unwrap_or_default();
            [x, z, interp(&line, x).unwrap_or(z) - z]
        }).collect();
        for pair in points.windows(2) {
            let [mut left, mut right] = [pair[0], pair[1]];
            let [x, z, d] = left;
            let [y, top, e] = right;
            if d <= 0.0 && e <= 0.0 {
                continue;
            }
            if d < 0.0 || e < 0.0 {
                let t = d / (d - e);
                let shore = [x + t * (y - x), z + t * (top - z), 0.0];
                if d < 0.0 { left = shore } else { right = shore }
            }
            if left[0] < right[0] {
                for p in [left, right] {
                    low = low.min(p[1] + p[2]);
                    high = high.max(p[1] + p[2]);
                }
                faces.push(WetFace { left, right });
            }
        }
        Self { line, faces, levels: (low <= high).then_some([low, high]) }
    }
}

const SUPPORTING_SHARE: f64 = 0.1;

pub struct Bank {
    pub shore: [f64; 2],
    pub range: [f64; 2],
    share: f64,
}

#[derive(Clone, Debug, Serialize)]
pub struct Slice {
    pub x: f64,
    pub b: f64,
    pub z_top: f64,
    pub z_base: f64,
    pub alpha: f64,
    pub w: f64,
    pub water: WaterLoad,
    pub side_water: f64,
    pub u: f64,
    pub c: f64,
    pub phi: f64,
    pub unit: usize,
}

#[derive(Clone, Debug)]
pub struct Cut {
    pub slices: Vec<Slice>,
    pub entry: f64,
    pub exit: f64,
    pub depth: f64,
    pub water: WaterLoad,
    radius: f64,
    pub submerged: bool,
}

fn slice_edges(sec: &Section, c: &Circle, xa: f64, xb: f64, n: usize) -> Vec<f64> {
    let mut breaks = vec![xa, xb];
    let mut include = |x: f64| {
        if xa < x && x < xb {
            breaks.push(x);
        }
    };
    for &[x, _] in &sec.surface {
        include(x);
    }
    if let Some(load) = sec.load {
        include(load.from);
        include(load.to);
    }
    for face in &sec.phreatic.faces {
        if face.left[2] == 0.0 { include(face.left[0]) }
        if face.right[2] == 0.0 { include(face.right[0]) }
    }
    let mut left = xa;
    for &(right, ref column) in &sec.column_ends {
        if right <= left { continue }
        let end = right.min(xb);
        include(end);
        for layer in column.iter().skip(1) {
            let dz = c.zc - layer.top;
            if (0.0..=c.r).contains(&dz) {
                let dx = ((c.r - dz) * (c.r + dz)).sqrt();
                for x in [c.xc - dx, c.xc + dx] {
                    if left < x && x < end { include(x) }
                }
            }
        }
        if end == xb { break }
        left = end;
    }
    let mut left = xa;
    for right in sec.phreatic.line.iter().map(|p| p[0]).filter(|x| *x > xa && *x < xb).chain([xb]) {
        include(right);
        let z = sec.water(left);
        let (dx, dz) = (right - left, sec.water(right) - z);
        if dx <= 0.0 { continue }
        let len = dx.hypot(dz);
        let (tx, tz) = (dx / len, dz / len);
        let offset = (c.zc - z) * tx - (c.xc - left) * tz;
        if offset.abs() < c.r {
            let half = ((c.r - offset) * (c.r + offset)).sqrt();
            for d in [-half, half] {
                let x = c.xc + offset * tz + d * tx;
                if left < x && x < right && z + (x - left) * dz / dx <= c.zc {
                    include(x);
                }
            }
        }
        left = right;
    }
    breaks.sort_by(f64::total_cmp);
    breaks.dedup_by(|a, b| (*a - *b).abs() < 1e-8);
    let angle = |x: f64| ((x - c.xc) / c.r).clamp(-1.0, 1.0).asin();
    let step = (angle(xb) - angle(xa)) / n as f64;
    let mut edges = Vec::with_capacity(n + breaks.len());
    for w in breaks.windows(2) {
        edges.push(w[0]);
        let start = angle(w[0]);
        let span = angle(w[1]) - start;
        let count = (span / step).ceil() as usize;
        for i in 1..count {
            edges.push(c.xc + c.r * (start + span * i as f64 / count as f64).sin());
        }
    }
    edges.push(xb);
    edges
}

pub fn slices(sec: &Section, c: &Circle, n: usize) -> Option<Cut> {
    let (x0, x1) = (sec.surface.first()?[0], sec.surface.last()?[0]);
    let lo = (c.xc - c.r).max(x0);
    let hi = (c.xc + c.r).min(x1);
    if hi - lo < 0.5 {
        return None;
    }
    let arc = |x: f64| c.zc - (c.r * c.r - (x - c.xc).powi(2)).max(0.0).sqrt();
    let f = |x: f64| sec.ground(x) - arc(x);
    let steps = 240;
    let mut xs: Vec<f64> = (0..=steps).map(|i| lo + (hi - lo) * i as f64 / steps as f64).collect();
    xs.extend(sec.surface.iter().map(|p| p[0]).filter(|x| *x > lo && *x < hi));
    xs.sort_by(f64::total_cmp);
    let root = |mut a: f64, mut b: f64| {
        for _ in 0..50 {
            let m = 0.5 * (a + b);
            if (f(a) > 0.0) == (f(m) > 0.0) { a = m } else { b = m }
        }
        0.5 * (a + b)
    };
    let mut runs: Vec<(f64, f64, bool, bool)> = Vec::new();
    let mut start: Option<(f64, bool)> = None;
    for w in xs.windows(2) {
        let (a, b) = (w[0], w[1]);
        let (fa, fb) = (f(a) > 0.0, f(b) > 0.0);
        if start.is_none() && fa {
            start = Some((a, true));
        }
        if !fa && fb {
            start = Some((root(a, b), false));
        }
        if fa && !fb {
            if let Some((s, open)) = start.take() {
                runs.push((s, root(a, b), open, false));
            }
        }
    }
    if let Some((s, open)) = start {
        runs.push((s, hi, open, true));
    }
    let (xa, xb, open_a, open_b) = runs.into_iter().max_by(|p, q| (p.1 - p.0).total_cmp(&(q.1 - q.0)))?;
    if open_a || open_b || xb - xa < 0.5 || arc(c.xc.clamp(xa, xb)) < sec.base - 1e-6 {
        return None;
    }
    let edges = slice_edges(sec, c, xa, xb, n);
    let mut out = Vec::with_capacity(edges.len() - 1);
    let mut depth = 0.0f64;
    let mut water = WaterLoad::default();
    let faces = &sec.phreatic.faces;
    let mut faces = &faces[faces.partition_point(|face| face.right[0] <= xa)..];
    let has_water = faces.first().is_some_and(|face| face.left[0] < xb);
    let mut left_thrust = 0.0;
    for pair in edges.windows(2) {
        let (left, right) = (pair[0], pair[1]);
        let bw = right - left;
        let x = (left + right) / 2.0;
        let z_top = sec.ground(x);
        let z_base = arc(x);
        depth = depth.max(z_top - z_base);
        let alpha = ((x - c.xc) / c.r).clamp(-1.0, 1.0).asin();
        let zw = sec.water(x);
        let mut w = sec.column_weight(x, z_base, z_top.max(z_base)) * bw;
        if let Some(l) = sec.load {
            if x >= l.from.min(l.to) && x <= l.from.max(l.to) {
                w += l.q * bw;
            }
        }
        let u = GAMMA_W * (zw - z_base).max(0.0);
        let unit = sec.unit_at(x, z_base);
        let p = &sec.units[unit];
        let mut load = WaterLoad::default();
        while let Some(face) = faces.first() {
            if face.left[0] >= right { break }
            if face.right[0] > left {
                load.add(face.at(left), face.at(right), c);
            }
            if face.right[0] > right { break }
            faces = &faces[1..];
        }
        water.horizontal += load.horizontal;
        water.downward += load.downward;
        water.clockwise_moment += load.clockwise_moment;
        let right_thrust = if has_water && right < xb {
            let head = sec.water(right);
            let bottom = arc(right);
            let height = (head.min(sec.ground(right)) - bottom).max(0.0);
            GAMMA_W * height * (head - bottom - 0.5 * height)
        } else {
            0.0
        };
        let side_water = left_thrust - right_thrust;
        left_thrust = right_thrust;
        out.push(Slice { x, b: bw, z_top, z_base, alpha: alpha.to_degrees(), w, water: load, side_water, u, c: p.c, phi: p.phi, unit });
    }
    let level = sec.water(xa);
    let submerged = water.downward > 0.0
        && sec.water(xb) == level
        && sec.ground(xa).max(sec.ground(xb)) <= level
        && sec.phreatic.line.iter().all(|&[x, z]| x <= xa || x >= xb || z == level)
        && sec.surface.iter().all(|&[x, z]| x <= xa || x >= xb || z <= level);
    Some(Cut { slices: out, entry: xa, exit: xb, depth, water, radius: c.r, submerged })
}

const BALANCED: f64 = 2e-4;

pub fn factor(cut: &Cut, method: Method) -> Option<(f64, f64)> {
    let slices = &cut.slices;
    let weight = |s: &Slice| if cut.submerged { s.w - GAMMA_W * (s.z_top - s.z_base) * s.b } else { s.w };
    let along = |s: &Slice| weight(s) * s.alpha.to_radians().sin();
    let mut drive: f64 = slices.iter().map(along).sum();
    let gross: f64 = slices.iter().map(|s| along(s).abs()).sum();
    if !cut.submerged {
        drive += cut.water.clockwise_moment / cut.radius;
    }
    if drive.abs() <= BALANCED * gross {
        return None;
    }
    let dir = drive.signum();
    let d = drive.abs();
    let fell = || -> f64 {
        slices
            .iter()
            .map(|s| {
                let a = dir * s.alpha.to_radians();
                let l = s.b / a.cos();
                let normal = if cut.submerged {
                    weight(s) * a.cos()
                } else {
                    (s.w + s.water.downward) * a.cos() + (s.water.horizontal + s.side_water) * s.alpha.to_radians().sin() - s.u * l
                };
                s.c * l + normal.max(0.0) * s.phi.to_radians().tan()
            })
            .sum::<f64>()
            / d
    };
    let f0 = fell();
    match method {
        Method::Fellenius => Some((f0, dir)),
        Method::Bishop => {
            let mut terms = Vec::with_capacity(slices.len());
            for s in slices {
                let a = dir * s.alpha.to_radians();
                let t = s.phi.to_radians().tan();
                let sin = a.sin();
                let toe = (sin - s.b / (2.0 * cut.radius)).min(0.0);
                let toe_cos = (1.0 - toe * toe).max(0.0).sqrt();
                let vertical = if cut.submerged { weight(s) } else { s.w + s.water.downward - s.u * s.b };
                let strength = s.c * s.b + vertical.max(0.0) * t;
                terms.push((strength, a.cos(), sin * t, toe_cos, toe * t));
            }
            let mut f = f0.max(0.05);
            for _ in 0..200 {
                let mut num = 0.0;
                for &(strength, cos, friction, toe_cos, toe_friction) in &terms {
                    if toe_cos + toe_friction / f < 0.2 {
                        return None;
                    }
                    num += strength / (cos + friction / f);
                }
                let next = num / d;
                if (next - f).abs() < 1e-7 {
                    return Some((next, dir));
                }
                f = next;
            }
            Some((f, dir))
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct Trial {
    pub circle: Circle,
    pub f: f64,
    pub direction: f64,
    pub entry: f64,
    pub exit: f64,
}

#[derive(Clone, Copy, Debug)]
pub struct Search {
    pub method: Method,
    pub nx: usize,
    pub nz: usize,
    pub tangents: usize,
    pub slices: usize,
    pub min_depth: f64,
}

impl Default for Search {
    fn default() -> Self {
        Search { method: Method::Bishop, nx: 21, nz: 15, tangents: 16, slices: 50, min_depth: 0.5 }
    }
}

pub fn evaluate(sec: &Section, c: &Circle, s: &Search, method: Method) -> Option<Trial> {
    if c.r < 0.5 {
        return None;
    }
    let cut = slices(sec, c, s.slices)?;
    if cut.depth < s.min_depth {
        return None;
    }
    let (f, dir) = factor(&cut, method)?;
    (f.is_finite() && f > 0.0).then_some(Trial { circle: *c, f, direction: dir, entry: cut.entry, exit: cut.exit })
}

#[derive(Clone, Debug, Serialize)]
pub struct Outcome {
    pub critical: Trial,
    pub left: Option<Trial>,
    pub right: Option<Trial>,
    pub grid: Vec<[f64; 3]>,
    pub grid_box: [f64; 4],
    pub tried: usize,
}

const MIN_STEP: f64 = 0.02;

fn refine_through_crossings(sec: &Section, s: &Search, mut best: Trial, tried: &mut usize) -> Trial {
    let mut scale = 0.5;
    loop {
        let c = best.circle;
        let (entry, exit) = (best.entry, best.exit);
        let (za, zb) = (sec.ground(entry), sec.ground(exit));
        let dx = exit - entry;
        let dz = zb - za;
        if scale * dx.hypot(dz) <= MIN_STEP {
            return best;
        }
        for offset in [-scale, scale] {
            let xc = c.xc - offset * dz;
            let zc = c.zc + offset * dx;
            if zc <= za.max(zb) {
                continue;
            }
            let r = (xc - entry).hypot(zc - za);
            *tried += 1;
            if let Some(t) = evaluate(sec, &Circle { xc, zc, r }, s, s.method) {
                if t.direction == best.direction && t.f < best.f {
                    best = t;
                }
            }
        }
        scale *= 0.5;
    }
}

fn refine(sec: &Section, s: &Search, mut cur: Trial, mut steps: [f64; 3], tried: &mut usize) -> Trial {
    while steps.iter().any(|d| *d > MIN_STEP) {
        let mut moved = false;
        for k in 0..3 {
            for sign in [-1.0, 1.0] {
                let c = cur.circle;
                let zt = c.zc - c.r;
                let (mut xc, mut zc, mut zt2) = (c.xc, c.zc, zt);
                match k {
                    0 => xc += sign * steps[0],
                    1 => zc += sign * steps[1],
                    _ => zt2 += sign * steps[2],
                }
                *tried += 1;
                if let Some(t) = evaluate(sec, &Circle { xc, zc, r: zc - zt2 }, s, s.method) {
                    if t.direction == cur.direction && t.f < cur.f - 1e-9 {
                        cur = t;
                        moved = true;
                    }
                }
            }
        }
        if !moved {
            for d in steps.iter_mut() {
                *d *= 0.5;
            }
        }
    }
    refine_through_crossings(sec, s, cur, tried)
}

fn keep_lower(best: &mut Option<Trial>, trial: Trial) {
    if best.as_ref().is_none_or(|b| trial.f < b.f) {
        *best = Some(trial);
    }
}

pub fn search(sec: &Section, s: &Search) -> Option<Outcome> {
    let (x0, x1) = (sec.surface.first()?[0], sec.surface.last()?[0]);
    let (zmin, zmax) = sec.surface.iter().fold((f64::MAX, f64::MIN), |a, p| (a.0.min(p[1]), a.1.max(p[1])));
    let h = (zmax - zmin).max(1.0);
    let width = x1 - x0;
    let (gx0, gx1) = (x0 + 0.05 * width, x1 - 0.05 * width);
    let (gz0, gz1) = (zmax + 0.2 * h, zmax + 2.5 * h + 2.0);
    let deepest = (zmin - 2.0 * h - 5.0).max(sec.base + 0.05);
    let mut levels: Vec<f64> = (0..s.tangents.max(2)).map(|i| zmin - 0.1 - (zmin - 0.1 - deepest) * i as f64 / (s.tangents.max(2) - 1) as f64).collect();
    let face_top = zmax - s.min_depth;
    if face_top > zmin {
        levels.extend((0..6).map(|i| zmin + (face_top - zmin) * (i as f64 + 0.5) / 6.0));
    }
    levels.sort_by(|a, b| b.total_cmp(a));
    levels.dedup_by(|a, b| (*a - *b).abs() < 0.02);
    let tangents = levels.len() + sec.boundaries.len();
    let mut starts = vec![[None, None]; tangents];
    let mut tried = 0;
    let mut grid = Vec::new();
    let centres_at = |i: usize| {
        let xc = gx0 + (gx1 - gx0) * i as f64 / (s.nx - 1).max(1) as f64;
        let mut best = vec![[None, None]; tangents];
        let mut lowest = Vec::new();
        let mut tried = 0;
        for j in 0..s.nz {
            let zc = gz0 + (gz1 - gz0) * j as f64 / (s.nz - 1).max(1) as f64;
            let at_levels = levels.iter().map(|zt| zc - zt);
            let at_boundaries = sec.boundaries.iter().map(|line| distance(line, [xc, zc]) + 0.01);
            let mut here = f64::INFINITY;
            for (r, [left, right]) in at_levels.chain(at_boundaries).zip(&mut best) {
                if zc - r <= deepest - 0.01 {
                    continue;
                }
                tried += 1;
                if let Some(t) = evaluate(sec, &Circle { xc, zc, r }, s, s.method) {
                    here = here.min(t.f);
                    keep_lower(if t.direction > 0.0 { left } else { right }, t);
                }
            }
            if here.is_finite() {
                lowest.push([xc, zc, here]);
            }
        }
        (best, lowest, tried)
    };
    let workers = crate::cores::count().min(8);
    crate::cores::in_order(s.nx, workers, || &centres_at, |(best, lowest, more)| {
        for (start, found) in starts.iter_mut().flatten().zip(best.into_iter().flatten()) {
            if let Some(t) = found {
                keep_lower(start, t);
            }
        }
        grid.extend(lowest);
        tried += more;
        true
    });
    let steps = [(gx1 - gx0) / (s.nx - 1).max(1) as f64, (gz1 - gz0) / (s.nz - 1).max(1) as f64, (zmin - deepest) / s.tangents.max(2) as f64];
    let mut minima = [None, None];
    let starts: Vec<(usize, Trial)> = starts.into_iter().flat_map(|pair| pair.into_iter().enumerate()).filter_map(|(side, start)| Some((side, start?))).collect();
    let refined = |i: usize| {
        let (side, start) = &starts[i];
        let mut tried = 0;
        (*side, refine(sec, s, start.clone(), steps, &mut tried), tried)
    };
    crate::cores::in_order(starts.len(), workers, || &refined, |(side, trial, more)| {
        keep_lower(&mut minima[side], trial);
        tried += more;
        true
    });
    let [left, right] = minima;
    let critical = left.iter().chain(&right).min_by(|a, b| a.f.total_cmp(&b.f))?.clone();
    Some(Outcome { critical, left, right, grid, grid_box: [gx0, gz0, gx1, gz1], tried })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::civiel::geotechnics::soil;

    fn homogeneous(surface: Vec<[f64; 2]>, base: f64, c: f64, phi: f64, gamma: f64) -> Section {
        let mut p = soil::row("klei_schoon_matig").unwrap().params();
        p.c = c;
        p.phi = phi;
        p.gamma = gamma;
        p.gamma_sat = gamma;
        Section::new(&surface, vec![(0.0, vec![SBand { top: 1000.0, bottom: base, unit: 0 }])], vec![p], vec![[0.0, base - 100.0]], None, base)
    }

    #[test]
    fn acads_simple_slope() {
        let sec = homogeneous(vec![[20.0, 25.0], [30.0, 25.0], [50.0, 35.0], [70.0, 35.0]], 20.0, 3.0, 19.6, 20.0);
        let b = search(&sec, &Search::default()).unwrap();
        let f = search(&sec, &Search { method: Method::Fellenius, ..Search::default() }).unwrap();
        let (fb, ff) = (b.critical.f, f.critical.f);
        println!("ACADS 1(a): Bishop {fb:.4} at {:?}, Fellenius {ff:.4} at {:?}", b.critical.circle, f.critical.circle);
        assert!((0.97..=0.987).contains(&fb), "Bishop {fb:.5} at {:?}", b.critical.circle);
        assert!((0.92..=0.97).contains(&ff), "Fellenius {ff:.3}");
        assert!(ff < fb);
        assert_eq!(b.critical.direction, 1.0);
        assert!(b.critical.entry < 31.0 && b.critical.exit > 48.0, "{:?}", b.critical);
    }

    #[test]
    fn taylor_undrained_toe_circle() {
        let h = 10.0;
        let run = h / 60f64.to_radians().tan();
        let sec = homogeneous(vec![[0.0, 0.0], [30.0, 0.0], [30.0 + run, h], [80.0, h]], -30.0, 20.0, 0.0, 20.0);
        for m in [Method::Bishop, Method::Fellenius] {
            let o = search(&sec, &Search { method: m, ..Search::default() }).unwrap();
            let ns = 20.0 / (o.critical.f * 20.0 * h);
            println!("Taylor φ = 0, 60°: {m:?} F {:.4}, Ns {ns:.4}", o.critical.f);
            assert!((ns - 0.191).abs() < 0.004, "{m:?}: Ns {ns:.4} at {:?}", o.critical);
        }
    }

    #[test]
    fn cohesionless_slope_tends_to_the_infinite_slope() {
        let sec = homogeneous(vec![[0.0, 0.0], [20.0, 0.0], [40.0, 10.0], [60.0, 10.0]], -10.0, 0.0, 30.0, 18.0);
        let o = search(&sec, &Search { min_depth: 0.2, ..Search::default() }).unwrap();
        let inf = 30f64.to_radians().tan() / 0.5;
        println!("infinite slope: F {:.4} against tan φ'/tan β {inf:.4}", o.critical.f);
        assert!(o.critical.f >= inf - 0.01 && o.critical.f < inf * 1.06, "{} vs {inf}", o.critical.f);
    }

    #[test]
    fn water_lowers_the_factor_and_a_load_too() {
        let mut sec = homogeneous(vec![[0.0, 0.0], [10.0, 0.0], [16.0, 3.0], [40.0, 3.0]], -10.0, 5.0, 25.0, 18.0);
        sec.units[0].gamma_sat = 19.0;
        let dry = search(&sec, &Search::default()).unwrap().critical.f;
        sec.phreatic = Water::new(&sec.surface, vec![[0.0, -0.5], [40.0, 2.0]]);
        let wet = search(&sec, &Search::default()).unwrap().critical.f;
        sec.load = Some(Load { q: 20.0, from: 16.0, to: 22.0 });
        let loaded = search(&sec, &Search::default()).unwrap().critical.f;
        assert!(wet < dry && loaded < wet, "{dry} {wet} {loaded}");
        let mirror = homogeneous(vec![[0.0, 3.0], [24.0, 3.0], [30.0, 0.0], [40.0, 0.0]], -10.0, 5.0, 25.0, 18.0);
        let o = search(&mirror, &Search::default()).unwrap();
        assert_eq!(o.critical.direction, -1.0);
        assert!((o.critical.f - dry).abs() < 0.02, "{} vs {dry}", o.critical.f);
    }

    #[test]
    fn water_against_a_frictionless_slope_gives_the_same_moment_balance_for_both_methods() {
        let mut sec = homogeneous(vec![[0.0, 0.0], [10.0, 0.0], [20.0, 5.0], [30.0, 5.0]], -10.0, 15.0, 0.0, 18.0);
        let c = Circle { xc: 16.0, zc: 12.0, r: 14.0 };
        sec.phreatic = Water::new(&sec.surface, vec![[0.0, 3.0]]);
        let sl = slices(&sec, &c, 400).unwrap();
        assert!((sl.water.horizontal - 44.145).abs() < 1e-9);
        assert!((sl.water.clockwise_moment + 1074.195).abs() < 1e-9);
        let b = factor(&sl, Method::Bishop).unwrap().0;
        let f = factor(&sl, Method::Fellenius).unwrap().0;
        assert!((b - f).abs() < 1e-9);
        assert!((b - 1.472683879).abs() < 0.0001);
    }
}
