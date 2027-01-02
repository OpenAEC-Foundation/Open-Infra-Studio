use super::doorsnede::Label;
use super::levering::Terrains;
use crate::lang::{tr, tr_format, DecimalMark};
use crate::things::views::section::{Nearby, Strip};
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::f64::consts::{FRAC_PI_2, PI};

use ocs_plugin_api::host::codec::entities::{TextHorizontalAlignment, TextVerticalAlignment};
use ocs_plugin_api::host::codec::{CadDocument, EntityType, Handle, LwPolyline, Vector2};

use super::stationing::{Equations, Stationing, Typed};
use super::{nice_step, record, Ctx, Maaiveld, Out};
use crate::gis::crs::XY;
use crate::hoogte::nap;
use crate::nlcs::{Element, LayerSpec};

#[derive(Clone, Debug, PartialEq)]
pub enum Seg {
    Line { a: XY, b: XY },
    Arc { c: XY, r: f64, a0: f64, sweep: f64 },
    Spiral { a: XY, dir: f64, len: f64, k0: f64, k1: f64 },
}

const SPIRAL_SPLITS: usize = 16_384;

const GL_X: [f64; 5] = [0.148_874_338_981_631_2, 0.433_395_394_129_247_2, 0.679_409_568_299_024_4, 0.865_063_366_688_984_5, 0.973_906_528_517_171_7];
const GL_W: [f64; 5] = [0.295_524_224_714_752_9, 0.269_266_719_309_996_3, 0.219_086_362_515_982, 0.149_451_349_150_580_6, 0.066_671_344_308_688_1];

pub fn clothoid_local(k0: f64, c: f64, s: f64) -> XY {
    if s.abs() < 1e-300 {
        return [0.0, 0.0];
    }
    let turn = k0.abs().max((k0 + c * s).abs()) * s.abs();
    let n = ((turn / 0.3).ceil() as usize).clamp(1, 20_000);
    let h = s / n as f64;
    let (mut x, mut y) = (0.0, 0.0);
    for i in 0..n {
        let mid = (i as f64 + 0.5) * h;
        for (xi, wi) in GL_X.iter().zip(GL_W) {
            for t in [mid - xi * h / 2.0, mid + xi * h / 2.0] {
                let th = k0 * t + c * t * t / 2.0;
                x += wi * th.cos();
                y += wi * th.sin();
            }
        }
    }
    [x * h / 2.0, y * h / 2.0]
}

impl Seg {
    pub fn length(&self) -> f64 {
        match self {
            Seg::Line { a, b } => (b[0] - a[0]).hypot(b[1] - a[1]),
            Seg::Arc { r, sweep, .. } => r * sweep.abs(),
            Seg::Spiral { len, .. } => *len,
        }
    }

    pub fn at(&self, s: f64) -> (XY, f64) {
        match self {
            Seg::Line { a, b } => {
                let len = self.length().max(1e-12);
                let t = s / len;
                ([a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t], (b[1] - a[1]).atan2(b[0] - a[0]))
            }
            Seg::Arc { c, r, a0, sweep } => {
                let sign = sweep.signum();
                let ang = a0 + sign * s / r;
                ([c[0] + r * ang.cos(), c[1] + r * ang.sin()], ang + sign * FRAC_PI_2)
            }
            Seg::Spiral { a, dir, len, k0, k1 } => {
                let c = (k1 - k0) / len.max(1e-300);
                let l = clothoid_local(*k0, c, s);
                let (sn, cs) = dir.sin_cos();
                ([a[0] + cs * l[0] - sn * l[1], a[1] + sn * l[0] + cs * l[1]], dir + k0 * s + c * s * s / 2.0)
            }
        }
    }

    pub fn curvature(&self, s: f64) -> f64 {
        match self {
            Seg::Line { .. } => 0.0,
            Seg::Arc { r, sweep, .. } => sweep.signum() / r,
            Seg::Spiral { len, k0, k1, .. } => k0 + (k1 - k0) * (s / len.max(1e-300)).clamp(0.0, 1.0),
        }
    }

    pub fn spiral_a(&self) -> Option<f64> {
        match self {
            Seg::Spiral { len, k0, k1, .. } => ((k1 - k0).abs() > 1e-300).then(|| (len / (k1 - k0).abs()).sqrt()),
            Seg::Line { .. } | Seg::Arc { .. } => None,
        }
    }

    pub fn offset_point(&self, s: f64, d: f64) -> XY {
        let (p, dir) = self.at(s);
        [p[0] + dir.sin() * d, p[1] - dir.cos() * d]
    }

    pub fn spiral_between(p0: XY, p1: XY, len: f64, k0: f64, k1: f64) -> Option<Seg> {
        if len <= 0.0 {
            return None;
        }
        let local = clothoid_local(k0, (k1 - k0) / len, len);
        let (chord, want) = ((p1[0] - p0[0]).hypot(p1[1] - p0[1]), local[0].hypot(local[1]));
        if (chord - want).abs() > SPIRAL_CHORD_SLACK * len.max(1.0) {
            return None;
        }
        let dir = (p1[1] - p0[1]).atan2(p1[0] - p0[0]) - local[1].atan2(local[0]);
        Some(Seg::Spiral { a: p0, dir, len, k0, k1 })
    }

    fn split_where_it_changes_direction(self) -> Vec<Seg> {
        const SHORTEST: f64 = 1e-9;
        let straight_at = |len: f64, k0: f64, k1: f64| len * k0 / (k0 - k1);
        match self {
            Seg::Spiral { a, dir, len, k0, k1 } if k0 * k1 < 0.0 && (SHORTEST..len - SHORTEST).contains(&straight_at(len, k0, k1)) => {
                let to_straight = straight_at(len, k0, k1);
                let (middle, heading) = self.at(to_straight);
                vec![
                    Seg::Spiral { a, dir, len: to_straight, k0, k1: 0.0 },
                    Seg::Spiral { a: middle, dir: heading, len: len - to_straight, k0: 0.0, k1 },
                ]
            }
            _ => vec![self],
        }
    }

    fn continued_by(&self, next: &Seg) -> Option<Seg> {
        let (Seg::Spiral { a, dir, len, k0, k1 }, Seg::Spiral { len: more, k0: from, k1: to, .. }) = (self, next) else { return None };
        let (change, changes_on) = ((k1 - k0) / len, (to - from) / more);
        let one_curve = k0 * to < 0.0 && *k1 == 0.0 && *from == 0.0 && (change - changes_on).abs() <= 1e-6 * change.abs();
        let whole = Seg::Spiral { a: *a, dir: *dir, len: ((len + more) * 1e9).round() / 1e9, k0: *k0, k1: *to };
        let passes_through = |s: f64| {
            let (here, there) = (whole.at(len + s).0, next.at(s).0);
            (here[0] - there[0]).hypot(here[1] - there[1]) <= 1e-5 * (len + more)
        };
        (one_curve && passes_through(0.0) && passes_through(*more)).then_some(whole)
    }

    fn gives_way_at_an_end(&self) -> f64 {
        match self {
            Seg::Line { .. } => self.length() / 2.0,
            Seg::Arc { .. } => {
                let (a, b) = (self.at(0.0).0, self.at(self.length()).0);
                1e-4 * (b[0] - a[0]).hypot(b[1] - a[1])
            }
            Seg::Spiral { len, .. } => SPIRAL_CHORD_SLACK / 2.0 * len.max(1.0),
        }
    }

    pub fn from_bulge(a: XY, b: XY, bulge: f64) -> Seg {
        let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
        let chord = dx.hypot(dy);
        if bulge.abs() < 1e-9 || chord < 1e-12 {
            return Seg::Line { a, b };
        }
        let theta = 4.0 * bulge.atan();
        let r = chord / (2.0 * (theta / 2.0).sin());
        let h = r * (theta / 2.0).cos();
        let mid = [(a[0] + b[0]) / 2.0, (a[1] + b[1]) / 2.0];
        let c = [mid[0] - dy / chord * h, mid[1] + dx / chord * h];
        Seg::Arc { c, r: r.abs(), a0: (a[1] - c[1]).atan2(a[0] - c[0]), sweep: theta }
    }

    pub fn offset(&self, d: f64) -> Option<Seg> {
        match self {
            Seg::Line { a, b } => {
                let dir = (b[1] - a[1]).atan2(b[0] - a[0]);
                let n = [dir.sin() * d, -dir.cos() * d];
                Some(Seg::Line { a: [a[0] + n[0], a[1] + n[1]], b: [b[0] + n[0], b[1] + n[1]] })
            }
            Seg::Arc { c, r, a0, sweep } => {
                let r2 = r + sweep.signum() * d;
                (r2 > 1e-9).then_some(Seg::Arc { c: *c, r: r2, a0: *a0, sweep: *sweep })
            }
            Seg::Spiral { .. } => None,
        }
    }

    pub fn vertices(&self, d: f64, tol: f64) -> Vec<(XY, f64)> {
        match self {
            Seg::Line { .. } => vec![(self.offset_point(0.0, d), 0.0)],
            Seg::Arc { sweep, .. } => vec![(self.offset_point(0.0, d), (sweep / 4.0).tan())],
            Seg::Spiral { len, .. } => {
                let len = *len;
                let turn = (self.at(len).1 - self.at(0.0).1).abs().max(self.curvature(0.0).abs().max(self.curvature(len).abs()) * len);
                let n = ((turn / 0.2).ceil() as usize).clamp(1, 4096);
                let mut out = Vec::new();
                let mut splits = SPIRAL_SPLITS;
                for i in 0..n {
                    self.arcs(len * i as f64 / n as f64, len * (i + 1) as f64 / n as f64, d, tol.max(1e-9), 0, &mut splits, &mut out);
                }
                out
            }
        }
    }

    fn arcs(&self, s0: f64, s1: f64, d: f64, tol: f64, depth: u32, splits: &mut usize, out: &mut Vec<(XY, f64)>) {
        let (p0, p1) = (self.offset_point(s0, d), self.offset_point(s1, d));
        let turn = self.at(s1).1 - self.at(s0).1;
        let bulge = (turn / 4.0).tan();
        let (dx, dy) = (p1[0] - p0[0], p1[1] - p0[1]);
        let chord = dx.hypot(dy).max(1e-300);
        let stray = |q: XY| -> f64 {
            if turn.abs() < 1e-12 {
                return ((q[0] - p0[0]) * dy - (q[1] - p0[1]) * dx).abs() / chord;
            }
            let r = chord / (2.0 * (turn / 2.0).sin());
            let h = r * (turn / 2.0).cos();
            let c = [(p0[0] + p1[0]) / 2.0 - dy / chord * h, (p0[1] + p1[1]) / 2.0 + dx / chord * h];
            ((q[0] - c[0]).hypot(q[1] - c[1]) - r.abs()).abs()
        };
        let worst = [0.2, 0.5, 0.8].iter().map(|t| stray(self.offset_point(s0 + (s1 - s0) * t, d))).fold(0.0, f64::max);
        if depth < 24 && worst > tol && *splits > 0 {
            *splits -= 1;
            let sm = (s0 + s1) / 2.0;
            self.arcs(s0, sm, d, tol, depth + 1, splits, out);
            self.arcs(sm, s1, d, tol, depth + 1, splits, out);
        } else {
            out.push((p0, bulge));
        }
    }

    pub fn project(&self, p: XY) -> (f64, f64, f64) {
        match self {
            Seg::Spiral { len, .. } => {
                let len = *len;
                let n = 64;
                let dist = |s: f64| {
                    let q = self.at(s).0;
                    (p[0] - q[0]).hypot(p[1] - q[1])
                };
                let mut s = (0..=n).map(|i| len * i as f64 / n as f64).min_by(|a, b| dist(*a).total_cmp(&dist(*b))).unwrap_or(0.0);
                for _ in 0..30 {
                    let (q, th) = self.at(s);
                    let v = [p[0] - q[0], p[1] - q[1]];
                    let (t, nl) = ([th.cos(), th.sin()], [-th.sin(), th.cos()]);
                    let g = v[0] * t[0] + v[1] * t[1];
                    let dg = -1.0 + (v[0] * nl[0] + v[1] * nl[1]) * self.curvature(s);
                    let next = if dg.abs() > 1e-12 { (s - g / dg).clamp(0.0, len) } else { s };
                    let step = (next - s).abs();
                    s = next;
                    if step < 1e-12 * len.max(1.0) {
                        break;
                    }
                }
                let (q, th) = self.at(s);
                let v = [p[0] - q[0], p[1] - q[1]];
                let cross = th.cos() * v[1] - th.sin() * v[0];
                (s, -cross, v[0].hypot(v[1]))
            }
            Seg::Line { a, b } => {
                let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
                let len2 = (dx * dx + dy * dy).max(1e-24);
                let t = (((p[0] - a[0]) * dx + (p[1] - a[1]) * dy) / len2).clamp(0.0, 1.0);
                let foot = [a[0] + dx * t, a[1] + dy * t];
                let len = len2.sqrt();
                let cross = (dx * (p[1] - a[1]) - dy * (p[0] - a[0])) / len;
                (t * len, -cross, (p[0] - foot[0]).hypot(p[1] - foot[1]))
            }
            Seg::Arc { c, r, a0, sweep } => {
                let phi = (p[1] - c[1]).atan2(p[0] - c[0]);
                let delta = if *sweep > 0.0 { (phi - a0).rem_euclid(2.0 * PI) } else { (a0 - phi).rem_euclid(2.0 * PI) };
                let rho = (p[0] - c[0]).hypot(p[1] - c[1]);
                let off = sweep.signum() * (rho - r);
                if delta <= sweep.abs() {
                    (r * delta, off, off.abs())
                } else {
                    let (e0, e1) = (self.at(0.0).0, self.at(self.length()).0);
                    let (d0, d1) = ((p[0] - e0[0]).hypot(p[1] - e0[1]), (p[0] - e1[0]).hypot(p[1] - e1[1]));
                    if d0 <= d1 { (0.0, off, d0) } else { (self.length(), off, d1) }
                }
            }
        }
    }

}

const SPIRAL_CHORD_SLACK: f64 = 1e-6;
const SPIRAL_KEY: &str = "spiraal";

pub(super) fn names_a_spiral(key: &str) -> bool {
    key.strip_prefix(SPIRAL_KEY).is_some_and(|number| number.parse::<usize>().is_ok())
}
const SECOND_HALF: char = 'b';

fn spiral_records(e: &EntityType) -> Vec<(usize, usize, f64, f64, f64)> {
    let Some(r) = e.common().extended_data.get_record(crate::bridge::XDATA_APP) else { return Vec::new() };
    r.values
        .iter()
        .filter_map(|v| match v {
            ocs_plugin_api::host::XDataValue::String(s) => {
                let (k, v) = s.split_once('=')?;
                k.strip_prefix(SPIRAL_KEY)?.parse::<usize>().ok()?;
                let f: Vec<&str> = v.split(';').collect();
                if f.len() != 5 {
                    return None;
                }
                Some((f[0].parse().ok()?, f[1].parse().ok()?, f[2].parse().ok()?, f[3].parse().ok()?, f[4].parse().ok()?))
            }
            _ => None,
        })
        .collect()
}

#[derive(Clone, Debug)]
pub struct Alignment {
    pub name: String,
    pub start: f64,
    pub segs: Vec<Seg>,
    pub equations: Equations,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Mark {
    pub s: f64,
    pub code: &'static str,
}

impl Alignment {
    pub fn from_entity(e: &EntityType) -> Option<Alignment> {
        let segs = Self::segs_as_drawn(e)?;
        let name = line_name(e);
        let start = super::data_value(e, "beginstation").and_then(|s| s.replace(',', ".").parse().ok()).unwrap_or(0.0);
        let mut al = Alignment { name, start, segs, equations: Equations::default() }.turning_one_way_per_piece();
        al.equations = super::stationing::read(e, &al);
        Some(al)
    }

    pub fn turning_one_way_per_piece(self) -> Alignment {
        Alignment { segs: self.segs.into_iter().flat_map(Seg::split_where_it_changes_direction).collect(), ..self }
    }

    pub fn in_the_pieces_of(self, drawn_before: Option<&EntityType>) -> Alignment {
        let Some(before) = drawn_before else { return self };
        let numbers = Self::seg_numbers(before);
        let mut segs: Vec<Seg> = Vec::new();
        let mut al = self.turning_one_way_per_piece();
        for (i, seg) in std::mem::take(&mut al.segs).into_iter().enumerate() {
            let second_half = numbers.get(i).is_some_and(|number| number.ends_with(SECOND_HALF));
            match segs.last().and_then(|last| last.continued_by(&seg)).filter(|_| second_half) {
                Some(whole) => *segs.last_mut().unwrap() = whole,
                None => segs.push(seg),
            }
        }
        Alignment { segs, ..al }
    }

    pub fn seg_numbers(e: &EntityType) -> Vec<String> {
        let drawn = Self::segs_as_drawn(e).unwrap_or_default();
        let end = drawn.len().to_string();
        let numbers = drawn.into_iter().enumerate().flat_map(|(i, seg)| {
            let second_half = (seg.split_where_it_changes_direction().len() == 2).then(|| format!("{i}{SECOND_HALF}"));
            std::iter::once(i.to_string()).chain(second_half)
        });
        numbers.chain([end]).collect()
    }

    fn segs_as_drawn(e: &EntityType) -> Option<Vec<Seg>> {
        let segs = match e {
            EntityType::Line(l) => vec![Seg::Line { a: [l.start.x, l.start.y], b: [l.end.x, l.end.y] }],
            EntityType::Arc(a) => {
                let mut sweep = a.end_angle - a.start_angle;
                if sweep <= 0.0 {
                    sweep += 2.0 * PI;
                }
                vec![Seg::Arc { c: [a.center.x, a.center.y], r: a.radius, a0: a.start_angle, sweep }]
            }
            EntityType::LwPolyline(l) => {
                let v: Vec<(XY, f64)> = l.vertices.iter().map(|v| ([v.location.x, v.location.y], v.bulge)).collect();
                with_spirals(pieces(&v, l.is_closed), &v, &spiral_records(e))
            }
            EntityType::Polyline2D(p) => {
                let v: Vec<(XY, f64)> = p.vertices.iter().map(|v| ([v.location.x, v.location.y], v.bulge)).collect();
                with_spirals(pieces(&v, p.flags.is_closed()), &v, &spiral_records(e))
            }
            EntityType::Polyline3D(p) => {
                let v: Vec<(XY, f64)> = p.vertices.iter().map(|v| ([v.position.x, v.position.y], 0.0)).collect();
                pieces(&v, p.flags.closed)
            }
            _ => return None,
        };
        let segs: Vec<Seg> = segs.into_iter().filter(|s| s.length() > 1e-9).collect();
        (!segs.is_empty()).then_some(segs)
    }

    fn runs_along(&self, other: &Alignment) -> bool {
        let slack = 1e-5 * self.length();
        self.seg_starts().into_iter().chain([self.length()]).all(|s| {
            let p = self.at(s).0;
            let foot = other.at(other.station_offset(p).0).0;
            (foot[0] - p[0]).hypot(foot[1] - p[1]) <= slack
        })
    }

    pub fn same_line(&self, other: &Alignment, slack: f64) -> bool {
        const PARTS: usize = 64;
        (0..=PARTS).map(|part| part as f64 / PARTS as f64).all(|part| {
            let (a, b) = (self.at(part * self.length()).0, other.at(part * other.length()).0);
            (a[0] - b[0]).hypot(a[1] - b[1]) <= slack
        })
    }

    pub fn length(&self) -> f64 {
        self.segs.iter().map(Seg::length).sum()
    }

    pub fn at(&self, s: f64) -> (XY, f64) {
        let mut run = 0.0;
        for seg in &self.segs {
            let l = seg.length();
            if s <= run + l {
                return seg.at((s - run).max(0.0));
            }
            run += l;
        }
        let last = self.segs.last().unwrap();
        last.at(last.length())
    }

    pub fn seg_at(&self, s: f64) -> (usize, f64) {
        let mut run = 0.0;
        for (i, seg) in self.segs.iter().enumerate() {
            let l = seg.length();
            if s <= run + l {
                return (i, (s - run).max(0.0));
            }
            run += l;
        }
        let i = self.segs.len().saturating_sub(1);
        (i, self.segs.get(i).map(Seg::length).unwrap_or(0.0))
    }

    pub fn curvature(&self, s: f64) -> f64 {
        let (i, t) = self.seg_at(s);
        self.segs.get(i).map(|g| g.curvature(t)).unwrap_or(0.0)
    }

    pub fn seg_starts(&self) -> Vec<f64> {
        let mut run = 0.0;
        self.segs
            .iter()
            .map(|g| {
                let s = run;
                run += g.length();
                s
            })
            .collect()
    }

    pub fn marks(&self) -> Vec<Mark> {
        let mut out = vec![Mark { s: 0.0, code: "BA" }];
        let mut run = 0.0;
        let kind = |g: &Seg| match g {
            Seg::Line { .. } => 'L',
            Seg::Arc { .. } => 'C',
            Seg::Spiral { .. } => 'S',
        };
        for (i, seg) in self.segs.iter().enumerate() {
            let l = seg.length();
            if i > 0 {
                let prev = &self.segs[i - 1];
                let (_, d0) = prev.at(prev.length());
                let (_, d1) = seg.at(0.0);
                let kink = (((d1 - d0 + PI).rem_euclid(2.0 * PI)) - PI).abs() > 0.25_f64.to_radians();
                let inflection = prev.curvature(prev.length()).abs() < 1e-12 || seg.curvature(0.0).abs() < 1e-12 || prev.curvature(prev.length()).signum() != seg.curvature(0.0).signum();
                let code = match (kind(prev), kind(seg)) {
                    ('L', 'C') => "BB",
                    ('C', 'L') => "EB",
                    ('C', 'C') => "OB",
                    ('L', 'L') if kink => "HP",
                    ('L', 'S') => "BO",
                    ('S', 'L') => "EO",
                    ('S', 'C') => "BC",
                    ('C', 'S') => "EC",
                    ('S', 'S') if inflection => "BP",
                    ('S', 'S') => "OO",
                    _ => "",
                };
                if !code.is_empty() {
                    out.push(Mark { s: run, code });
                }
            }
            run += l;
        }
        out.push(Mark { s: run, code: "EA" });
        out
    }

    pub fn stations(&self, every: f64, marks: bool) -> Vec<f64> {
        let len = self.length();
        let mut out = Vec::new();
        if every > 0.0 {
            let mut s = 0.0;
            while s <= len + 1e-9 {
                out.push(s);
                s += every;
            }
        }
        if marks {
            out.extend(self.marks().into_iter().map(|m| m.s));
        }
        out.push(len);
        out.sort_by(f64::total_cmp);
        out.dedup_by(|a, b| (*a - *b).abs() < every.max(1e-6) * 1e-3);
        out
    }

    pub fn station_offset(&self, p: XY) -> (f64, f64) {
        let mut best = (0.0, 0.0, f64::MAX);
        let mut run = 0.0;
        for seg in &self.segs {
            let (s, off, dist) = seg.project(p);
            if dist < best.2 {
                best = (run + s, off, dist);
            }
            run += seg.length();
        }
        (best.0, best.1)
    }

    pub fn offset_polyline(&self, d: f64) -> Option<LwPolyline> {
        let tol = self.chord_tolerance();
        let moved: Vec<Moved> = self
            .segs
            .iter()
            .filter_map(|s| match s {
                Seg::Spiral { len, .. } => Some((s.vertices(d, tol), s.offset_point(*len, d), None)),
                Seg::Line { .. } | Seg::Arc { .. } => s.offset(d).map(|o| {
                    let line = match &o {
                        Seg::Line { a, b } => Some((*a, *b)),
                        _ => None,
                    };
                    (o.vertices(0.0, tol), o.at(o.length()).0, line)
                }),
            })
            .collect();
        moved.first()?;
        let mut v: Vec<(XY, f64)> = Vec::new();
        for (i, (verts, end, line)) in moved.iter().enumerate() {
            let skip = usize::from(i > 0 && v.last().is_some_and(|l: &(XY, f64)| l.1.is_nan()));
            if skip == 1 {
                let l = v.last_mut().unwrap();
                l.1 = verts[0].1;
            }
            v.extend(verts.iter().skip(skip).copied());
            let Some((next_verts, _, next_line)) = moved.get(i + 1) else {
                v.push((*end, 0.0));
                break;
            };
            let start = next_verts[0].0;
            if (end[0] - start[0]).hypot(end[1] - start[1]) < 1e-6 {
                continue;
            }
            match (line, next_line) {
                (Some((a1, b1)), Some((a2, b2))) => match intersect(*a1, *b1, *a2, *b2) {
                    Some(x) => v.push((x, f64::NAN)),
                    None => v.push((*end, 0.0)),
                },
                _ => v.push((*end, 0.0)),
            }
        }
        let mut lw = LwPolyline::new();
        for (p, b) in v {
            lw.add_point_with_bulge(Vector2::new(p[0], p[1]), if b.is_nan() { 0.0 } else { b });
        }
        Some(lw)
    }

    pub fn bbox(&self) -> [f64; 4] {
        let len = self.length();
        let n = ((len / 5.0).ceil() as usize).clamp(8, 4000);
        bounds((0..=n).map(|i| self.at(len * i as f64 / n as f64).0))
    }

    fn corners(&self) -> Option<Vec<XY>> {
        let straights: Vec<(XY, XY)> = self.segs.iter().map(|seg| if let Seg::Line { a, b } = seg { Some((*a, *b)) } else { None }).collect::<Option<_>>()?;
        let mut corners: Vec<XY> = straights.iter().map(|(a, _)| *a).chain(straights.last().map(|(_, b)| *b)).collect();
        corners.dedup_by(|p, q| (p[0] - q[0]).hypot(p[1] - q[1]) < 1e-9);
        Some(corners)
    }

    pub fn from_pis(pis: &[XY], radii: &[f64]) -> Result<Alignment, String> {
        Alignment::from_layout(pis, radii, &[])
    }

    pub fn from_layout(pis: &[XY], radii: &[f64], transitions: &[Transition]) -> Result<Alignment, String> {
        if pis.len() < 2 {
            return Err(tr("een as heeft minstens twee punten nodig", "an alignment needs at least two points").into());
        }
        let mut segs = Vec::new();
        let mut from = pis[0];
        let mut prev_t = 0.0;
        for i in 1..pis.len() - 1 {
            let (a, p, b) = (pis[i - 1], pis[i], pis[i + 1]);
            let d_in = (p[1] - a[1]).atan2(p[0] - a[0]);
            let d_out = (b[1] - p[1]).atan2(b[0] - p[0]);
            let delta = (d_out - d_in + PI).rem_euclid(2.0 * PI) - PI;
            let r = radii.get(i - 1).or(radii.last()).copied().unwrap_or(0.0);
            if r <= 0.0 || delta.abs() < 1e-9 {
                segs.push(Seg::Line { a: from, b: p });
                from = p;
                prev_t = 0.0;
                continue;
            }
            let ls = match transitions.get(i - 1).or(transitions.last()).copied().unwrap_or(Transition::None) {
                Transition::None => 0.0,
                Transition::Length(l) => l.max(0.0),
                Transition::Parameter(a) => a * a / r,
            };
            let side = delta.signum();
            let tau = ls / (2.0 * r);
            let arc_sweep = delta.abs() - 2.0 * tau;
            if arc_sweep < -1e-9 {
                let (turn, deflection) = ((2.0 * tau).to_degrees(), delta.abs().to_degrees());
                return Err(crate::lang::tr_format!("boog {i} (R = {r:.0}): de overgangsbogen (L = {ls:.1}) draaien samen {turn:.1}°, meer dan de hoek van {deflection:.1}°", "curve {i} (R = {r:.0}): the transition curves (L = {ls:.1}) together turn {turn:.1}°, more than the deflection angle of {deflection:.1}°"));
            }
            let t = if ls > 0.0 {
                let e = clothoid_local(0.0, 1.0 / (r * ls), ls);
                let shift = e[1] - r * (1.0 - tau.cos());
                let abscissa = e[0] - r * tau.sin();
                (r + shift) * (delta.abs() / 2.0).tan() + abscissa
            } else {
                r * (delta.abs() / 2.0).tan()
            };
            let len_in = (p[0] - a[0]).hypot(p[1] - a[1]);
            if prev_t + t > len_in + 1e-6 {
                return Err(tr_format!("boog {i} (R = {r:.0}) past niet: raaklijn {:.1} m, beschikbaar {:.1} m", "curve {i} (R = {r:.0}) does not fit: tangent {:.1} m, available {:.1} m", t, len_in - prev_t));
            }
            let bc = [p[0] - d_in.cos() * t, p[1] - d_in.sin() * t];
            if (bc[0] - from[0]).hypot(bc[1] - from[1]) > 1e-9 {
                segs.push(Seg::Line { a: from, b: bc });
            }
            let mut at = bc;
            let mut dir = d_in;
            if ls > 0.0 {
                let s1 = Seg::Spiral { a: bc, dir: d_in, len: ls, k0: 0.0, k1: side / r };
                (at, dir) = s1.at(ls);
                segs.push(s1);
            }
            if arc_sweep > 1e-12 {
                let c = [at[0] - dir.sin() * r * side, at[1] + dir.cos() * r * side];
                let arc = Seg::Arc { c, r, a0: (at[1] - c[1]).atan2(at[0] - c[0]), sweep: side * arc_sweep };
                (at, dir) = arc.at(arc.length());
                segs.push(arc);
            }
            if ls > 0.0 {
                let s2 = Seg::Spiral { a: at, dir, len: ls, k0: side / r, k1: 0.0 };
                at = s2.at(ls).0;
                segs.push(s2);
            }
            from = at;
            prev_t = t;
        }
        let last = pis[pis.len() - 1];
        let len_last = (last[0] - pis[pis.len() - 2][0]).hypot(last[1] - pis[pis.len() - 2][1]);
        if prev_t > len_last + 1e-6 {
            return Err(tr_format!("de laatste boog past niet: raaklijn {prev_t:.1} m, rechtstand {len_last:.1} m", "the last curve does not fit: tangent {prev_t:.1} m, straight {len_last:.1} m"));
        }
        if (last[0] - from[0]).hypot(last[1] - from[1]) > 1e-9 {
            segs.push(Seg::Line { a: from, b: last });
        }
        Ok(Alignment { name: String::new(), start: 0.0, segs, equations: Equations::default() })
    }

    pub fn chord_tolerance(&self) -> f64 {
        (self.length() * 1e-6).max(1e-3)
    }

    pub fn to_polyline(&self) -> LwPolyline {
        self.to_polyline_data(self.chord_tolerance()).0
    }

    pub fn to_polyline_data(&self, tol: f64) -> (LwPolyline, Vec<(String, String)>) {
        let mut v: Vec<(XY, f64)> = Vec::new();
        let mut data = Vec::new();
        let mut starts_at = None;
        for (i, seg) in self.segs.iter().enumerate() {
            let first = v.len();
            v.extend(seg.vertices(0.0, tol));
            if let Some(end_before) = starts_at.take() {
                v[first].0 = end_before;
            }
            if let Seg::Spiral { len, k0, k1, .. } = seg {
                data.push((format!("{SPIRAL_KEY}{}", data.len() + 1), format!("{first};{};{len};{k0};{k1}", v.len())));
            }
            let Some(next) = self.segs.get(i + 1) else { continue };
            let (end, start) = (seg.at(seg.length()).0, next.at(0.0).0);
            let (own, its) = (seg.gives_way_at_an_end(), next.gives_way_at_an_end());
            if (start[0] - end[0]).hypot(start[1] - end[1]) > tol.min(own.max(its)) {
                v.push((end, 0.0));
            } else if its > own {
                starts_at = Some(end);
            }
        }
        if let Some(last) = self.segs.last() {
            v.push((last.at(last.length()).0, 0.0));
        }
        let mut lw = LwPolyline::new();
        for (p, b) in v {
            lw.add_point_with_bulge(Vector2::new(p[0], p[1]), b);
        }
        (lw, data)
    }

    pub fn spirals(&self) -> Vec<(f64, &Seg)> {
        self.seg_starts().into_iter().zip(&self.segs).filter(|(_, g)| matches!(g, Seg::Spiral { .. })).collect()
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Transition {
    None,
    Length(f64),
    Parameter(f64),
}

type Moved = (Vec<(XY, f64)>, XY, Option<(XY, XY)>);

fn with_spirals(pieces: Vec<Seg>, v: &[(XY, f64)], records: &[(usize, usize, f64, f64, f64)]) -> Vec<Seg> {
    let mut found: Vec<(usize, usize, Seg)> = records
        .iter()
        .filter(|r| r.0 < r.1 && r.1 < v.len() && r.1 <= pieces.len())
        .filter_map(|&(v0, v1, len, k0, k1)| {
            let g = Seg::spiral_between(v[v0].0, v[v1].0, len, k0, k1)?;
            let mut along = 0.0;
            let passes_every_vertex = (v0 + 1..v1).all(|i| {
                along += pieces[i - 1].length();
                let on_curve = g.at(along).0;
                (on_curve[0] - v[i].0[0]).hypot(on_curve[1] - v[i].0[1]) <= 1e-4 * len.max(1.0)
            });
            passes_every_vertex.then_some((v0, v1, g))
        })
        .collect();
    if found.is_empty() {
        return pieces;
    }
    found.sort_by_key(|f| f.0);
    let mut out = Vec::with_capacity(pieces.len());
    let mut i = 0;
    let mut next = found.into_iter().peekable();
    while i < pieces.len() {
        match next.peek() {
            Some((v0, v1, _)) if *v0 == i => {
                let (_, v1, g) = (*v0, *v1, next.next().unwrap().2);
                out.push(g);
                i = v1;
            }
            Some((v0, _, _)) if *v0 < i => {
                next.next();
            }
            _ => {
                out.push(pieces[i].clone());
                i += 1;
            }
        }
    }
    out
}

fn intersect(a: XY, b: XY, c: XY, d: XY) -> Option<XY> {
    let (r, s) = ([b[0] - a[0], b[1] - a[1]], [d[0] - c[0], d[1] - c[1]]);
    let den = r[0] * s[1] - r[1] * s[0];
    if den.abs() < 1e-12 {
        return None;
    }
    let t = ((c[0] - a[0]) * s[1] - (c[1] - a[1]) * s[0]) / den;
    Some([a[0] + r[0] * t, a[1] + r[1] * t])
}

fn bounds(pts: impl Iterator<Item = XY>) -> [f64; 4] {
    pts.fold([f64::MAX, f64::MAX, f64::MIN, f64::MIN], |b, p| [b[0].min(p[0]), b[1].min(p[1]), b[2].max(p[0]), b[3].max(p[1])])
}

fn pieces(v: &[(XY, f64)], closed: bool) -> Vec<Seg> {
    let mut out: Vec<Seg> = v.windows(2).map(|w| Seg::from_bulge(w[0].0, w[1].0, w[0].1)).collect();
    if closed && v.len() > 2 {
        let (a, b) = (v[v.len() - 1], v[0]);
        out.push(Seg::from_bulge(a.0, b.0, a.1));
    }
    out
}

pub fn axis(doc: &CadDocument, handle: Option<Handle>) -> Result<(Alignment, Handle, String), String> {
    let lines_used = LinesUsed::default();
    line_given(doc, handle, &|e| axis_meant_by(doc, e, &lines_used))
}

type Meant<'a> = &'a dyn Fn(&EntityType) -> Result<Option<Line>, String>;

fn line_given(doc: &CadDocument, handle: Option<Handle>, meant: Meant) -> Result<Line, String> {
    let Some(h) = handle else {
        let nothing = || tr("selecteer eerst één as: een polylijn, lijn of boog", "select one alignment first: a polyline, line or arc").to_string();
        return only_axis(doc, &crate::bridge::selection()?, meant).ok_or_else(nothing)?;
    };
    let e = doc.get_entity(h).ok_or_else(|| tr_format!("geen element met handle {}", "no element with handle {}", super::api::handle_text(h)))?;
    meant(e)?.ok_or_else(|| tr_format!("{} is geen polylijn, lijn of boog", "{} is not a polyline, line or arc", super::api::handle_text(h)))
}

pub fn axis_or_section_line(doc: &CadDocument, handle: Option<Handle>) -> Result<(Alignment, Handle, String), String> {
    let given = handle.map_or_else(crate::bridge::selection, |h| Ok(vec![h]))?;
    let section_line = match given.as_slice() {
        [h] => doc.get_entity(*h).filter(|e| is_section_line(e)).and_then(as_drawn),
        _ => None,
    };
    section_line.map_or_else(|| axis(doc, handle), Ok)
}

pub(super) fn is_section_line(e: &EntityType) -> bool {
    super::data_value(e, "dwarsprofiel").is_some()
}

type Line = (Alignment, Handle, String);

pub(super) fn as_drawn(line: &EntityType) -> Option<Line> {
    Alignment::from_entity(line).map(|al| (al, line.common().handle, line.common().layer.clone()))
}

pub fn axis_among(selection: &[Handle]) -> Option<Result<(Alignment, Handle), String>> {
    match crate::bridge::partial_document(selection, 500) {
        Ok(doc) => {
            let lines_used = LinesUsed::default();
            only_axis(&doc, selection, &|e| axis_meant_by(&doc, e, &lines_used)).map(|found| found.map(|(al, h, _)| (al, h)))
        }
        Err(why) => Some(Err(why)),
    }
}

pub(super) fn axes(doc: &CadDocument, handles: &[Handle]) -> Result<Vec<Handle>, String> {
    let mut found = Vec::new();
    for h in handles {
        let (_, h, _) = axis(doc, Some(*h))?;
        if !found.contains(&h) {
            found.push(h);
        }
    }
    Ok(found)
}

fn only_axis(doc: &CadDocument, selection: &[Handle], meant: Meant) -> Option<Result<(Alignment, Handle, String), String>> {
    let mut found: Vec<(Alignment, Handle, String)> = Vec::new();
    for e in selection.iter().filter_map(|h| doc.get_entity(*h)) {
        match meant(e) {
            Ok(Some(one)) if found.iter().all(|(_, h, _)| *h != one.1) => found.push(one),
            Ok(_) => {}
            Err(why) => return Some(Err(why)),
        }
    }
    let n = found.len();
    let one = found.pop()?;
    Some(if n == 1 { Ok(one) } else { Err(tr_format!("{n} lijnen geselecteerd: selecteer er één als as", "{n} lines selected: select one of them as the alignment")) })
}

pub(super) fn axis_meant(doc: &CadDocument, line: &EntityType) -> Result<Option<(Alignment, Handle, String)>, String> {
    axis_meant_by(doc, line, &LinesUsed::default())
}

fn axis_meant_by(doc: &CadDocument, line: &EntityType, lines_used: &LinesUsed) -> Result<Option<Line>, String> {
    let itself = line_meant(doc, line)?;
    if is_axis(line) || stands_for_axis(line) || itself.is_none() {
        return Ok(itself);
    }
    let handle = super::api::handle_text(line.common().handle);
    match lines_used.alignments_from(line)?.as_slice() {
        [] => Ok(itself),
        [one] if one.line_unchanged => Ok(as_drawn(&one.axis)),
        [one] => Err(tr_format!(
            "van lijn {handle} is {} gemaakt, en de lijn is daarna veranderd. Kies de as zelf, of herzie hem naar de lijn met >{} AS={handle} (met R= erbij als de hoeken rond waren)",
            "{} was made from line {handle}, and the line was changed after that. Select the alignment itself, or revise it to the line with >{} AS={handle} (and R= again if its corners were rounded)",
            by_name(&one.axis),
            Kind::of(&one.axis).command()
        )),
        several => {
            let list = several.iter().map(|one| by_name(&one.axis)).collect::<Vec<_>>().join(", ");
            Err(tr_format!("van lijn {handle} zijn meer assen gemaakt: {list}. Kies de as zelf, of geef hem met AS=", "several alignments were made from line {handle}: {list}. Select the alignment itself, or give it with AS="))
        }
    }
}

fn by_name(axis: &EntityType) -> String {
    format!("{} ({})", line_name(axis), super::api::handle_text(axis.common().handle))
}

const LINE_USED: &str = "aslijn";

#[derive(Default)]
struct LinesUsed(std::cell::OnceCell<Vec<(String, Vec<Handle>)>>);

struct MadeFromLine {
    axis: EntityType,
    line_unchanged: bool,
}

impl LinesUsed {
    fn alignments_from(&self, line: &EntityType) -> Result<Vec<MadeFromLine>, String> {
        let own = super::rerun::key(LINE_USED, &format!("{} ", super::api::handle_text(line.common().handle)));
        let shape = super::labels::shape_fingerprint(line);
        let mut made = Vec::new();
        for (run, axes) in self.0.get_or_init(|| super::rerun::runs(LINE_USED)).iter().filter(|(run, _)| run.starts_with(&own)) {
            let standing = crate::bridge::entities(axes)?.into_iter().flatten().filter(is_axis);
            made.extend(standing.map(|axis| MadeFromLine { axis, line_unchanged: run.ends_with(&shape) }));
        }
        Ok(made)
    }
}

pub(super) fn remember_line(line: &EntityType, axis: Handle) {
    let own = super::rerun::key(LINE_USED, &format!("{} {} ", super::api::handle_text(line.common().handle), super::api::handle_text(axis)));
    for (earlier, _) in super::rerun::runs(LINE_USED).into_iter().filter(|(run, _)| run.starts_with(&own)) {
        super::rerun::keep(&earlier, &[]);
    }
    super::rerun::keep(&format!("{own}{}", super::labels::shape_fingerprint(line)), &[axis]);
}

pub(super) fn alignments_chosen(doc: &CadDocument) -> Result<Vec<EntityType>, String> {
    let lines_used = LinesUsed::default();
    let mut found: Vec<EntityType> = Vec::new();
    let mut refused = None;
    for e in crate::bridge::selection()?.iter().filter_map(|h| doc.get_entity(*h)) {
        match axis_meant_by(doc, e, &lines_used) {
            Ok(Some((_, h, _))) if found.iter().all(|f| f.common().handle != h) => found.extend(standing(doc, h)?),
            Ok(_) => {}
            Err(why) => {
                refused.get_or_insert(why);
            }
        }
    }
    if let [_] = found.as_slice() {
        return Ok(found);
    }
    let lines = found.len();
    found.retain(is_axis);
    if !found.is_empty() {
        return Ok(found);
    }
    if lines > 0 {
        return Err(tr_format!("{lines} lijnen geselecteerd, en geen ervan is een as", "{lines} lines selected, and none of them is an alignment"));
    }
    if let Some(why) = refused {
        return Err(why);
    }
    let all = lines_on(doc, "AS", is_axis);
    match all.len() {
        1 => Ok(all),
        0 => Err(tr("de tekening heeft nog geen as: maak er eerst een met CIV_ALIGNMENT", "the drawing has no alignment yet: make one first with CIV_ALIGNMENT").into()),
        n => {
            let list = all.iter().take(8).map(by_name).collect::<Vec<_>>().join(", ");
            Err(tr_format!("de tekening heeft {n} assen ({list}): selecteer de as, of geef hem met AS=", "the drawing has {n} alignments ({list}): select the alignment, or give it with AS="))
        }
    }
}

pub(super) fn standing(doc: &CadDocument, h: Handle) -> Result<Option<EntityType>, String> {
    match doc.get_entity(h) {
        Some(e) => Ok(Some(e.clone())),
        None => Ok(crate::bridge::entities(&[h])?.into_iter().flatten().next()),
    }
}

fn line_meant(doc: &CadDocument, line: &EntityType) -> Result<Option<Line>, String> {
    let Some(itself) = as_drawn(line) else { return Ok(None) };
    if stands_for_axis(line) {
        return axis_behind(doc, line).as_ref().and_then(as_drawn).map(Some).ok_or_else(|| {
            let what = ["corridor", "ontwerpprofiel"].iter().find_map(|k| super::data_value(line, k)).unwrap_or_default();
            tr_format!(
                "de gekozen lijn hoort bij {what}, en de as daarvan is niet te vinden in de tekening: kies de as zelf",
                "the selected line belongs to {what}, and its alignment cannot be found in the drawing: select the alignment itself"
            )
        });
    }
    if belongs_to_a_view(line) {
        return Err(tr(
            "de gekozen lijn is van een lengteprofiel, dwarsprofiel, diagram of blad en is geen as: kies de as zelf",
            "the selected line belongs to a long profile, cross section, diagram or sheet and is not an alignment: select the alignment itself",
        )
        .into());
    }
    Ok(Some(itself))
}

fn has_any(line: &EntityType, keys: &[&str]) -> bool {
    keys.iter().any(|key| super::data_value(line, key).is_some())
}

pub(crate) fn stands_for_axis(line: &EntityType) -> bool {
    has_any(line, &["ontwerpprofiel"]) || has_any(line, &["corridor"]) && has_any(line, &["as_handle", "as"])
}

const VIEWS: [&str; 7] = ["lengteprofiel", "dwarsprofiel", "grondbalans", "verkantingsdiagram", "grondprofiel", "zichtafstand", "bladen"];

fn belongs_to_a_view(line: &EntityType) -> bool {
    has_any(line, &VIEWS) || super::data_value(line, "rol").is_some_and(|rol| rol == "profiel" || rol == "kader")
}

fn is_axis(e: &EntityType) -> bool {
    let first = e.common().extended_data.get_record(crate::bridge::XDATA_APP).and_then(|r| r.values.first());
    matches!(first, Some(ocs_plugin_api::host::XDataValue::String(s)) if s.starts_with("as=")) && super::data_value(e, "verschuiving_m").is_none()
}

fn line_name(e: &EntityType) -> String {
    let axis = super::data_value(e, "as").unwrap_or_default();
    match data_f64(e, "verschuiving_m") {
        Some(shift) => super::data_value(e, "spoor").unwrap_or_else(|| format!("{axis} {shift:+}")),
        None => axis,
    }
}

pub(super) fn axis_behind(doc: &CadDocument, line: &EntityType) -> Option<EntityType> {
    let mut passed = vec![line.common().handle];
    let mut last = line.clone();
    while stands_for_axis(&last) {
        last = recorded_line(doc, &last).filter(|e| !passed.contains(&e.common().handle)).or_else(|| line_by_name(doc, &last))?;
        passed.push(last.common().handle);
    }
    (passed.len() > 1).then_some(last)
}

pub(super) fn recorded_line(doc: &CadDocument, line: &EntityType) -> Option<EntityType> {
    let recorded = super::api::parse_handle(&super::data_value(line, "as_handle")?).ok()?;
    let read = || doc.get_entity(recorded).cloned().or_else(|| crate::bridge::entities(&[recorded]).ok()?.into_iter().flatten().next());
    drawn_here(line).then(read)?.filter(|e| as_drawn(e).is_some() && !belongs_to_a_view(e))
}

pub(super) fn line_by_name(doc: &CadDocument, line: &EntityType) -> Option<EntityType> {
    let name = super::data_value(line, "as").filter(|name| !name.is_empty())?;
    let named = |e: &EntityType| line_name(e) == name || super::data_value(e, "as").as_ref() == Some(&name);
    let mut lines: Vec<EntityType> = ["AS", "STRING_HULP"].iter().flat_map(|object| lines_on(doc, object, |e| named(e) && !stands_for_axis(e) && !belongs_to_a_view(e))).collect();
    if has_any(line, &["corridor"]) {
        let road = as_drawn(line)?.0;
        lines.retain(|e| as_drawn(e).is_some_and(|(al, _, _)| road.runs_along(&al)));
    }
    lines.pop().filter(|_| lines.is_empty())
}

pub fn made_for(e: &EntityType, axis: Handle, name: &str) -> bool {
    let named = super::data_value(e, "as").as_deref() == Some(name);
    match super::data_value(e, "as_handle") {
        Some(h) => super::api::parse_handle(&h).ok() == Some(axis) && (named || drawn_here(e)),
        None => named,
    }
}

pub(super) fn drawn_here(e: &EntityType) -> bool {
    let handle = e.common().handle;
    crate::bridge::index_read().iter().any(|(_, _, drawn)| drawn.contains(&handle))
}

fn next_name(doc: &CadDocument) -> String {
    let number = |e: &EntityType| super::data_value(e, "as").and_then(|s| s.strip_prefix("As ").and_then(|n| n.trim().parse::<usize>().ok()));
    let mut n = doc.model_space_entities().filter_map(number).max().unwrap_or(0);
    let _ = crate::bridge::visit_query_pages(serde_json::json!({"layer": "*-AM-AS-G"}), 500, |e| {
        n = n.max(number(&e).unwrap_or(0));
        Ok(())
    });
    format!("As {}", n + 1)
}

fn styled(mut e: EntityType, spec: &LayerSpec, k: f64, data: Option<&ocs_plugin_api::host::ExtendedDataRecord>) -> EntityType {
    let c = e.common_mut();
    c.layer = spec.name.clone();
    c.color = ocs_plugin_api::host::codec::Color::ByLayer;
    c.linetype_scale = k;
    if let Some(d) = data {
        c.extended_data.add_record(d.clone());
    }
    e
}

fn line(a: XY, b: XY, spec: &LayerSpec, k: f64) -> EntityType {
    crate::emit::polylines(&[(vec![a, b], false)], &spec.name, k, None).remove(0)
}

fn aligned(mut t: EntityType, h: TextHorizontalAlignment, v: TextVerticalAlignment) -> EntityType {
    if let EntityType::Text(tx) = &mut t {
        tx.horizontal_alignment = h;
        tx.vertical_alignment = v;
    }
    t
}

#[derive(Default)]
pub struct AxisInput {
    pub line: Option<Handle>,
    pub corners: Option<Vec<XY>>,
    pub radii: Vec<f64>,
    pub transitions: Vec<Transition>,
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Kind {
    Alignment,
    Track,
}

impl Kind {
    fn of(axis: &EntityType) -> Kind {
        if axis.common().layer.contains("-AM-AS_SPOOR") { Kind::Track } else { Kind::Alignment }
    }

    fn command(self) -> &'static str {
        match self {
            Kind::Alignment => "CIV_ALIGNMENT",
            Kind::Track => "CIV_TRACK",
        }
    }

    fn stands_on(self, layer: &str) -> bool {
        layer.contains(match self {
            Kind::Alignment => "-AM-AS",
            Kind::Track => "-AM-AS_SPOOR",
        })
    }

    pub fn is_own(self, e: &EntityType) -> bool {
        self.stands_on(&e.common().layer) && Kind::of(e) == self && super::data_value(e, "verschuiving_m").is_none()
    }

    fn status(self, axis: &EntityType) -> Option<crate::nlcs::Status> {
        status_on(&axis.common().layer, match self {
            Kind::Alignment => "AS",
            Kind::Track => "AS_SPOOR_TREIN",
        })
    }

    pub fn status_kept(self, axis: &EntityType, asked: Option<crate::nlcs::Status>) -> Result<Option<crate::nlcs::Status>, String> {
        match (self.status(axis), asked) {
            (Some(own), Some(asked)) if own != asked => Err(tr_format!(
                "De as {} heeft status {}: STATUS= kan die niet veranderen. Laat STATUS= weg.",
                "The alignment {} has status {}: STATUS= cannot change it. Leave STATUS= out.",
                super::api::handle_text(axis.common().handle),
                own.code()
            )),
            (own, asked) => Ok(own.or(asked)),
        }
    }

    pub fn not_its_own(self, e: &EntityType) -> String {
        let h = super::api::handle_text(e.common().handle);
        match self {
            Kind::Alignment if Kind::Track.is_own(e) => tr_format!("{h} is een spooras: verander die met CIV_TRACK", "{h} is a track: change it with CIV_TRACK"),
            Kind::Alignment => tr_format!(
                "{h} is geen as van CIV_ALIGNMENT, dus er is niets om te veranderen. Geef het nummer van de as, of laat AS= weg en geef PI= voor een nieuwe as.",
                "{h} is not an alignment of CIV_ALIGNMENT, so there is nothing to change. Give the number of the alignment, or leave AS= out and give PI= for a new one."
            ),
            Kind::Track => tr_format!(
                "{h} is geen spooras van CIV_TRACK, dus er is niets om te veranderen. Geef het nummer van de spooras, of laat AS= weg en geef PI= voor een nieuw spoor.",
                "{h} is not a track of CIV_TRACK, so there is nothing to change. Give the number of the track, or leave AS= out and give PI= for a new one."
            ),
        }
    }
}

#[derive(Default)]
pub(super) struct Origin {
    line: Option<EntityType>,
    axis: Option<EntityType>,
    reshaped: bool,
    before: Option<Alignment>,
}

impl Origin {
    pub fn drawn_line(&self) -> Option<&EntityType> {
        self.line.as_ref()
    }

    pub fn existing(&self) -> Option<&EntityType> {
        self.axis.as_ref()
    }

    pub fn before(&self) -> Option<&Alignment> {
        self.before.as_ref()
    }

    pub fn kept_as_drawn(&self) -> Option<&EntityType> {
        self.axis.as_ref().filter(|_| !self.reshaped)
    }

    pub fn how_to_make_a_second(&self, name_given: bool) -> &'static str {
        if name_given || self.line.is_none() || self.axis.is_none() {
            return "";
        }
        tr(" Met een andere NAAM= maak je een tweede as van deze lijn.", " Another NAAM= makes a second alignment from this line.")
    }
}

impl AxisInput {
    pub(super) fn read(self, doc: &CadDocument, kind: Kind, name: Option<&str>, status: Option<crate::nlcs::Status>) -> Result<(Alignment, Origin), String> {
        let AxisInput { line, corners, radii, transitions } = self;
        if radii.is_empty() && !transitions.is_empty() {
            return Err(tr("LS= en A= horen bij een boog: geef ook de straal met R=", "LS= and A= belong to a curve: give its radius too, with R=").into());
        }
        if let (Some(corners), None) = (&corners, line) {
            return Ok((Alignment::from_layout(corners, &radii, &transitions)?, Origin::default()));
        }
        let (before, h, layer) = line_given(doc, line, &|e| line_meant(doc, e))?;
        let given = standing(doc, h)?.ok_or_else(|| tr_format!("geen element met handle {}", "no element with handle {}", super::api::handle_text(h)))?;
        let (existing, new_shape) = (kind.stands_on(&layer), corners.is_some() || !radii.is_empty());
        if new_shape && !kind.is_own(&given) && (existing || corners.is_some()) {
            return Err(kind.not_its_own(&given));
        }
        let made = if existing { None } else { made_before(&given, kind, name, status)? };
        let name_before = made.as_ref().map(|made| line_name(&made.axis));
        let made = made.filter(|made| status.is_none_or(|status| kind.status(&made.axis) == Some(status)));
        let mut al = if new_shape {
            let to_round = corners.is_none() && radii.iter().any(|r| *r > 0.0);
            let points = corners.or_else(|| before.corners()).ok_or_else(|| has_curves(existing))?;
            let laid = Alignment::from_layout(&points, &radii, &transitions)?;
            if to_round && laid.corners().is_some() {
                return Err(tr("er is geen hoek om met R= af te ronden", "there is no corner to round with R=").into());
            }
            Alignment { segs: laid.segs, equations: Equations::default(), ..before.clone() }
        } else {
            made.as_ref().filter(|made| made.line_unchanged).and_then(|made| Alignment::from_entity(&made.axis)).unwrap_or_else(|| before.clone())
        };
        if let Some(name) = name_before {
            al.name = name;
        }
        if let Some(own) = made.as_ref().and_then(|made| Alignment::from_entity(&made.axis)) {
            al.start = own.start;
        }
        let from = match made {
            _ if existing => Origin { line: None, axis: Some(given), reshaped: new_shape, before: Some(before) },
            Some(made) => Origin { line: Some(given), axis: Some(made.axis), reshaped: new_shape || !made.line_unchanged, before: None },
            None => Origin { line: Some(given), before: Some(before), ..Origin::default() },
        };
        Ok((al, from))
    }
}

fn made_before(line: &EntityType, kind: Kind, name: Option<&str>, status: Option<crate::nlcs::Status>) -> Result<Option<MadeFromLine>, String> {
    let mut made = LinesUsed::default().alignments_from(line)?;
    made.retain(|one| kind.is_own(&one.axis) && name.is_none_or(|name| line_name(&one.axis) == name));
    let preferred = status.or(name.map(|_| crate::nlcs::Status::N));
    let on_preferred = |one: &MadeFromLine| kind.status(&one.axis) == preferred;
    if made.iter().any(on_preferred) {
        made.retain(on_preferred);
    }
    if made.len() > 1 {
        let list = made.iter().map(|one| by_name(&one.axis)).collect::<Vec<_>>().join(", ");
        let new_name = match kind {
            Kind::Alignment => tr(", of geef een nieuwe naam", ", or give a new name"),
            Kind::Track => "",
        };
        return Err(tr_format!("van deze lijn zijn meer assen gemaakt: {list}. Zeg met NAAM= of STATUS= welke{new_name}.", "several alignments were made from this line: {list}. Say with NAAM= or STATUS= which one{new_name}."));
    }
    Ok(made.pop())
}

fn has_curves(existing: bool) -> String {
    if existing {
        tr("de as heeft al bogen, dus bij R=, LS= en A= is niet te weten waar de hoekpunten liggen: geef ze erbij met PI=", "the alignment already has curves, so R=, LS= and A= do not tell where its corners are: give them too, with PI=").into()
    } else {
        tr(
            "de lijn heeft al bogen, dus bij R=, LS= en A= is niet te weten waar de hoekpunten liggen: rond de hoeken af met FILLET en laat R= weg, of geef PI= in plaats van de lijn",
            "the line already has curves, so R=, LS= and A= do not tell where its corners are: round the corners with FILLET and leave R= out, or give PI= in place of the line",
        )
        .into()
    }
}

pub(super) fn with_name_and_start(axis: &EntityType, al: &Alignment, data: &[(String, String)]) -> Result<Option<EntityType>, String> {
    let mut pairs = vec![("as".to_string(), al.name.clone()), ("beginstation".to_string(), format!("{:.3}", al.start))];
    pairs.extend(super::stationing::records(al, axis));
    pairs.extend(data.iter().cloned());
    let dropped = al.equations.list.is_empty() && super::stationing::KEYS.iter().any(|key| super::data_value(axis, key).is_some());
    if !dropped && pairs.iter().all(|(key, value)| super::data_value(axis, key).unwrap_or_default() == *value) {
        return Ok(None);
    }
    let before = super::grading::data_pairs(axis);
    pairs.extend(before.into_iter().filter(|(key, _)| !["as", "beginstation"].iter().chain(&super::stationing::KEYS).any(|own| own == key) && data.iter().all(|(k, _)| k != key)));
    let mut named = axis.clone();
    named.common_mut().extended_data.upsert_record(super::whole_record(&pairs.iter().map(|(k, v)| (k.as_str(), v.clone())).collect::<Vec<_>>())?);
    Ok(Some(named))
}

pub(super) fn name_taken(name: &str, by: Handle) -> String {
    tr_format!("er is al een as '{name}' ({}): kies een andere NAAM=", "there already is an alignment '{name}' ({}): choose another NAAM=", super::api::handle_text(by))
}

pub(super) fn start_station(asked: Option<f64>, read: &Alignment, before: Option<&Alignment>) -> f64 {
    asked.or((read.start != 0.0).then_some(read.start)).or(before.map(|b| b.start)).unwrap_or(0.0)
}

fn nl() -> bool {
    crate::lang::current() == crate::lang::Lang::Nl
}

pub fn mark_label(code: &'static str) -> &'static str {
    if nl() { code } else { english_mark(code) }
}

fn label_in_english(text: &str) -> String {
    let text = text.replace(',', ".");
    match text.split_once(' ') {
        Some((mark, rest)) => format!("{} {rest}", english_mark(mark)),
        None => text,
    }
}

fn english_mark(code: &str) -> &str {
    match code {
        "BA" => "BOA",
        "EA" => "EOA",
        "BB" => "PC",
        "EB" => "PT",
        "OB" => "PCC",
        "HP" => "PI",
        "BO" => "TS",
        "EO" => "ST",
        "BC" => "SC",
        "EC" => "CS",
        "BP" | "OO" => "SS",
        other => other,
    }
}

pub struct AxisDrawing {
    pub curves: usize,
    pub spirals: Vec<(f64, f64)>,
}

pub fn draw_axis(ctx: &Ctx, al: &Alignment, axis: &LayerSpec, axis_t: &LayerSpec, drawn: bool, data: &[(String, String)], out: &mut Out) -> Result<AxisDrawing, String> {
    draw_axis_with_ticks(ctx, al, axis, axis_t, drawn, data, Stationing::rounds, out)
}

#[allow(clippy::too_many_arguments)]
fn draw_axis_with_ticks(ctx: &Ctx, al: &Alignment, axis: &LayerSpec, axis_t: &LayerSpec, drawn: bool, data: &[(String, String)], ticks: fn(&Stationing, f64) -> Vec<(f64, f64)>, out: &mut Out) -> Result<AxisDrawing, String> {
    let opt = &ctx.opt;
    let (f, k) = (ctx.f, ctx.k);
    let len = al.length();
    let (poly, spiral_data) = al.to_polyline_data(0.001 * f);
    let al = &al.clone().turning_one_way_per_piece();
    let mut pairs: Vec<(&str, String)> = vec![("as", al.name.clone()), ("beginstation", format!("{:.3}", al.start)), ("lengte_m", format!("{:.3}", len / f))];
    pairs.extend(data.iter().map(|(k, v)| (k.as_str(), v.clone())));
    pairs.extend(spiral_data.iter().map(|(k, v)| (k.as_str(), v.clone())));
    let equations = super::stationing::records_of(al, &poly, &pairs)?;
    pairs.extend(equations.iter().map(|(k, v)| (k.as_str(), v.clone())));
    let d = super::whole_record(&pairs)?;
    let km = ctx.layer("AM", "KILOMETRERING", Element::G)?;
    let km_t = ctx.layer("AM", "KILOMETRERING", Element::T)?;
    let tp = ctx.layer("AM", "TANGENTPUNT", Element::G)?;
    let tp_t = ctx.layer("AM", "TANGENTPUNT", Element::T)?;
    if drawn {
        out.put(axis, [styled(EntityType::LwPolyline(poly), axis, k, Some(&d))]);
    }
    let normal = |dir: f64| [-(dir.sin()), dir.cos()];
    let tick = opt.tick.max(1.0) * f;
    let label_every = opt.label_every.max(opt.tick) * f;
    let stations = al.stationing(f);
    for (s, st) in ticks(&stations, tick) {
        let (p, dir) = al.at(s);
        let n = normal(dir);
        let big = ((st * f / label_every).round() * label_every - st * f).abs() < 1e-6 * f.max(1.0);
        let half = if big { 2.5 * k } else { 1.0 * k };
        out.put(&km, [line([p[0] - n[0] * half, p[1] - n[1] * half], [p[0] + n[0] * half, p[1] + n[1] * half], &km, k)]);
        if big {
            let at = [p[0] + n[0] * 3.5 * k, p[1] + n[1] * 3.5 * k];
            let t = ctx.text(at, &stations.shown(s / f), 1.8, crate::emit::readable(dir + FRAC_PI_2), &km_t, None);
            out.put(&km_t, [aligned(t, TextHorizontalAlignment::Left, TextVerticalAlignment::Middle)]);
        }
    }
    for m in al.marks() {
        let (p, dir) = al.at(m.s);
        let n = normal(dir);
        let half = 4.0 * k;
        out.put(&tp, [line([p[0] - n[0] * half, p[1] - n[1] * half], [p[0] + n[0] * half, p[1] + n[1] * half], &tp, k)]);
        let at = [p[0] - n[0] * 5.0 * k, p[1] - n[1] * 5.0 * k];
        let t = ctx.text(at, &format!("{} {}", mark_label(m.code), stations.shown(m.s / f)), 1.8, crate::emit::readable(dir + FRAC_PI_2), &tp_t, None);
        out.put(&tp_t, [aligned(t, TextHorizontalAlignment::Right, TextVerticalAlignment::Middle)]);
    }
    let mut drawing = AxisDrawing { curves: 0, spirals: Vec::new() };
    let comma = |v: f64, d: usize| format!("{v:.d$}").with_decimal_mark();
    for seg in &al.segs {
        let (p, dir) = seg.at(seg.length() / 2.0);
        let n = normal(dir);
        let label = match seg {
            Seg::Arc { r, .. } => {
                drawing.curves += 1;
                format!("R = {}", comma(r / f, 2))
            }
            Seg::Spiral { len, .. } => {
                let a = seg.spiral_a().unwrap_or(0.0) / f;
                drawing.spirals.push((a, len / f));
                format!("A = {} · L = {}", comma(a, 1), comma(len / f, 2))
            }
            Seg::Line { .. } => continue,
        };
        let side = seg.curvature(seg.length() / 2.0).signum();
        let at = [p[0] + n[0] * side * 3.0 * k, p[1] + n[1] * side * 3.0 * k];
        out.put(axis_t, [ctx.text(at, &label, 1.8, crate::emit::readable(dir), axis_t, None)]);
    }
    let (p0, dir0) = al.at(0.0);
    let back = [p0[0] - dir0.cos() * 6.0 * k, p0[1] - dir0.sin() * 6.0 * k];
    let t = ctx.text(back, &al.name, 3.5, crate::emit::readable(dir0), axis_t, Some(&d));
    out.put(axis_t, [aligned(t, TextHorizontalAlignment::Right, TextVerticalAlignment::Middle)]);
    Ok(drawing)
}

pub fn create(opt: &super::CivielOptions, input: AxisInput, name: Option<String>, start: Option<f64>, status: Option<crate::nlcs::Status>) -> Result<String, String> {
    let doc = super::document(&["as"], &input.line.into_iter().collect::<Vec<_>>())?;
    let _held = crate::bridge::hold_writes();
    let (mut al, from) = input.read(&doc, Kind::Alignment, name.as_deref(), status)?;
    let renamed = name.is_some();
    if let Some(n) = name {
        al.name = n;
    }
    if al.name.is_empty() {
        al.name = next_name(&doc);
    }
    let drawn = from.kept_as_drawn().is_none();
    let (revised, status, others): (Option<(Handle, Alignment)>, crate::nlcs::Status, Vec<crate::nlcs::Status>) = if let Some(axis) = from.existing() {
        let h = axis.common().handle;
        if !Kind::Alignment.is_own(axis) {
            return Err(Kind::Alignment.not_its_own(axis));
        }
        let own = Kind::Alignment.status_kept(axis, status)?.unwrap_or(crate::nlcs::Status::N);
        if renamed && line_name(axis) != al.name {
            if let Some((taken, _, _)) = axes_named(&doc, &al.name).into_iter().find(|(other, layer, _)| *other != h && axis_status(layer) == Some(own)) {
                return Err(name_taken(&al.name, taken));
            }
        }
        let mut others: Vec<crate::nlcs::Status> = if from.drawn_line().is_some() && status.is_none() { axes_named(&doc, &al.name).iter().filter_map(|(_, layer, _)| axis_status(layer)).filter(|on| *on != own).collect() } else { Vec::new() };
        others.dedup();
        (Alignment::from_entity(axis).map(|before| (h, before)), own, others)
    } else {
        axis_to_revise(&doc, &al.name, status)?
    };
    al.start = start_station(start, &al, revised.as_ref().map(|(_, before)| before));
    let mut opt = opt.clone();
    opt.nlcs.status = status;
    let ctx = Ctx::new(&opt)?;
    let f = ctx.f;
    let dropped = super::stationing::settle(&mut al, revised.as_ref().map(|(_, before)| before).or(from.before()), f);
    let len = al.length();
    let axis = ctx.layer("AM", "AS", Element::G)?;
    let axis_t = ctx.layer("AM", "AS", Element::T)?;
    let mut out = Out::default();
    let revised_h = revised.as_ref().map(|r| r.0);
    let old: Option<EntityType> = match revised_h {
        Some(h) => standing(&doc, h)?,
        None => None,
    };
    let chosen_before = revised_h.filter(|_| old.as_ref().and_then(guideline_of).is_some());
    let guideline = from.drawn_line().filter(|line| !chosen_before.is_some_and(|axis| super::ontwerpcriteria::chosen_later(axis, line.common().handle))).and_then(guideline_of);
    let drawing = draw_axis(&ctx, &al.clone().in_the_pieces_of(old.as_ref()), &axis, &axis_t, drawn, guideline.as_slice(), &mut out)?;
    let from_file = old.as_ref().filter(|_| drawn).and_then(|e| super::data_value(e, "bron"));
    let along = from.kept_as_drawn().map(|axis| Ok::<_, String>(Along { line: axis.common().handle, changed: with_name_and_start(axis, &al, guideline.as_slice())? })).transpose()?;
    let data_changed = along.as_ref().is_some_and(|along| along.changed.is_some());
    let Laid { handles, axis: axis_h, changed, unmatched } = crate::bridge::with_import_undo(&al.name, || {
        let laid = lay(&ctx, &al.name, (&axis, &axis_t), revised.as_ref(), old.as_ref(), along, out)?;
        if let (Some(line), Some(h)) = (from.drawn_line(), laid.axis) {
            remember_line(line, h);
        }
        Ok(laid)
    })?;
    let written = handles.len() + usize::from(revised_h.is_some() && drawn);
    if let Some(h) = axis_h {
        super::api::note("as", super::api::handle_text(h));
    }
    let mut after = String::new();
    if let (Some((h, before)), true) = (&revised, drawn || data_changed) {
        after = revised_note(*h, &al.name, Some(before.name.as_str()).filter(|was| !was.is_empty()), changed, from_file.as_deref(), unmatched);
    }
    after.push_str(&dropped);
    after.push_str(from.how_to_make_a_second(renamed));
    if !others.is_empty() {
        let list = others.iter().map(|s| s.code()).collect::<Vec<_>>().join(", ");
        super::api::note("andere_status", others.iter().map(|s| s.code()).collect::<Vec<_>>());
        after.push(' ');
        after.push_str(&crate::lang::tr_format!(
            "Er is ook een as '{}' met status {list}; die blijft zoals hij is (STATUS= kiest welke).",
            "There is also an alignment '{}' with status {list}; it stays as it is (STATUS= chooses which).",
            al.name
        ));
    }
    super::api::note("status", status.code());
    let curves = drawing.curves;
    super::api::note("naam", al.name.clone());
    super::api::note("lengte_m", len / f);
    super::api::note("beginstation", al.start);
    super::api::note("eindstation", al.start + len / f);
    let stations = al.stationing(f);
    if stations.has_equations() {
        super::api::note("stationssprongen", stations.listed());
        super::api::note("beginstation_tekst", stations.shown(0.0));
        super::api::note("eindstation_tekst", stations.shown(len / f));
    }
    super::api::note("bogen", curves);
    super::api::note("overgangsbogen", drawing.spirals.iter().map(|(a, l)| serde_json::json!({"A": a, "L": l})).collect::<Vec<_>>());
    super::api::note("raakpunten", al.marks().iter().map(|m| stations.beside(serde_json::json!({"code": m.code, "station": al.start + m.s / f}), &[("station", m.s / f)])).collect::<Vec<_>>());
    let spirals = if drawing.spirals.is_empty() { String::new() } else { format!(", {} {}", drawing.spirals.len(), crate::lang::tr("overgangsbogen", "transition curves")) };
    Ok(tr_format!(
        "{}: {} m, {} bocht(en){spirals}, stationering {} tot {} — {written} elementen.{after}",
        "{}: {} m, {} curve(s){spirals}, stations {} to {} — {written} elements.{after}",
        al.name,
        format!("{:.2}", len / f).with_decimal_mark(),
        curves,
        stations.shown(0.0),
        stations.shown(len / f)
    ))
}

pub(super) struct Laid {
    pub handles: Vec<Handle>,
    pub axis: Option<Handle>,
    pub changed: bool,
    pub unmatched: usize,
}

pub(super) struct Along {
    pub line: Handle,
    pub changed: Option<EntityType>,
}

pub(super) fn lay(
    ctx: &Ctx, name: &str, on: (&LayerSpec, &LayerSpec), revised: Option<&(Handle, Alignment)>, old: Option<&EntityType>, along: Option<Along>, mut out: Out,
) -> Result<Laid, String> {
    let (along, line_changed) = along.map(|along| (along.line, along.changed)).unzip();
    let update = match (old, along) {
        (Some(old), None) => {
            let new = out.layers.iter_mut().find(|(spec, _)| spec.name == on.0.name).map(|(_, v)| v.remove(0)).ok_or(tr("de as is niet getekend", "the alignment was not drawn"))?;
            Some(revise_axis(old, new))
        }
        _ => line_changed.flatten(),
    };
    let changed = match (&update, old) {
        (Some(new), Some(old)) => super::labels::entity_fingerprint(new) != super::labels::entity_fingerprint(old),
        _ => false,
    };
    if let Some(revised) = revised {
        let (handles, unmatched) = revise_in_place(ctx, name, on, revised, old, update, out, false)?;
        return Ok(Laid { handles, axis: Some(revised.0), changed, unmatched });
    }
    let ((handles, axis), _, _) = super::rerun::replace(name, None, |_| Ok(Vec::new()), || {
        let handles = out.write_handles(name)?;
        let axis = along.or(handles.first().copied());
        if let Some(line) = &update {
            crate::bridge::update_drawn(name, vec![line.clone()])?;
        }
        if let Some(h) = axis {
            crate::bridge::index_add("as", name, &[h], false);
            super::rerun::keep(&axis_run(h), &handles.iter().copied().filter(|d| *d != h).collect::<Vec<_>>());
        }
        Ok((handles, axis))
    })?;
    Ok(Laid { handles, axis, changed, unmatched: 0 })
}

pub(super) fn axis_run(h: Handle) -> String {
    super::rerun::key("as", &super::api::handle_text(h))
}

#[allow(clippy::too_many_arguments)]
pub(super) fn revise_in_place(ctx: &Ctx, name: &str, (axis, axis_t): (&LayerSpec, &LayerSpec), (h, old_al): &(Handle, Alignment), old: Option<&EntityType>, update: Option<EntityType>, marks: Out, only_where_marked: bool) -> Result<(Vec<Handle>, usize), String> {
    let unmatched = std::cell::Cell::new(0);
    let marked = std::cell::Cell::new(!only_where_marked);
    let earlier = |mut earlier: Vec<Handle>| {
        if earlier.is_empty() {
            let (found, missing) = drawn_beside(ctx, *h, old_al, axis, axis_t)?;
            earlier = found;
            unmatched.set(missing);
        }
        earlier.retain(|e| e != h);
        if !marked.get() && crate::bridge::entities(&earlier)?.iter().any(Option::is_some) {
            marked.set(true);
        }
        Ok(earlier)
    };
    let updated = std::cell::Cell::new(false);
    let replaced = super::rerun::replace(name, Some(&axis_run(*h)), earlier, || {
        let handles = if marked.get() { marks.write_handles(name)? } else { Vec::new() };
        if let Some(e) = &update {
            crate::bridge::update_drawn(name, vec![e.clone()])?;
            updated.set(true);
            if let Some(revised) = Alignment::from_entity(e) {
                super::geotechnics::section::renumbered(*h, old_al, &revised, ctx.f);
            }
        }
        crate::bridge::index_add("as", name, &[*h], false);
        Ok(handles)
    });
    if let (Err(e), true, Some(old)) = (&replaced, updated.get(), old) {
        if let Err(more) = crate::bridge::update_drawn(name, vec![old.clone()]) {
            return Err(format!("{e}\n{more}"));
        }
    }
    replaced.map(|(handles, _, _)| (handles, unmatched.get()))
}

pub(super) fn axis_marks(ctx: &Ctx, al: &Alignment) -> Result<Out, String> {
    let axis = ctx.layer("AM", "AS", Element::G)?;
    let axis_t = ctx.layer("AM", "AS", Element::T)?;
    let mut out = Out::default();
    draw_axis(ctx, al, &axis, &axis_t, true, &[], &mut out)?;
    if let Some((_, v)) = out.layers.iter_mut().find(|(spec, _)| spec.name == axis.name) {
        if !v.is_empty() {
            v.remove(0);
        }
    }
    Ok(out)
}

pub(super) fn axis_to_revise(doc: &CadDocument, name: &str, asked: Option<crate::nlcs::Status>) -> Result<(Option<(Handle, Alignment)>, crate::nlcs::Status, Vec<crate::nlcs::Status>), String> {
    use crate::nlcs::Status;
    let _held = crate::bridge::hold_writes();
    let named: Vec<(Handle, Status, Alignment)> = axes_named(doc, name).into_iter().filter_map(|(h, layer, a)| axis_status(&layer).map(|s| (h, s, a))).collect();
    let mut statuses: Vec<Status> = Vec::new();
    for (_, s, _) in &named {
        if !statuses.contains(s) {
            statuses.push(*s);
        }
    }
    let status = match asked {
        Some(s) => s,
        None if statuses.is_empty() || statuses.contains(&Status::N) => Status::N,
        None if statuses.len() == 1 => statuses[0],
        None => {
            let list = statuses.iter().map(|s| s.code()).collect::<Vec<_>>().join(", ");
            return Err(crate::lang::tr_format!(
                "Er zijn assen '{}' met status {list}: geef met STATUS= aan welke herzien moet.",
                "There are alignments '{}' with status {list}: say with STATUS= which one to revise.",
                name
            ));
        }
    };
    let others = if asked.is_none() { statuses.into_iter().filter(|s| *s != status).collect() } else { Vec::new() };
    let axes = named.into_iter().filter(|(_, s, _)| *s == status).map(|(h, _, a)| (h, a)).collect();
    Ok((the_only_one(axes, |axis| axis.0, name)?, status, others))
}

fn the_only_one<T>(mut axes: Vec<T>, handle: impl Fn(&T) -> Handle, name: &str) -> Result<Option<T>, String> {
    if axes.len() > 1 {
        let n = axes.len();
        let list = listed(axes.iter().map(handle));
        return Err(crate::lang::tr(
            &format!("Er zijn al {n} assen '{name}' met deze status ({list}): welke herzien moet, is niet te weten. Wis de assen die niet meer gelden, of geef een andere NAAM=."),
            &format!("There are already {n} alignments '{name}' with this status ({list}): which one to revise cannot be known. Erase those that no longer hold, or give another NAAM=."),
        )
        .to_string());
    }
    Ok(axes.pop())
}

fn each_once<'a>(names: impl Iterator<Item = &'a str>) -> String {
    names.collect::<BTreeSet<_>>().into_iter().collect::<Vec<_>>().join(", ")
}

fn listed(handles: impl Iterator<Item = Handle>) -> String {
    handles.map(super::api::handle_text).collect::<Vec<_>>().join(", ")
}

pub(super) enum Supplied {
    Again(Handle, Alignment),
    New,
    BesideNamesakes { standing: String, layers: String },
    BesideItsId { named: String, standing: String, layer: String },
    OneOfSeveral { claims: usize, standing: String, layer: String },
}

const UNIQUE_BY_ITSELF: usize = 16;

fn numbered_by_an_export(supplied: &str, drawn: &str) -> bool {
    let number = supplied.strip_prefix(drawn).and_then(|rest| rest.strip_prefix(" (")?.strip_suffix(')'));
    number.is_some_and(|number| number.parse::<u32>().is_ok())
}

struct Standing<'a> {
    line: &'a EntityType,
    axis: (Handle, Alignment),
    layer: String,
    name: Option<&'a str>,
    id: Option<&'a str>,
}

pub(super) fn axes_supplied(doc: &CadDocument, supplied: &[(&str, Option<&str>)], status: crate::nlcs::Status) -> Result<Vec<Supplied>, String> {
    let _held = crate::bridge::hold_writes();
    let lines: Vec<EntityType> = lines_on(doc, "AS", is_axis).into_iter().filter(|e| axis_status(&e.common().layer) == Some(status)).collect();
    let drawn_here: Vec<Handle> = crate::bridge::index_read().into_iter().filter(|(kind, _, _)| kind == "as").flat_map(|(_, _, drawn)| drawn).collect();
    which_are_supplied(&lines, &drawn_here, supplied)
}

fn which_are_supplied(lines: &[EntityType], drawn_here: &[Handle], supplied: &[(&str, Option<&str>)]) -> Result<Vec<Supplied>, String> {
    let drawn: Vec<Standing> = lines
        .iter()
        .filter_map(|line| {
            let (axis, h, layer) = as_drawn(line)?;
            Some(Standing { line, axis: (h, axis), layer, name: crate::object_data::value(line, "as"), id: crate::object_data::value(line, super::uitwisseling::SOURCE_ID) })
        })
        .collect();
    let named = |name: &str| drawn.iter().filter(|standing| standing.name == Some(name)).collect::<Vec<_>>();
    let mut revised: BTreeMap<usize, &Standing> = BTreeMap::new();
    let free = |revised: &BTreeMap<usize, &Standing>, standing: &Standing| revised.values().all(|other| other.axis.0 != standing.axis.0);
    for (i, (name, id)) in supplied.iter().enumerate() {
        let exact: Vec<&Standing> = named(name).into_iter().filter(|standing| standing.id == *id).collect();
        let claims = supplied.iter().filter(|other| **other == (*name, *id)).count();
        let same = match (exact.as_slice(), claims) {
            ([] | [_], 2..) => None,
            ([_, _, ..], 1) if id.is_some() => {
                let own = exact.into_iter().filter(|standing| super::uitwisseling::owns_its_id(standing.line, lines, drawn_here)).collect();
                the_only_one(own, |standing| standing.axis.0, name)?
            }
            _ => the_only_one(exact, |standing| standing.axis.0, name)?,
        };
        revised.extend(same.map(|standing| (i, standing)));
    }
    let with_its_id = |revised: &BTreeMap<usize, &Standing>, id: &str| {
        drawn.iter().filter(|standing| standing.id == Some(id) && free(revised, standing) && super::uitwisseling::owns_its_id(standing.line, lines, drawn_here)).collect::<Vec<_>>()
    };
    let left = |revised: &BTreeMap<usize, &Standing>, alike: &dyn Fn(&(&str, Option<&str>)) -> bool| -> Vec<usize> {
        (0..supplied.len()).filter(|i| !revised.contains_key(i) && alike(&supplied[*i])).collect()
    };
    for (i, (name, id)) in supplied.iter().enumerate() {
        let Some(id) = id.filter(|id| left(&revised, &|other| other.1 == Some(*id)) == [i]) else { continue };
        let renamed = <[&Standing; 1]>::try_from(with_its_id(&revised, id)).ok().map(|[only]| only)
            .filter(|standing| id.chars().count() >= UNIQUE_BY_ITSELF || standing.name.is_some_and(|drawn| numbered_by_an_export(name, drawn) && supplied.iter().any(|(beside, _)| *beside == drawn)));
        revised.extend(renamed.map(|standing| (i, standing)));
    }
    for (i, (name, _)) in supplied.iter().enumerate() {
        if let ([only], true) = (named(name).as_slice(), left(&revised, &|other| other.0 == *name) == [i]) {
            if only.id.is_none() && free(&revised, only) {
                revised.insert(i, only);
            }
        }
    }
    Ok(supplied.iter().enumerate().map(|(i, (name, id))| match revised.get(&i) {
        Some(standing) => Supplied::Again(standing.axis.0, standing.axis.1.clone()),
        None if named(name).is_empty() => match id.map(|id| with_its_id(&revised, id)).filter(|there| !there.is_empty()) {
            Some(there) => Supplied::BesideItsId {
                named: each_once(there.iter().filter_map(|standing| standing.name)),
                standing: listed(there.iter().map(|standing| standing.axis.0)),
                layer: each_once(there.iter().map(|standing| standing.layer.as_str())),
            },
            None => Supplied::New,
        },
        None => {
            let beside: Vec<&Standing> = named(name).into_iter().filter(|standing| free(&revised, standing)).collect();
            let claims = |standing: &Standing| left(&revised, &|other| other.0 == *name && (standing.id.is_none() || standing.id == other.1)).len();
            if let Some(standing) = beside.iter().find(|standing| (standing.id.is_none() || standing.id == *id) && claims(standing) > 1) {
                return Supplied::OneOfSeveral { claims: claims(standing), standing: super::api::handle_text(standing.axis.0), layer: standing.layer.clone() };
            }
            Supplied::BesideNamesakes { standing: listed(beside.iter().map(|standing| standing.axis.0)), layers: each_once(beside.iter().map(|standing| standing.layer.as_str())) }
        }
    }).collect())
}

fn axis_status(layer: &str) -> Option<crate::nlcs::Status> {
    status_on(layer, "AS")
}

fn status_on(layer: &str, object: &str) -> Option<crate::nlcs::Status> {
    crate::nlcs::parse_layer(layer).ok().filter(|l| l.group == "AM" && l.object == object && l.element == "G").map(|l| l.status)
}

pub(super) fn axes_named(doc: &CadDocument, name: &str) -> Vec<(Handle, String, Alignment)> {
    let named = |e: &EntityType| is_axis(e) && super::data_value(e, "as").as_deref() == Some(name);
    lines_on(doc, "AS", named).iter().filter_map(as_drawn).map(|(al, h, layer)| (h, layer, al)).collect()
}

fn lines_on(doc: &CadDocument, object: &str, wanted: impl Fn(&EntityType) -> bool) -> Vec<EntityType> {
    let wanted = |e: &EntityType| status_on(&e.common().layer, object).is_some() && wanted(e) && as_drawn(e).is_some();
    let mut found: Vec<EntityType> = Vec::new();
    let queried = crate::bridge::visit_query_pages(serde_json::json!({ "layer": format!("*-AM-{object}-G") }), 500, |e| {
        if wanted(&e) {
            found.push(e);
        }
        Ok(())
    });
    if queried.is_err() {
        found = doc.model_space_entities().filter(|e| wanted(e)).cloned().collect();
    }
    found.sort_by_key(|e| u64::from(e.common().handle));
    found.dedup_by_key(|e| e.common().handle);
    found
}

fn drawn_beside(ctx: &Ctx, h: Handle, old: &Alignment, axis: &LayerSpec, axis_t: &LayerSpec) -> Result<(Vec<Handle>, usize), String> {
    let standing = |ticks| {
        let mut expected = Out::default();
        draw_axis_with_ticks(ctx, old, axis, axis_t, false, &[], ticks, &mut expected)?;
        Ok::<_, String>(standing_as(ctx, h, old, &expected))
    };
    let at_rounds = standing(Stationing::rounds)?;
    if at_rounds.1 == 0 {
        return Ok(at_rounds);
    }
    let stepped_from_the_start = standing(Stationing::steps_from_the_start)?;
    Ok(if stepped_from_the_start.1 < at_rounds.1 { stepped_from_the_start } else { at_rounds })
}

fn standing_as(ctx: &Ctx, h: Handle, old: &Alignment, expected: &Out) -> (Vec<Handle>, usize) {
    let b = old.bbox();
    let m = 20.0 * ctx.k;
    let area = [b[0] - m, b[1] - m, b[2] + m, b[3] + m];
    let tol = 1e-4 * ctx.f;
    let near = |a: [f64; 2], b: [f64; 2]| (a[0] - b[0]).hypot(a[1] - b[1]) <= tol;
    let same = |a: &EntityType, b: &EntityType| match (a, b) {
        (EntityType::LwPolyline(a), EntityType::LwPolyline(b)) => {
            a.vertices.len() == b.vertices.len() && a.vertices.iter().zip(&b.vertices).all(|(p, q)| near([p.location.x, p.location.y], [q.location.x, q.location.y]))
        }
        (EntityType::Text(a), EntityType::Text(b)) => {
            let at = |t: &ocs_plugin_api::host::codec::entities::Text| t.alignment_point.map(|p| [p.x, p.y]).unwrap_or([t.insertion_point.x, t.insertion_point.y]);
            label_in_english(&a.value) == label_in_english(&b.value) && near(at(a), at(b))
        }
        _ => false,
    };
    let mut found = Vec::new();
    let mut missing = 0;
    for (spec, wanted) in &expected.layers {
        let mut there: Vec<EntityType> = Vec::new();
        if crate::bridge::visit_query_pages(serde_json::json!({"layer": spec.name, "bounds": area}), 500, |e| {
            there.push(e);
            Ok(())
        })
        .is_err()
        {
            missing += wanted.len();
            continue;
        }
        let mut used = vec![false; there.len()];
        for w in wanted {
            match (0..there.len()).find(|&i| !used[i] && there[i].common().handle != h && same(w, &there[i])) {
                Some(i) => {
                    used[i] = true;
                    found.push(there[i].common().handle);
                }
                None => missing += 1,
            }
        }
    }
    (found, missing)
}

fn guideline_of(line: &EntityType) -> Option<(String, String)> {
    let key = super::ontwerpcriteria::KEY;
    super::data_value(line, key).map(|choice| (key.to_owned(), choice))
}

pub(super) fn revise_axis(old: &EntityType, new: EntityType) -> EntityType {
    let data = new.common().extended_data.get_record(crate::bridge::XDATA_APP).cloned();
    let kept = if guideline_of(&new).is_none() { guideline_of(old) } else { None };
    let mut e = new;
    *e.common_mut() = old.common().clone();
    if let Some(mut d) = data {
        d.values.extend(kept.map(|(key, choice)| ocs_plugin_api::host::XDataValue::String(format!("{key}={choice}"))));
        e.common_mut().extended_data.upsert_record(d);
    }
    e
}

pub(super) fn revised_note(h: Handle, name: &str, before: Option<&str>, changed: bool, from_file: Option<&str>, unmatched: usize) -> String {
    let hex = super::api::handle_text(h);
    let was = before.unwrap_or(name);
    let stale = if changed { drawn_on(h, &hex, was) } else { Vec::new() };
    super::api::note("herzien", hex.clone());
    super::api::note("verouderd", stale.clone());
    let mut text = match from_file {
        Some(file) => format!(" {}", crate::lang::tr(&format!("De as '{name}' uit {file} is herzien ({hex}); hij komt nu uit deze tekening."), &format!("The alignment '{name}' from {file} has been revised ({hex}); it now comes from this drawing."))),
        None if was != name => format!(" {}", tr_format!("De as '{was}' heet nu '{name}' ({hex}).", "The alignment '{was}' is now called '{name}' ({hex}).")),
        None => format!(" {}", crate::lang::tr(&format!("De as '{name}' is herzien ({hex})."), &format!("The alignment '{name}' has been revised ({hex})."))),
    };
    if !stale.is_empty() {
        text.push_str(&format!(" {} {}.", crate::lang::tr("Op de as getekend, nu verouderd:", "Drawn on the alignment, now out of date:"), stale.join(", ")));
    }
    if unmatched > 0 {
        super::api::note("niet_gevonden", unmatched);
        text.push_str(&format!(
            " {}",
            crate::lang::tr(
                &format!("{unmatched} stationering- of tekstelementen van de oude as zijn niet gevonden zoals deze opdracht ze tekent (andere instellingen, of met de hand gewijzigd); ze blijven staan op de lagen AM-KILOMETRERING, AM-TANGENTPUNT en AM-AS."),
                &format!("{unmatched} stationing or text elements of the old alignment were not found as this command draws them (other settings, or changed by hand); they remain on the layers AM-KILOMETRERING, AM-TANGENTPUNT and AM-AS."),
            )
        ));
    }
    text
}

pub(super) fn drawn_on(h: Handle, hex: &str, name: &str) -> Vec<String> {
    let mut stale = Vec::new();
    let products: Vec<String> = super::graaf::read().into_iter().filter(|p| super::api::parse_handle(&p.as_handle).ok() == Some(h)).map(|p| p.soort).collect();
    if !products.is_empty() {
        stale.push(format!("{} (CIV_PROFILES_UPDATE)", products.join(", ")));
    }
    let index = crate::bridge::index_read();
    if index.iter().any(|(k, key, _)| k == "labels" && key.split(' ').nth(1).is_some_and(|b| b.eq_ignore_ascii_case(hex))) {
        stale.push("labels (CIV_LABELS_UPDATE)".to_string());
    }
    if index.iter().any(|(k, key, hs)| k == "ontwerpprofiel" && !hs.is_empty() && (key.eq_ignore_ascii_case(hex) || key == name)) {
        stale.push(design_out_of_date());
    }
    let mut corridors: Vec<&str> = index
        .iter()
        .filter(|(k, _, hs)| k == "corridor" && !hs.is_empty())
        .map(|(_, key, _)| super::corridor::from_index_key(key))
        .filter(|(corridor, axis)| axis.map_or(corridor.strip_prefix("Corridor ") == Some(name), |a| a == h))
        .map(|(corridor, _)| corridor)
        .collect();
    corridors.dedup();
    if !corridors.is_empty() {
        stale.push(format!("{} (CIV_CORRIDOR)", corridors.join(", ")));
    }
    stale
}

pub(super) fn design_out_of_date() -> String {
    format!("{} (CIV_DESIGN_PROFILE)", crate::lang::tr("ontwerpprofiel", "design profile"))
}

fn heights(ground: &mut Maaiveld, pts: &[XY], f: f64) -> Vec<Option<f64>> {
    ground.load(pts.iter().copied());
    pts.iter().map(|p| ground.height(*p, f)).collect()
}

pub fn profile_stations(al: &Alignment, opt: &super::CivielOptions, f: f64) -> Vec<f64> {
    let (len, step) = (al.length(), opt.step.max(0.1) * f);
    let mut ss: Vec<f64> = Vec::new();
    let mut s = 0.0;
    while s < len {
        ss.push(s);
        s += step;
    }
    ss.push(len);
    ss.extend(al.marks().into_iter().map(|m| m.s));
    ss.sort_by(f64::total_cmp);
    ss.dedup_by(|a, b| (*a - *b).abs() < 1e-6);
    ss
}

pub fn section_layout(opt: &super::CivielOptions, f: f64) -> (super::graaf::Snijlijnen, Vec<f64>) {
    let layout = super::graaf::Snijlijnen { afstand: opt.section_every.max(1.0), links: opt.left.max(1.0), rechts: opt.right.max(1.0), eenheid: f };
    let (left, right) = (layout.links, layout.rechts);
    let step = (opt.step.max(0.1)).min((left + right) / 20.0);
    let mut offsets = Vec::new();
    let mut d = -left;
    while d < right - 1e-9 {
        offsets.push(d);
        d += step;
    }
    offsets.push(right);
    (layout, offsets)
}

pub fn section_points(al: &Alignment, layout: &super::graaf::Snijlijnen, offsets: &[f64]) -> Vec<(f64, Vec<XY>, XY)> {
    let f = layout.eenheid;
    layout
        .stations(al)
        .into_iter()
        .map(|s| {
            let (p, dir) = al.at(s);
            let right_n = [dir.sin(), -dir.cos()];
            (s, offsets.iter().map(|d| [p[0] + right_n[0] * d * f, p[1] + right_n[1] * d * f]).collect(), p)
        })
        .collect()
}

pub fn length_profile(opt: &super::CivielOptions, handle: Option<Handle>, at: Option<XY>, progress: &dyn Fn(String)) -> Result<String, String> {
    let drawing = super::drawing(&["tin", "ontwerpprofiel"], &handle.into_iter().collect::<Vec<_>>())?;
    let line = axis(&drawing.doc, handle)?;
    let terrains = Terrains::of(&drawing.doc);
    let (al, axis_h) = (line.0.clone(), line.1);
    let prepared = prepare_length_profile(opt, &drawing, &terrains, line, at, progress)?;
    let edited = design_was_edited(&super::document(&["lengteprofiel", "ontwerpprofiel"], &[axis_h])?, axis_h, &al.name);
    let title = prepared.title.clone();
    crate::bridge::with_import_undo(&title, || {
        let mut said = prepared.write(&terrains)?;
        said.push_str(&bring_design_into_section(opt, &al, axis_h, edited)?);
        Ok(said)
    })
}

pub(super) struct PreparedProfile {
    out: Out,
    kind: &'static str,
    axis: Handle,
    place: XY,
    frame: LayerSpec,
    layers_of_things: HashSet<String>,
    name: String,
    title: String,
    summary: String,
    suffix: String,
    cut_from: (super::graaf::Snijlijnen, Vec<super::doorsnede::Cuttable>),
    things: Option<String>,
    ground: Option<String>,
    opt: super::CivielOptions,
}

impl PreparedProfile {
    fn layers_standing(&self) -> Result<HashSet<String>, String> {
        Ok(crate::bridge::entities(&super::graaf::made(self.kind, self.axis))?.into_iter().flatten().map(|e| e.common().layer.clone()).collect())
    }

    fn draw_beside_locked_layers(&mut self, out: &mut Out, locked: &[String], standing: &HashSet<String>) -> Result<(), String> {
        let used: Vec<&String> = locked.iter().filter(|layer| standing.contains(*layer) || out.counts().iter().any(|(name, _)| name == *layer)).collect();
        if used.is_empty() {
            return Ok(());
        }
        let (free, held): (Vec<&String>, Vec<&String>) = used.into_iter().partition(|layer| self.layers_of_things.contains(*layer) && !standing.contains(*layer));
        let named = |layers: &[&String]| layers.iter().map(|layer| layer.as_str()).collect::<Vec<_>>().join(", ");
        if !held.is_empty() {
            return Err(crate::bridge::unlock_and_repeat(&named(&held)));
        }
        for layer in &free {
            out.draw_instead_on(&self.frame, layer);
        }
        self.suffix.push_str(&tr_format!(" Laag {} is vergrendeld: wat daarop hoort staat in dit profiel op laag {}.", " Layer {} is locked: what belongs on it is on layer {} in this profile.", named(&free), self.frame.name));
        Ok(())
    }

    pub(super) fn write(self, terrains: &Terrains) -> Result<String, String> {
        let label = self.title.clone();
        Ok(write_profiles(&label, vec![self], &[], terrains)?.0.remove(0))
    }
}

pub(super) fn write_profiles(label: &str, mut prepared: Vec<PreparedProfile>, gone: &[Handle], terrains: &Terrains) -> Result<(Vec<String>, Vec<Handle>), String> {
    let standing: Vec<HashSet<String>> = prepared.iter().map(PreparedProfile::layers_standing).collect::<Result<_, _>>()?;
    let layers: Vec<String> = prepared.iter().flat_map(|p| p.out.layers.iter().map(|(spec, _)| spec.name.clone())).chain(standing.iter().flatten().cloned()).collect();
    let mut outs: Vec<Out> = prepared.iter_mut().map(|p| std::mem::take(&mut p.out)).collect();
    crate::bridge::with_import_undo(label, || {
        let locked = crate::bridge::locked_by_hand(label, &layers)?;
        for ((p, out), standing) in prepared.iter_mut().zip(&mut outs).zip(&standing) {
            p.draw_beside_locked_layers(out, &locked, standing)?;
        }
        let earlier: std::cell::RefCell<Vec<Vec<Handle>>> = Default::default();
        let (each, _, left) = super::rerun::replace(
            label,
            None,
            |_| {
                let old: Vec<Vec<Handle>> = prepared.iter().map(|p| super::graaf::made(p.kind, p.axis)).collect();
                let all = gone.iter().chain(old.iter().flatten()).copied().collect();
                *earlier.borrow_mut() = old;
                Ok(all)
            },
            || {
                let mut each = Vec::new();
                for (p, out) in prepared.iter().zip(outs) {
                    let expected: usize = out.layers.iter().map(|(_, entities)| entities.len()).sum();
                    let handles = out.write_handles(&p.title)?;
                    if handles.len() != expected {
                        return Err(crate::lang::tr("Niet alle profielelementen zijn toegevoegd.", "Not all profile elements were added.").into());
                    }
                    each.push(handles);
                }
                Ok(each)
            },
        )?;
        let left: std::collections::HashSet<Handle> = left.handles.into_iter().collect();
        let mut done = Vec::new();
        for ((p, handles), old) in prepared.iter().zip(each).zip(earlier.take()) {
            if p.kind == "lengteprofiel" {
                if let Some(h) = handles.first() {
                    crate::bridge::index_add("lengteprofiel", &p.name, &[*h], false);
                    super::api::note("lengteprofiel", super::api::handle_text(*h));
                }
            }
            let made: Vec<Handle> = handles.iter().copied().chain(old.into_iter().filter(|h| left.contains(h))).collect();
            super::graaf::register(terrains, p.kind, p.axis, p.place, &p.opt, Some((p.cut_from.0, p.cut_from.1.as_slice())), p.things.as_deref(), p.ground.clone(), &made)?;
            done.push(tr_format!("{}, {} elementen.{}", "{}, {} elements.{}", p.summary, handles.len(), p.suffix));
        }
        Ok((done, gone.iter().copied().filter(|h| left.contains(h)).collect()))
    })
}

fn read_around(drawing: &super::Drawing, area: [f64; 4]) -> Result<CadDocument, String> {
    drawing.missing_in(area).map_err(|e| format!("{} ({e})", crate::lang::tr("profielen niet gemaakt: de objecten en meetpunten langs de as zijn niet te lezen", "profiles not made: the objects and survey points along the axis cannot be read")))
}

fn drawn_section(axis: Handle) -> Result<Option<EntityType>, String> {
    let made = crate::bridge::entities(&super::graaf::made("lengteprofiel", axis))?;
    Ok(made.into_iter().flatten().find(|e| super::data_value(e, "lengteprofiel").is_some()))
}

fn levels_of_the_frame(axis: Handle, place: XY, v: f64, f: f64) -> Result<Option<f64>, String> {
    let Some(frame) = drawn_section(axis)? else { return Ok(None) };
    let same = |key: &str, now: f64| data_f64(&frame, key).is_some_and(|then| (then - now).abs() < 1e-6);
    let level_zero = data_f64(&frame, "y_basis").zip(data_f64(&frame, "basis")).map(|(y, basis)| y - basis * v * f);
    Ok(level_zero.filter(|_| same("x_nul", place[0]) && same("overhoging", v) && same("eenheid", f)))
}

pub(super) fn prepare_length_profile(opt: &super::CivielOptions, drawing: &super::Drawing, terrains: &Terrains, (al, axis_h, _): Line, at: Option<XY>, progress: &dyn Fn(String)) -> Result<PreparedProfile, String> {
    let opt = opt.clone();
    let ctx = Ctx::new(&opt)?;
    let placed = super::graaf::placed("lengteprofiel", axis_h);
    let moved = match (at, placed, drawn_section(axis_h)?) {
        (None, Some(_), Some(frame)) => section_moved(&frame)?,
        _ => [0.0, 0.0],
    };
    let wanted = at.or(placed.map(|at| [at[0] + moved[0], at[1] + moved[1]]));
    let was = super::graaf::laid_on("lengteprofiel", axis_h)?;
    let mut ground = Maaiveld::find_again(&ctx, terrains, &was.or(super::graaf::laid_along(axis_h)?))?;
    let (f, k) = (ctx.f, ctx.k);
    let len = al.length();
    let ss = profile_stations(&al, &opt, f);
    progress(tr_format!("Hoogtes langs {} ({}) …", "Heights along {} ({}) …", if al.name.is_empty() { tr("de as", "the alignment") } else { &al.name }, ground.label()));
    let pts: Vec<XY> = ss.iter().map(|s| al.at(*s).0).collect();
    let zs = heights(&mut ground, &pts, f);
    ground.confirm()?;
    let known: Vec<f64> = zs.iter().flatten().copied().collect();
    if known.is_empty() {
        return Err(ground.error().unwrap_or_else(|| tr_format!("geen hoogtes langs de as ({})", "no heights along the alignment ({})", ground.label())));
    }
    let (zmin, zmax) = known.iter().fold((f64::MAX, f64::MIN), |(a, b), z| (a.min(*z), b.max(*z)));
    let v = opt.exaggeration.max(1.0);
    let (layout, _) = section_layout(&opt, f);
    let around = read_around(drawing, layout.area(&al))?;
    let strip = Strip { left: layout.links * f, right: layout.rechts * f };
    let things = super::doorsnede::Things::read(&ctx, terrains, &around, layout.area(&al), &ground, std::slice::from_ref(&pts), Some(strip))?;
    let station_at = {
        let mut run = vec![0.0];
        for w in pts.windows(2) {
            run.push(run[run.len() - 1] + (w[1][0] - w[0][0]).hypot(w[1][1] - w[0][1]));
        }
        let ss = ss.clone();
        move |d: f64| {
            let i = run.partition_point(|r| *r <= d).clamp(1, run.len() - 1);
            let part = run[i] - run[i - 1];
            ss[i - 1] + if part > 0.0 { (d - run[i - 1]) / part * (ss[i] - ss[i - 1]) } else { 0.0 }
        }
    };
    let (mut traces, untraced) = things.trace(&pts, Nearby { any: Strip::both(f), levelled: strip, alongside: true });
    let from_sources = traces.len();
    let mut sewers = things.trace_sewers(&pts, Some(strip));
    traces.append(&mut sewers.traces);
    let named: Vec<Label> = traces.iter_mut().filter_map(|t| t.label.take()).map(|(at, words)| Label { at: [station_at(at[0]), at[1]], words }).collect();
    let named = super::doorsnede::stacked(named, super::doorsnede::LABEL_LETTER_MM * k, 2.6 * k / (v * f), (0.0, len));
    let missing = super::doorsnede::not_drawn(&untraced);
    let notes = sewers.note().into_iter().chain(missing.iter().cloned());
    let (low, high) = traces.iter().flat_map(|t| t.lines.iter().flatten()).chain(named.iter().map(|l| &l.at)).fold((zmin, zmax), |(a, b), p| (a.min(p[1]), b.max(p[1])));
    let kept = match wanted {
        Some(place) if placed == at.or(placed) => levels_of_the_frame(axis_h, [place[0] - moved[0], place[1]], v, f)?.map(|zero| zero + moved[1]),
        _ => None,
    };
    let designed = super::corridor::profile_of(&drawing.doc, axis_h, &al.name).ok().flatten().unwrap_or_default();
    let (low, high) = designed.iter().fold((low, high), |(a, b), pvi| (a.min(pvi.z), b.max(pvi.z)));
    let hstep = nice_step(((high - low) / 6.0).max(0.1));
    let base = (low / hstep).floor() * hstep - hstep;
    let top = (high / hstep).ceil() * hstep + hstep;
    let row = 14.0 * k;
    let bands = 3.0;
    let band = bands * row;
    let head = 42.0 * k;
    let place = wanted.unwrap_or_else(|| {
        let size = [head + len + 10.0 * k, band + (top - base) * v * f + 20.0 * k];
        let spot = crate::bridge::layout_spot("onder", size, clear_area(&ctx, &al), 30.0 * k);
        [spot[0] + head, spot[1]]
    });
    let at = [place[0], kept.map_or(place[1], |zero| zero + base * v * f - band)];
    let gx = |s: f64| at[0] + s;
    let gy = |z: f64| at[1] + band + (z - base) * v * f;
    let frame = ctx.layer("AL", "PROFIELBALK", Element::G)?;
    let frame_t = ctx.layer("AL", "PROFIELBALK", Element::T)?;
    let ground_l = ctx.layer("GW", "MAAIVELD", Element::G)?;
    let tp = ctx.layer("AM", "TANGENTPUNT", Element::G)?;
    let mut out = Out::default();
    let tag = record(&[("rol", "profiel".into())]);
    let pl = |pts: Vec<XY>, closed: bool, spec: &LayerSpec| crate::emit::polylines(&[(pts, closed)], &spec.name, k, Some(&tag));
    let (x0, x1, y0, y1) = (at[0] - head, gx(len), at[1], gy(top));
    let name = if al.name.is_empty() { tr("as", "alignment").to_string() } else { al.name.clone() };
    let title = tr_format!("Lengteprofiel {name}", "Long section {name}");
    let frame_data = record(&[
        ("lengteprofiel", format!("Lengteprofiel {name}")),
        ("as", al.name.clone()),
        ("as_handle", super::api::handle_text(axis_h)),
        ("x_nul", format!("{:.6}", gx(0.0))),
        ("y_basis", format!("{:.6}", gy(base))),
        ("basis", format!("{base:.4}")),
        ("overhoging", format!("{v}")),
        ("eenheid", format!("{f}")),
        ("beginstation", format!("{:.4}", al.start)),
        ("lengte_m", format!("{:.4}", len / f)),
    ]);
    out.put(&frame, crate::emit::polylines(&[(vec![[x0, y0], [x1, y0], [x1, y1], [x0, y1]], true)], &frame.name, k, Some(&frame_data)));
    for r in 1..=bands as usize {
        out.put(&frame, pl(vec![[x0, y0 + r as f64 * row], [x1, y0 + r as f64 * row]], false, &frame));
    }
    out.put(&frame, pl(vec![[at[0], y0], [at[0], y1]], false, &frame));
    for (r, title) in [tr("Stationering", "Station"), tr("Maaiveld (m)", "Ground level (m)"), tr("Alignement", "Alignment")].iter().enumerate() {
        let y = y0 + band - (r as f64 + 0.5) * row;
        let t = ctx.text([x0 + 2.0 * k, y], title, 1.8, 0.0, &frame_t, None);
        out.put(&frame_t, [aligned(t, TextHorizontalAlignment::Left, TextVerticalAlignment::Middle)]);
    }
    let mut z = base;
    while z <= top + 1e-9 {
        let y = gy(z);
        if z > base + 1e-9 && z < top - 1e-9 {
            out.put(&frame, pl(vec![[at[0], y], [x1, y]], false, &frame));
        }
        if z < top - 1e-9 {
            let t = ctx.text([at[0] - 2.0 * k, y + 1.4 * k], &nap(z, 2), 1.8, 0.0, &frame_t, None);
            out.put(&frame_t, [aligned(t, TextHorizontalAlignment::Right, TextVerticalAlignment::Middle)]);
        }
        z += hstep;
    }
    let label = nice_step(20.0 * opt.nlcs.scale / 1000.0).max(opt.step) * f;
    let mut cols: Vec<f64> = al.stations(label, true);
    cols.dedup_by(|a, b| (*a - *b).abs() < 6.0 * k);
    let stations = al.stationing(f);
    let height_at = |s: f64| -> Option<f64> {
        ss.iter().zip(&zs).min_by(|a, b| (a.0 - s).abs().total_cmp(&(b.0 - s).abs())).and_then(|(_, z)| *z)
    };
    for s in &cols {
        let x = gx(*s);
        out.put(&frame, pl(vec![[x, y0 + row], [x, y0 + band]], false, &frame));
        if *s > 1e-6 && *s < len - 1e-6 {
            out.put(&frame, pl(vec![[x, gy(base)], [x, y1]], false, &frame));
        }
        let rot = FRAC_PI_2;
        let st = stations.shown(s / f);
        out.put(&frame_t, [ctx.text([x - 1.0 * k, y0 + band - 0.5 * row], &st, 1.8, rot, &frame_t, None)]);
        if let Some(z) = height_at(*s) {
            out.put(&frame_t, [ctx.text([x - 1.0 * k, y0 + band - 1.5 * row], &nap(z, 2), 1.8, rot, &frame_t, None)]);
        }
    }
    let mid = y0 + 0.5 * row;
    let level = |kappa: f64| if kappa.abs() < 1e-12 { mid } else { mid + kappa.signum() * 0.3 * row };
    let mut run = 0.0;
    for (i, seg) in al.segs.iter().enumerate() {
        let l = seg.length();
        let spiral_at = |j: Option<usize>| j.and_then(|j| al.segs.get(j)).is_some_and(|g| matches!(g, Seg::Spiral { .. }));
        match seg {
            Seg::Line { .. } => out.put(&frame, pl(vec![[gx(run), mid], [gx(run + l), mid]], false, &frame)),
            Seg::Arc { r, sweep, .. } => {
                let y = mid + sweep.signum() * 0.3 * row;
                let mut pts = vec![[gx(run), y], [gx(run + l), y]];
                if !spiral_at(i.checked_sub(1)) {
                    pts.insert(0, [gx(run), mid]);
                }
                if !spiral_at(Some(i + 1)) {
                    pts.push([gx(run + l), mid]);
                }
                out.put(&frame, pl(pts, false, &frame));
                if l > 20.0 * k {
                    let t = ctx.text([gx(run + l / 2.0), y + sweep.signum() * -0.15 * row], &format!("R {:.0}", r / f), 1.8, 0.0, &frame_t, None);
                    out.put(&frame_t, [t]);
                }
            }
            Seg::Spiral { .. } => {
                let (y_a, y_b) = (level(seg.curvature(0.0)), level(seg.curvature(l)));
                out.put(&frame, pl(vec![[gx(run), y_a], [gx(run + l), y_b]], false, &frame));
                if let (Some(a), true) = (seg.spiral_a(), l > 20.0 * k) {
                    let side = seg.curvature(l / 2.0).signum();
                    let t = ctx.text([gx(run + l / 2.0), mid - side * 0.25 * row], &format!("A {:.0}", a / f), 1.8, 0.0, &frame_t, None);
                    out.put(&frame_t, [t]);
                }
            }
        }
        run += l;
    }
    for m in al.marks() {
        if m.s > 1e-6 && m.s < len - 1e-6 {
            out.put(&tp, pl(vec![[gx(m.s), y0 + row], [gx(m.s), y1]], false, &tp));
        }
    }
    let mut run_pts: Vec<XY> = Vec::new();
    for (s, z) in ss.iter().zip(&zs) {
        match z {
            Some(z) => run_pts.push([gx(*s), gy(*z)]),
            None => {
                if run_pts.len() > 1 {
                    out.put(&ground_l, pl(std::mem::take(&mut run_pts), false, &ground_l));
                }
                run_pts.clear();
            }
        }
    }
    if run_pts.len() > 1 {
        out.put(&ground_l, pl(run_pts, false, &ground_l));
    }
    for t in &traces {
        for line in &t.lines {
            out.put(&t.layer, pl(line.iter().map(|p| [gx(station_at(p[0])), gy(p[1])]).collect(), false, &t.layer));
        }
    }
    for l in &named {
        let t = ctx.text([gx(l.at[0]), gy(l.at[1]) + 0.6 * k], &l.words, 1.5, 0.0, &frame_t, None);
        out.put(&frame_t, [aligned(t, TextHorizontalAlignment::Center, TextVerticalAlignment::Bottom)]);
    }
    for (i, words) in notes.enumerate() {
        let t = ctx.text([x0, y0 - (3.0 + 3.0 * i as f64) * k], &words, 1.8, 0.0, &frame_t, None);
        out.put(&frame_t, [aligned(t, TextHorizontalAlignment::Left, TextVerticalAlignment::Middle)]);
    }
    let t = ctx.text([x0, y1 + 9.0 * k], &title, 3.5, 0.0, &frame_t, None);
    out.put(&frame_t, [aligned(t, TextHorizontalAlignment::Left, TextVerticalAlignment::Middle)]);
    let sub = tr_format!("{} · horizontaal 1:{} · verticaal 1:{} (overhoging {}×) · lengte {:.1} m", "{} · horizontal 1:{} · vertical 1:{} (exaggeration {}×) · length {:.1} m", format!("{} · {}", ground.label(), things.heights_said(&ground)), opt.nlcs.scale, (opt.nlcs.scale / v).round(), super::exaggeration_said(v), len / f);
    let t = ctx.text([x0, y1 + 4.0 * k], &sub.with_decimal_mark(), 1.8, 0.0, &frame_t, None);
    out.put(&frame_t, [aligned(t, TextHorizontalAlignment::Left, TextVerticalAlignment::Middle)]);
    super::api::note("objecten_getekend", from_sources);
    super::api::note("niet_getekend", missing.clone());
    super::api::note("maaiveld_min", zmin);
    super::api::note("maaiveld_max", zmax);
    super::api::note("plaats", serde_json::json!([at[0], at[1]]));
    let summary = format!("{title}: {} m, {} – {} m ({})", format!("{:.1}", len / f).with_decimal_mark(), nap(zmin, 2), nap(zmax, 2), ground.label());
    Ok(PreparedProfile { out, kind: "lengteprofiel", axis: axis_h, place, frame, layers_of_things: traces.into_iter().map(|t| t.layer.name).collect(), name: al.name, title, summary, suffix: sewers.told() + &super::doorsnede::told(from_sources, &missing) + &was.other_ground(&ctx, &ground).unwrap_or_default(), cut_from: (layout, Vec::new()), things: things.fingerprint(), ground: ground.id(), opt })
}

pub fn cross_sections(opt: &super::CivielOptions, handle: Option<Handle>, at: Option<XY>, progress: &dyn Fn(String)) -> Result<String, String> {
    let drawing = super::drawing(&["tin"], &handle.into_iter().collect::<Vec<_>>())?;
    let line = axis(&drawing.doc, handle)?;
    let terrains = Terrains::of(&drawing.doc);
    prepare_cross_sections(opt, &drawing, &terrains, line, at, progress)?.write(&terrains)
}

pub(super) fn prepare_cross_sections(opt: &super::CivielOptions, drawing: &super::Drawing, terrains: &Terrains, (al, axis_h, _): Line, at: Option<XY>, progress: &dyn Fn(String)) -> Result<PreparedProfile, String> {
    let opt = opt.clone();
    let ctx = Ctx::new(&opt)?;
    let at = at.or_else(|| super::graaf::placed("dwarsprofielen", axis_h));
    let was = super::graaf::laid_on("dwarsprofielen", axis_h)?;
    let mut ground = Maaiveld::find_again(&ctx, terrains, &was.or(super::graaf::laid_along(axis_h)?))?;
    let f = ctx.f;
    let (layout, offsets) = section_layout(&opt, f);
    let sections = section_points(&al, &layout, &offsets);
    if sections.len() > 400 {
        return Err(tr_format!("{} dwarsprofielen is te veel: kies een grotere afstand", "{} cross sections is too many: choose a larger spacing", sections.len()));
    }
    let (left, right) = (layout.links, layout.rechts);
    let around = read_around(drawing, layout.area(&al))?;
    progress(tr_format!("{} dwarsprofielen ({}) …", "{} cross sections ({}) …", sections.len(), ground.label()));
    ground.load(sections.iter().flat_map(|(_, points, p)| points.iter().chain([p])).copied());
    let mut views = Vec::new();
    for (i, (s, points, p)) in sections.iter().enumerate() {
        if i % 10 == 0 {
            progress(tr_format!("Dwarsprofiel {}/{}…", "Cross section {}/{}…", i + 1, sections.len()));
        }
        let zs: Vec<(f64, Option<f64>)> = offsets.iter().zip(points).map(|(d, q)| (*d, ground.height(*q, f))).collect();
        let axis_z = ground.height(*p, f);
        views.push(SectionView { s: *s, ground: zs, design: Vec::new(), axis_z, cut: None, fill: None, plan: layout.line(&al, *s) });
    }
    ground.confirm()?;
    if views.iter().all(|v| v.ground.iter().all(|p| p.1.is_none())) {
        return Err(ground.error().unwrap_or_else(|| tr_format!("geen hoogtes langs de as ({})", "no heights along the alignment ({})", ground.label())));
    }
    let mut things = super::doorsnede::cuttables_in(&drawing.doc, f);
    things.extend(super::doorsnede::cuttables_in(&around, f));
    let (mut outlines, cut_labels, cut) = super::doorsnede::section_cuts(&things, &views, left, right, 0.15, f, 5.0 * ctx.k / f);
    let placed = super::doorsnede::Things::read(&ctx, terrains, &around, layout.area(&al), &ground, &views.iter().map(|v| vec![v.plan.0, v.plan.1]).collect::<Vec<_>>(), None)?;
    let mut untraced = Vec::new();
    let mut sewers = super::riool_in_profiel::Traced::default();
    let mut traced = 0;
    let mut texts = Vec::new();
    for ((v, outlines), cut_labels) in views.iter().zip(&mut outlines).zip(cut_labels) {
        let (traces, missing) = placed.trace(&[v.plan.0, v.plan.1], Nearby { any: Strip::both(f), levelled: Strip::both(f), alongside: false });
        traced += traces.len();
        let mut crossed = placed.trace_sewers(&[v.plan.0, v.plan.1], None);
        let crossed_sewers = std::mem::take(&mut crossed.traces);
        sewers.add(crossed);
        let mut labels = cut_labels.crossings;
        for t in traces.into_iter().chain(crossed_sewers) {
            outlines.extend(t.lines.into_iter().map(|line| (t.layer.clone(), line.into_iter().map(|p| (p[0] / f - left, p[1])).collect())));
            labels.extend(t.label.map(|(at, words)| Label { at: [at[0] / f - left, at[1]], words }));
        }
        let vertical = f * opt.section_exaggeration.max(1.0);
        let above = super::doorsnede::stacked(labels, super::doorsnede::LABEL_LETTER_MM * ctx.k / f, 2.6 * ctx.k / vertical, (-left, right)).into_iter().map(|l| (l.at[0], l.at[1] + 0.6 * ctx.k / vertical, l.words, true));
        texts.push(above.chain(cut_labels.survey_points.into_iter().map(|l| (l.at[0], l.at[1], l.words, false))).collect());
        untraced.extend(missing);
    }
    let missing = super::doorsnede::not_drawn(&untraced);
    let layers_of_things = outlines.iter().flatten().map(|(layer, _)| layer.name.clone()).collect();
    SECTION_OUTLINES.with(|o| *o.borrow_mut() = outlines);
    SECTION_TEXTS.with(|o| *o.borrow_mut() = texts);
    let mut out = Out::default();
    let label = ground.label();
    let drawn = draw_section_views(&ctx, &al, &views, left, right, at, &format!("{label} · {}", placed.heights_said(&ground)), "", &mut out);
    SECTION_OUTLINES.with(|o| o.borrow_mut().clear());
    SECTION_TEXTS.with(|o| o.borrow_mut().clear());
    let (rows, at, foot) = drawn?;
    let notes = ctx.layer("AL", "PROFIELBALK", Element::T)?;
    for (i, words) in sewers.note().into_iter().chain(missing.iter().cloned()).enumerate() {
        let t = ctx.text([at[0], foot - (3.0 + 3.0 * i as f64) * ctx.k], &words, 1.8, 0.0, &notes, None);
        out.put(&notes, [aligned(t, TextHorizontalAlignment::Left, TextVerticalAlignment::Middle)]);
    }
    super::api::note("objecten_getekend", traced);
    super::api::note("niet_getekend", missing.clone());
    let title = tr_format!("Dwarsprofielen {}", "Cross sections {}", if al.name.is_empty() { tr("as", "alignment") } else { &al.name });
    super::api::note("dwarsprofielen", views.len());
    super::api::note("plaats", serde_json::json!([at[0], at[1]]));
    super::api::note("gesneden_bgt", cut.surfaces);
    super::api::note("klic_kruisingen", cut.crossings);
    super::api::note("klic_op_aangenomen_diepte", cut.at_an_assumed_depth);
    super::api::note("klic_met_eigen_diepte_in_levering", cut.with_a_depth_in_the_delivery);
    super::api::note("klic_maaiveld_uit_de_buurt", cut.on_ground_nearby);
    super::api::note("klic_zonder_maaiveld", cut.without_ground);
    super::api::note("meetpunten_in_profiel", cut.survey_points);
    let cut = cut.told() + &sewers.told() + &super::doorsnede::told(traced, &missing);
    let summary = tr_format!("{title}: {} profielen in {rows} rij(en) van {} ({label})", "{title}: {} sections in {rows} row(s) of {} ({label})", views.len(), opt.per_row.max(1));
    Ok(PreparedProfile { out, kind: "dwarsprofielen", axis: axis_h, place: at, frame: ctx.layer("AL", "PROFIELBALK", Element::G)?, layers_of_things, name: al.name, title, summary, suffix: cut + &was.other_ground(&ctx, &ground).unwrap_or_default(), cut_from: (layout, things), things: placed.fingerprint(), ground: ground.id(), opt })
}

pub fn clear_area(ctx: &Ctx, al: &Alignment) -> [f64; 4] {
    let b = al.bbox();
    match &ctx.site {
        Some(s) => {
            let r = s.drawing_rect(ctx.f);
            [b[0].min(r[0]), b[1].min(r[1]), b[2].max(r[2]), b[3].max(r[3])]
        }
        None => b,
    }
}

pub struct SectionView {
    pub s: f64,
    pub ground: Vec<(f64, Option<f64>)>,
    pub design: Vec<(f64, f64)>,
    pub axis_z: Option<f64>,
    pub cut: Option<f64>,
    pub fill: Option<f64>,
    pub plan: (XY, XY),
}

pub type Outlines = Vec<Vec<(LayerSpec, Vec<(f64, f64)>)>>;

thread_local! {
    pub static SECTION_OUTLINES: std::cell::RefCell<Outlines> = const { std::cell::RefCell::new(Vec::new()) };
    pub static SECTION_TEXTS: std::cell::RefCell<Vec<Vec<(f64, f64, String, bool)>>> = const { std::cell::RefCell::new(Vec::new()) };
}

#[allow(clippy::too_many_arguments)]
pub fn draw_section_views(ctx: &Ctx, al: &Alignment, views: &[SectionView], left: f64, right: f64, at: Option<XY>, source: &str, what: &str, out: &mut Out) -> Result<(usize, XY, f64), String> {
    let opt = &ctx.opt;
    let (f, k) = (ctx.f, ctx.k);
    let extra = |i: usize| -> Vec<f64> {
        let lines: Vec<f64> = SECTION_OUTLINES.with(|o| o.borrow().get(i).map(|v| v.iter().flat_map(|(_, l)| l.iter().map(|p| p.1)).collect()).unwrap_or_default());
        let texts: Vec<f64> = SECTION_TEXTS.with(|o| o.borrow().get(i).map(|v| v.iter().map(|t| t.1).collect()).unwrap_or_default());
        lines.into_iter().chain(texts).collect()
    };
    let zs_of = |i: usize, v: &SectionView| -> Vec<f64> { v.ground.iter().filter_map(|p| p.1).chain(v.design.iter().map(|p| p.1)).chain(extra(i)).collect() };
    let vex = opt.section_exaggeration.max(1.0);
    let span = views
        .iter()
        .enumerate()
        .filter_map(|(i, v)| {
            let z = zs_of(i, v);
            (!z.is_empty()).then(|| z.iter().cloned().fold(f64::MIN, f64::max) - z.iter().cloned().fold(f64::MAX, f64::min))
        })
        .fold(0.0, f64::max);
    let hstep = nice_step((span / 3.0).max(0.1));
    let rows_h = ((span / hstep).ceil() + 2.0) * hstep;
    let w = (left + right) * f;
    let gh = rows_h * vex * f;
    let band = 7.0 * k;
    let (cell_w, cell_h) = (w + 30.0 * k, gh + band + 22.0 * k);
    let frame = ctx.layer("AL", "PROFIELBALK", Element::G)?;
    let frame_t = ctx.layer("AL", "PROFIELBALK", Element::T)?;
    let ground_l = ctx.layer("GW", "MAAIVELD", Element::G)?;
    let design_l = ctx.layer("GW", "HOOGTE_AFWERKHOOGTE", Element::G)?;
    let axis_l = ctx.layer("AM", "AS", Element::G)?;
    let sec = ctx.layer("AL", "VERWIJZING_DOORSNEDE", Element::G)?;
    let sec_t = ctx.layer("AL", "VERWIJZING_DOORSNEDE", Element::T)?;
    let tag = record(&[("rol", "profiel".into())]);
    let pl = |pts: Vec<XY>, spec: &LayerSpec| crate::emit::polylines(&[(pts, false)], &spec.name, k, Some(&tag));
    let per_row = opt.per_row.max(1);
    let at = at.unwrap_or_else(|| {
        let size = [per_row.min(views.len()) as f64 * cell_w + 20.0 * k, views.len().div_ceil(per_row) as f64 * cell_h + 12.0 * k];
        let spot = crate::bridge::layout_spot("rechts", size, clear_area(ctx, al), 40.0 * k);
        [spot[0], spot[1] - 12.0 * k]
    });
    let stations = al.stationing(f);
    for (i, sct) in views.iter().enumerate() {
        let (col, row) = (i % per_row, i / per_row);
        let ox = at[0] + 20.0 * k + col as f64 * cell_w;
        let oy = at[1] - (row as f64 + 1.0) * cell_h + 10.0 * k;
        let z = zs_of(i, sct);
        let st = stations.shown(sct.s / f);
        let zlo = if z.is_empty() { 0.0 } else { z.iter().cloned().fold(f64::MAX, f64::min) };
        let base = (zlo / hstep).floor() * hstep - hstep;
        let gx = |d: f64| ox + (d + left) * f;
        let gy = |z: f64| oy + band + (z - base) * vex * f;
        let (x0, x1, y0, y1) = (ox, ox + w, oy, oy + band + gh);
        out.put(&frame, pl(vec![[x0, y0], [x1, y0], [x1, y1], [x0, y1], [x0, y0]], &frame));
        out.put(&frame, pl(vec![[x0, y0 + band], [x1, y0 + band]], &frame));
        let mut zz = base;
        while zz <= base + rows_h + 1e-9 {
            let y = gy(zz);
            if zz > base + 1e-9 && zz < base + rows_h - 1e-9 {
                out.put(&frame, pl(vec![[x0, y], [x0 + 1.5 * k, y]], &frame));
                out.put(&frame, pl(vec![[x1 - 1.5 * k, y], [x1, y]], &frame));
                let t = ctx.text([x0 - 1.5 * k, y], &nap(zz, 2), 1.8, 0.0, &frame_t, None);
                out.put(&frame_t, [aligned(t, TextHorizontalAlignment::Right, TextVerticalAlignment::Middle)]);
            }
            zz += hstep;
        }
        let dstep = nice_step((left + right) / 8.0);
        let mut d = -(left / dstep).floor() * dstep;
        while d <= right + 1e-9 {
            out.put(&frame, pl(vec![[gx(d), y0 + band], [gx(d), y0 + band - 1.5 * k]], &frame));
            out.put(&frame_t, [ctx.text([gx(d), y0 + band / 2.0], &format!("{d:.0}"), 1.8, 0.0, &frame_t, None)]);
            d += dstep;
        }
        out.put(&axis_l, pl(vec![[gx(0.0), y0 + band], [gx(0.0), y1]], &axis_l));
        let mut run: Vec<XY> = Vec::new();
        for (d, z) in &sct.ground {
            match z {
                Some(z) => run.push([gx(*d), gy(*z)]),
                None => {
                    if run.len() > 1 {
                        out.put(&ground_l, pl(std::mem::take(&mut run), &ground_l));
                    }
                    run.clear();
                }
            }
        }
        if run.len() > 1 {
            out.put(&ground_l, pl(run, &ground_l));
        }
        if sct.design.len() > 1 {
            out.put(&design_l, pl(sct.design.iter().map(|(d, z)| [gx(*d), gy(*z)]).collect(), &design_l));
        }
        SECTION_OUTLINES.with(|o| {
            for (spec, line) in o.borrow().get(i).into_iter().flatten() {
                out.put(spec, pl(line.iter().map(|(d, z)| [gx(*d), gy(*z)]).collect(), spec));
            }
        });
        SECTION_TEXTS.with(|o| {
            for (d, z, text, above) in o.borrow().get(i).into_iter().flatten() {
                let t = ctx.text([gx(*d), gy(*z)], text, 1.5, 0.0, &frame_t, None);
                let v = if *above { TextVerticalAlignment::Bottom } else { TextVerticalAlignment::Top };
                out.put(&frame_t, [aligned(t, TextHorizontalAlignment::Center, v)]);
            }
        });
        if let Some(zc) = sct.axis_z {
            let t = ctx.text([gx(0.0) + 1.0 * k, gy(zc) + 2.0 * k], &nap(zc, 2), 1.8, 0.0, &frame_t, None);
            out.put(&frame_t, [aligned(t, TextHorizontalAlignment::Left, TextVerticalAlignment::Middle)]);
        }
        let t = ctx.text([(x0 + x1) / 2.0, y1 + 4.0 * k], &tr_format!("Dwarsprofiel {st}", "Cross section {st}"), 2.5, 0.0, &frame_t, None);
        out.put(&frame_t, [t]);
        if let (Some(c), Some(fl)) = (sct.cut, sct.fill) {
            let t = ctx.text([x0 + 2.0 * k, y1 - 3.0 * k], &tr_format!("afgraven {} m² · ophogen {} m²", "cut {} m² · fill {} m²", format!("{c:.2}").with_decimal_mark(), format!("{fl:.2}").with_decimal_mark()), 1.8, 0.0, &frame_t, None);
            out.put(&frame_t, [aligned(t, TextHorizontalAlignment::Left, TextVerticalAlignment::Middle)]);
        }
        let d = record(&[("dwarsprofiel", st.clone()), ("as", al.name.clone())]);
        out.put(&sec, crate::emit::polylines(&[(vec![sct.plan.0, sct.plan.1], false)], &sec.name, k, Some(&d)));
        let (a, b) = sct.plan;
        let ang = (b[1] - a[1]).atan2(b[0] - a[0]);
        let t = ctx.text([a[0] - ang.cos() * 2.0 * k, a[1] - ang.sin() * 2.0 * k], &st, 1.8, crate::emit::readable(ang), &sec_t, None);
        out.put(&sec_t, [aligned(t, TextHorizontalAlignment::Right, TextVerticalAlignment::Middle)]);
    }
    let rows = views.len().div_ceil(per_row);
    let title = tr_format!("Dwarsprofielen {}{what}", "Cross sections {}{what}", if al.name.is_empty() { tr("as", "alignment") } else { &al.name });
    let t = ctx.text([at[0], at[1] + 6.0 * k], &title, 3.5, 0.0, &frame_t, None);
    out.put(&frame_t, [aligned(t, TextHorizontalAlignment::Left, TextVerticalAlignment::Middle)]);
    let sub = tr_format!(
        "{source} · {left} m links, {right} m rechts · om de {} m · horizontaal 1:{} · verticaal 1:{} (overhoging {}×)",
        "{source} · {left} m left, {right} m right · every {} m · horizontal 1:{} · vertical 1:{} (exaggeration {}×)",
        opt.section_every,
        opt.nlcs.scale,
        (opt.nlcs.scale / vex).round(),
        super::exaggeration_said(vex),
    );
    let t = ctx.text([at[0], at[1] + 2.0 * k], &sub.with_decimal_mark(), 1.8, 0.0, &frame_t, None);
    out.put(&frame_t, [aligned(t, TextHorizontalAlignment::Left, TextVerticalAlignment::Middle)]);
    Ok((rows, at, at[1] - rows as f64 * cell_h + 10.0 * k))
}

pub fn offsets(opt: &super::CivielOptions, handle: Option<Handle>) -> Result<String, String> {
    let opt = opt.clone();
    let ctx = Ctx::new(&opt)?;
    let doc = super::document(&[], &handle.into_iter().collect::<Vec<_>>())?;
    let (al, h, _) = axis(&doc, handle)?;
    if opt.offsets.is_empty() {
        return Err(tr("geen afstanden ingesteld (Instellingen → As verschuiven)", "no distances set (Settings → Offset alignment)").into());
    }
    let spec = ctx.layer("AM", "STRING_HULP", Element::G)?;
    let spec_t = ctx.layer("AM", "STRING_HULP", Element::T)?;
    let mut runs: Vec<(String, Out)> = Vec::new();
    let mut made = Vec::new();
    for d in &opt.offsets {
        let mut out = Out::default();
        let Some(lw) = al.offset_polyline(d * ctx.f) else { continue };
        let side = if *d < 0.0 { tr("links", "left") } else { tr("rechts", "right") };
        let label = format!("{} m {side}", format!("{:.2}", d.abs()).with_decimal_mark());
        let data = record(&[("as", al.name.clone()), ("verschuiving_m", format!("{d:.3}"))]);
        out.put(&spec, [styled(EntityType::LwPolyline(lw), &spec, ctx.k, Some(&data))]);
        let (p, dir) = al.at(0.0);
        let at = [p[0] + dir.sin() * d * ctx.f - dir.cos() * 2.0 * ctx.k, p[1] - dir.cos() * d * ctx.f - dir.sin() * 2.0 * ctx.k];
        let t = ctx.text(at, &label, 1.8, crate::emit::readable(dir), &spec_t, None);
        out.put(&spec_t, [aligned(t, TextHorizontalAlignment::Right, TextVerticalAlignment::Middle)]);
        made.push(label);
        runs.push((super::rerun::key("verschuiving", &format!("{} {d:.3}", super::api::handle_text(h))), out));
    }
    if runs.is_empty() {
        return Err(tr("de verschuivingen vallen binnen de kleinste boogstraal", "the offsets fall inside the smallest curve radius").into());
    }
    let handles = super::rerun::replace_each(tr("As verschuiven", "Offset alignment"), runs)?;
    let n = handles.len();
    super::api::note("lijnen", handles.iter().take(made.len()).map(|h| super::api::handle_text(*h)).collect::<Vec<_>>());
    Ok(tr_format!("{}: {} verschoven lijn(en) ({}) — {n} elementen op {}.", "{}: {} offset line(s) ({}) — {n} elements on {}.", if al.name.is_empty() { tr("As", "Alignment") } else { &al.name }, made.len(), made.join(", "), spec.name))
}

pub fn station_offset_text(al: &Alignment, p: XY, f: f64) -> String {
    let (s, off) = al.station_offset(p);
    let side = if off.abs() < 0.005 * f { tr("op de as", "on the alignment").to_string() } else { format!("{} m {}", format!("{:.2}", off.abs() / f).with_decimal_mark(), if off < 0.0 { tr("links", "left") } else { tr("rechts", "right") }) };
    format!("{} {} · {side}", if al.name.is_empty() { tr("As", "Alignment") } else { &al.name }, al.stationing(f).shown(s / f))
}

#[derive(Clone, Debug, PartialEq)]
pub struct Pvi {
    pub s: f64,
    pub z: f64,
    pub l: f64,
}

pub fn fit_curves(points: &[(f64, f64)], wanted: f64) -> Vec<Pvi> {
    let n = points.len();
    points
        .iter()
        .enumerate()
        .map(|(i, (s, z))| {
            let l = if i == 0 || i + 1 == n { 0.0 } else { wanted.min(s - points[i - 1].0).min(points[i + 1].0 - s).max(0.0) };
            Pvi { s: *s, z: *z, l }
        })
        .collect()
}

const CURVES_MEET: f64 = 0.01;
const AS_SUPPLIED: &str = "oi.landxml.v1.profile";
const ONE_CURVE_LENGTH: &str = "boog_m";
pub const DESIGN_POINTS: &str = "pvi";
pub const POINTS_WITH_LENGTHS: &str = "oi.profile.v1.points";

pub(super) fn curves_overlap(pvis: &[Pvi]) -> Option<(&Pvi, &Pvi)> {
    pvis.windows(2).map(|w| (&w[0], &w[1])).find(|(a, b)| (a.l + b.l) / 2.0 > b.s - a.s + CURVES_MEET)
}

fn single_length(pvis: &[Pvi]) -> Option<f64> {
    let longest = pvis.iter().map(|p| p.l).fold(0.0, f64::max);
    let points: Vec<(f64, f64)> = pvis.iter().map(|p| (p.s, p.z)).collect();
    same_design(&fit_curves(&points, longest), pvis).then_some(longest)
}

pub(crate) fn heights_of_design(line: &EntityType) -> super::heights::HeightReference {
    let reference = super::heights::HeightReference::from_object(line);
    if reference.known() { reference } else { super::heights::HeightReference::as_ground() }
}

const NEARLY_LEVEL_M: f64 = 0.05;

fn changed_by_hand(line: &EntityType, pvis: &[Pvi], unit: f64, section_exaggeration: Option<f64>) -> bool {
    const SLACK_M: f64 = 0.005;
    const LEVEL_M: f64 = 1e-5;
    let EntityType::LwPolyline(drawn) = line else { return true };
    let Some(first) = drawn.vertices.first().map(|v| v.location) else { return true };
    let along = |x: f64| pvis[0].s + (x - first.x) / unit;
    let steepest = drawn.vertices.iter().map(|v| ((v.location.y - first.y) / unit, design_z(pvis, along(v.location.x)) - pvis[0].z)).max_by(|a, b| a.1.abs().total_cmp(&b.1.abs()));
    let (own_exaggeration, height) = steepest.filter(|(_, dz)| dz.abs() > LEVEL_M).map_or((1.0, 0.0), |(dy, dz)| (dy / dz, dz.abs()));
    let from_its_first_point = Graph { x_nul: first.x - pvis[0].s * unit, y_basis: first.y, basis: pvis[0].z, v: own_exaggeration, f: unit, start: 0.0 };
    let exaggeration = section_exaggeration.unwrap_or(if height > NEARLY_LEVEL_M { own_exaggeration } else { 1.0 }).max(1.0);
    own_exaggeration <= 0.0 || strays(line, pvis, &from_its_first_point, SLACK_M, SLACK_M * exaggeration)
}

const STORED_TO_M: f64 = 1e-3;

fn strays(line: &EntityType, pvis: &[Pvi], place: &Graph, slack_along: f64, slack_on_paper: f64) -> bool {
    let EntityType::LwPolyline(line) = line else { return true };
    let (Some(first), Some(last), Some(end)) = (line.vertices.first(), line.vertices.last(), pvis.last()) else { return true };
    let along = |x: f64| (x - place.x_nul) / place.f;
    let goes_back = line.vertices.windows(2).any(|pair| pair[1].location.x < pair[0].location.x - slack_along * place.f);
    let bent = line.vertices.iter().any(|v| v.bulge.abs() > 1e-9);
    let other_ends = [(first, pvis[0].s), (last, end.s)].iter().any(|(v, s)| (along(v.location.x) - s).abs() > slack_along);
    if goes_back || bent || other_ends {
        return true;
    }
    let drawn_at = |s: f64| line.vertices.windows(2).map(|pair| [pair[0].location, pair[1].location]).find(|[_, b]| along(b.x) >= s).map(|[a, b]| {
        let (from, to) = (along(a.x), along(b.x));
        let share = if to > from { ((s - from) / (to - from)).clamp(0.0, 1.0) } else { 1.0 };
        (s, a.y + (b.y - a.y) * share)
    });
    let vertices = line.vertices.iter().map(|v| (along(v.location.x), v.location.y));
    let bends = pvis.iter().flat_map(|p| [p.s - p.l / 2.0, p.s + p.l / 2.0]).filter_map(drawn_at);
    vertices.chain(bends).any(|(s, y)| (y - place.to(s, design_z(pvis, s))[1]).abs() > slack_on_paper * place.f)
}

fn kept_as_changed_by_hand(line: &EntityType, pvis: &[Pvi], section: Option<&Graph>) -> String {
    let handle = super::api::handle_text(line.common().handle);
    let axis = super::data_value(line, "as_handle").map(|h| format!(" AS={h}")).unwrap_or_default();
    let is_read_right = section.is_some_and(|section| section.still_reads(line, pvis)) && lies_in_its_long_section(line);
    let take_over = match (is_read_right, section.is_some()) {
        (true, _) => format!("CIV_DESIGN_PROFILE{axis} LIJN={handle} BOOG=0"),
        (false, true) => format!("CIV_DESIGN_PROFILE{axis} PVI=…"),
        (false, false) => tr_format!("CIV_LONG_PROFILE{axis} en daarna CIV_DESIGN_PROFILE{axis} PVI=…", "CIV_LONG_PROFILE{axis} and then CIV_DESIGN_PROFILE{axis} PVI=…"),
    };
    tr_format!(
        "de lijn van het ontwerpprofiel ({handle}) is met de hand veranderd en is gebleven zoals hij is. Berekeningen gebruiken nog de hoogten van voor die verandering; met {take_over} neem je de verandering over",
        "the line of the design profile ({handle}) was changed by hand and was left as it is. Calculations still use the heights from before that change; {take_over} takes the change over"
    )
}

pub(super) fn same_design(a: &[Pvi], b: &[Pvi]) -> bool {
    const MILLIMETRE: f64 = 1e-3;
    let alike = |(a, b): (&Pvi, &Pvi)| [a.s - b.s, a.z - b.z, a.l - b.l].iter().all(|off| off.abs() < MILLIMETRE);
    a.len() == b.len() && a.iter().zip(b).all(alike)
}

fn written_out(v: f64) -> String {
    let in_millimetres = (v * 1e3 - (v * 1e3).round()).abs() < 1e-4;
    if in_millimetres { format!("{v:.3}") } else { format!("{v:.6}") }
}

pub(super) fn points_written(pvis: &[Pvi]) -> String {
    pvis.iter().map(|p| format!("{}:{}", written_out(p.s), written_out(p.z))).collect::<Vec<_>>().join(";")
}

fn supplied_records(pvis: &[Pvi]) -> Vec<(&'static str, String)> {
    let mut records = match single_length(pvis) {
        Some(length) => with_one_length(points_written(pvis), written_out(length)),
        None => vec![(POINTS_WITH_LENGTHS, pvis.iter().map(|p| [p.s, p.z, p.l].map(written_out).join(":")).collect::<Vec<_>>().join(";"))],
    };
    let print = design_print(records.iter().map(|(key, value)| (*key, value.as_str())));
    records.push((AS_SUPPLIED, print));
    records
}

fn with_one_length(points: String, length: String) -> Vec<(&'static str, String)> {
    vec![(DESIGN_POINTS, crate::object_data::pieces::complete(DESIGN_POINTS, points)), (ONE_CURVE_LENGTH, length)]
}

fn design_print<'a>(fields: impl Iterator<Item = (&'a str, &'a str)>) -> String {
    let of_the_design = fields.filter(|(key, _)| [DESIGN_POINTS, ONE_CURVE_LENGTH, POINTS_WITH_LENGTHS].contains(key));
    format!("{:016x}", crate::identity::hash(&of_the_design.map(|(key, value)| format!("{key}={value}")).collect::<Vec<_>>().join("\n")))
}

fn as_supplied(e: &EntityType) -> bool {
    crate::object_data::value(e, AS_SUPPLIED).is_some_and(|print| print == design_print(crate::object_data::fields(e)))
}

pub(super) fn moved_since_drawn<'a>(frame: &EntityType, parts: impl Iterator<Item = &'a EntityType>) -> Result<XY, XY> {
    const NOT: XY = [0.0, 0.0];
    let (EntityType::LwPolyline(outline), Some(x_nul), Some(y_basis), Some(f), Some(length)) = (frame, data_f64(frame, "x_nul"), data_f64(frame, "y_basis"), data_f64(frame, "eenheid"), data_f64(frame, "lengte_m")) else { return Ok(NOT) };
    let [left, bottom, right, top] = bounds(outline.vertices.iter().map(|v| [v.location.x, v.location.y]));
    let near = |a: f64, b: f64| (a - b).abs() < 1e-3 * f;
    let start = right - length * f;
    let rows_as_high_as_the_margin_is_wide = start - left;
    let rows = data_f64(frame, "plaats_y").map_or(rows_as_high_as_the_margin_is_wide, |y| y_basis - y);
    let moved = [start - x_nul, bottom + rows - y_basis].map(|by| if near(by, 0.0) { 0.0 } else { by });
    let stands_at_the_start = |e: &EntityType| match e {
        EntityType::LwPolyline(l) if l.vertices.len() == 2 => {
            let [x0, y0, x1, y1] = bounds(l.vertices.iter().map(|v| [v.location.x, v.location.y]));
            near(x0, start) && near(x1, start) && near(y0, bottom) && near(y1, top)
        }
        _ => false,
    };
    let mut parts = parts.peekable();
    if moved == NOT || parts.peek().is_none() || parts.any(stands_at_the_start) { Ok(moved) } else { Err([start, bottom]) }
}

fn section_moved(frame: &EntityType) -> Result<XY, String> {
    let drawn: Vec<EntityType> = match super::data_value(frame, "as_handle").and_then(|h| super::api::parse_handle(&h).ok()).map(|axis| super::graaf::made("lengteprofiel", axis)) {
        Some(made) if made.contains(&frame.common().handle) => crate::bridge::entities(&made)?.into_iter().flatten().collect(),
        _ => Vec::new(),
    };
    moved_since_drawn(frame, drawn.iter()).map_err(|place| {
        let [x, y] = crate::bridge::from_drawing(place);
        let axis = super::data_value(frame, "as_handle").map(|h| format!(" AS={h}")).unwrap_or_default();
        tr_format!(
            "het kader van het lengteprofiel van {} is verplaatst, maar de lijnen erin niet. Teken het lengteprofiel eerst opnieuw: CIV_LONG_PROFILE{axis} PLAATS={x:.3},{y:.3} (de plaats van het kader)",
            "the frame of the long section of {} was moved, but the lines in it were not. First draw the long section again: CIV_LONG_PROFILE{axis} PLAATS={x:.3},{y:.3} (the place of the frame)",
            super::data_value(frame, "as").unwrap_or_default()
        )
    })
}

pub(super) fn section_of<'a>(doc: &'a CadDocument, axis: Handle, name: &str) -> Option<&'a EntityType> {
    let drawn = super::graaf::made("lengteprofiel", axis);
    let frames: Vec<&EntityType> = doc.model_space_entities().filter(|e| super::data_value(e, "lengteprofiel").is_some() && made_for(e, axis, name)).collect();
    frames.iter().rev().find(|frame| drawn.contains(&frame.common().handle)).or(frames.last()).copied()
}

pub(super) fn long_section(e: &EntityType) -> Option<[f64; 4]> {
    match e {
        EntityType::LwPolyline(l) if super::data_value(e, "lengteprofiel").is_some() => Some(bounds(l.vertices.iter().map(|v| [v.location.x, v.location.y]))),
        _ => None,
    }
}

pub(super) fn lies_in(points: &[XY], [left, bottom, right, top]: [f64; 4]) -> bool {
    const EDGE: f64 = 1e-6;
    points.iter().all(|p| p[0] >= left - EDGE && p[0] <= right + EDGE && p[1] >= bottom - EDGE && p[1] <= top + EDGE)
}

fn lies_in_its_long_section(line: &EntityType) -> bool {
    let EntityType::LwPolyline(drawn) = line else { return false };
    let points: Vec<XY> = drawn.vertices.iter().map(|v| [v.location.x, v.location.y]).collect();
    let axis = super::data_value(line, "as_handle").and_then(|h| super::api::parse_handle(&h).ok());
    let name = super::data_value(line, "as").unwrap_or_default();
    let (Some(axis), Ok(doc)) = (axis, super::document_without_selection(&["lengteprofiel"], &[])) else { return false };
    let fits = doc.model_space_entities().any(|frame| made_for(frame, axis, &name) && long_section(frame).is_some_and(|frame| lies_in(&points, frame)));
    fits
}

pub(super) fn design_of(e: &EntityType) -> Result<Vec<Pvi>, String> {
    use crate::object_data::pieces::{cut_by_an_older_version, pieces_left_of};
    let numbers = |text: &str, of_a_point: usize| text.split(':').map(|number| number.parse().ok()).collect::<Option<Vec<f64>>>().filter(|numbers| numbers.len() == of_a_point);
    let points = super::data_value(e, DESIGN_POINTS);
    let with_lengths = super::data_value(e, POINTS_WITH_LENGTHS);
    let pieces = pieces_left_of(e, DESIGN_POINTS) + pieces_left_of(e, POINTS_WITH_LENGTHS);
    let unusable = |why: String| {
        let line = super::api::handle_text(e.common().handle);
        let axis = super::data_value(e, "as_handle").map(|h| format!(" AS={h}")).unwrap_or_default();
        let from_the_line = if lies_in_its_long_section(e) {
            tr_format!(
                ", of neem de lijn over zoals hij in zijn lengteprofiel getekend is: CIV_DESIGN_PROFILE{axis} LIJN={line} BOOG=0 (dat geeft hoogten die van de lijn zijn afgelezen, niet de ingevoerde punten)",
                ", or take over the line as it is drawn in its long section: CIV_DESIGN_PROFILE{axis} LIJN={line} BOOG=0 (that gives heights read off the line, not the points that were typed)"
            )
        } else {
            String::new()
        };
        Err(tr_format!(
            "het ontwerpprofiel van {} ({line}) is niet gebruikt: {why}. Maak het opnieuw met alle punten: CIV_DESIGN_PROFILE{axis} PVI=…{from_the_line}",
            "the design profile of {} ({line}) was not used: {why}. Make it again with all points: CIV_DESIGN_PROFILE{axis} PVI=…{from_the_line}",
            super::data_value(e, "as").unwrap_or_default()
        ))
    };
    let sets = [&points, &with_lengths].into_iter().flatten().count();
    if sets == 2 || sets == 1 && pieces > 0 {
        return unusable(tr("het draagt twee verschillende reeksen punten", "it carries two different sets of points").into());
    }
    if pieces > 0 {
        return unusable(tr("een deel van zijn punten ontbreekt", "some of its points are missing").into());
    }
    if let Some(cut) = points.as_deref().filter(|text| cut_by_an_older_version(DESIGN_POINTS, text)) {
        let in_millimetres = |number: &str| number.rsplit_once('.').is_some_and(|(_, decimals)| decimals.len() == 3);
        let whole_point = |text: &str| numbers(text, 2).filter(|_| text.split(':').all(in_millimetres)).map(|point| (point[0], point[1]));
        let whole = cut.split(';').filter_map(whole_point).count();
        return unusable(match cut.split(';').next_back().and_then(whole_point) {
            Some((s, z)) => {
                let [s, z] = [s, z].map(|metres| format!("{metres:.3}").with_decimal_mark());
                tr_format!(
                    "een oudere versie bewaarde hooguit 255 tekens van zijn punten; {whole} staan er nog in, het laatste {s} m na het begin van de as op hoogte {z}, en of daarna nog punten ontbreken is niet te zien",
                    "an older version kept at most 255 characters of its points; {whole} are still there, the last one {s} m after the start of the alignment at height {z}, and whether more points are missing after it cannot be seen"
                )
            }
            None => tr_format!(
                "een oudere versie bewaarde niet al zijn punten; {whole} staan er nog in, de rest is weg",
                "an older version did not keep all its points; {whole} are still there, the rest is gone"
            ),
        });
    }
    let of_a_point = if with_lengths.is_some() { 3 } else { 2 };
    let list = with_lengths.as_ref().or(points.as_ref());
    let Some(read) = list.iter().flat_map(|list| list.split(';')).filter(|text| !text.is_empty()).map(|text| numbers(text, of_a_point)).collect::<Option<Vec<_>>>() else {
        return unusable(tr("niet al zijn punten zijn te lezen", "not all its points can be read").into());
    };
    let pvis = if with_lengths.is_some() {
        read.iter().map(|point| Pvi { s: point[0], z: point[1], l: point[2] }).collect()
    } else {
        fit_curves(&read.iter().map(|point| (point[0], point[1])).collect::<Vec<_>>(), data_f64(e, ONE_CURVE_LENGTH).unwrap_or(0.0))
    };
    if pvis.len() < 2 {
        return Err(tr("het ontwerpprofiel mist zijn PVI's (objectgegevens 'pvi')", "the design profile lacks its PVIs (object data 'pvi')").into());
    }
    Ok(pvis)
}

pub(super) fn unusable_designs<'a>(lines: impl IntoIterator<Item = &'a EntityType>) -> String {
    let why: std::collections::BTreeSet<String> = lines.into_iter().filter(|e| super::data_value(e, "ontwerpprofiel").is_some()).filter_map(|e| design_of(e).err()).collect();
    why.into_iter().map(|why| tr_format!(
        " Let op: {why}. Teken daarna opnieuw wat ervan gemaakt is (corridor, labels, bladen).",
        " Note: {why}. After that, draw again what was made from it (corridor, labels, sheets)."
    )).collect()
}

pub(crate) fn design_line<'a>(doc: &'a CadDocument, axis: Handle, axis_name: &str) -> Option<&'a EntityType> {
    doc.model_space_entities().filter(|e| super::data_value(e, "ontwerpprofiel").is_some() && made_for(e, axis, axis_name)).last()
}

fn grade(a: &Pvi, b: &Pvi) -> f64 {
    (b.z - a.z) / (b.s - a.s).max(1e-9)
}

pub fn design_z(pvis: &[Pvi], s: f64) -> f64 {
    for j in 1..pvis.len().saturating_sub(1) {
        let p = &pvis[j];
        if p.l > 0.0 && (s - p.s).abs() <= p.l / 2.0 {
            let (g1, g2) = (grade(&pvis[j - 1], p), grade(p, &pvis[j + 1]));
            let x = s - (p.s - p.l / 2.0);
            return p.z - g1 * p.l / 2.0 + g1 * x + (g2 - g1) / (2.0 * p.l) * x * x;
        }
    }
    let i = pvis.windows(2).position(|w| s <= w[1].s).unwrap_or(pvis.len().saturating_sub(2));
    let (a, b) = (&pvis[i], &pvis[i + 1]);
    a.z + grade(a, b) * (s - a.s)
}

fn data_f64(e: &EntityType, key: &str) -> Option<f64> {
    super::data_value(e, key).and_then(|v| v.parse().ok())
}

struct CutDesign {
    points: Vec<(f64, f64)>,
    start: Option<f64>,
    end: Option<f64>,
}

impl CutDesign {
    fn to_the_alignment(points: &[(f64, f64)], length: f64) -> CutDesign {
        let height_between = |a: (f64, f64), b: (f64, f64), s: f64| a.1 + (b.1 - a.1) * (s - a.0) / (b.0 - a.0);
        let pairs = || points.windows(2).map(|pair| (pair[0], pair[1]));
        let start = pairs().find(|(a, b)| a.0 < 0.0 && b.0 >= 0.0).map(|(a, b)| height_between(a, b, 0.0));
        let end = pairs().find(|(a, b)| a.0 <= length && b.0 > length).map(|(a, b)| height_between(a, b, length));
        let within = points.iter().copied().filter(|(s, _)| (0.0..=length).contains(s));
        let mut points: Vec<(f64, f64)> = start.map(|z| (0.0, z)).into_iter().chain(within).chain(end.map(|z| (length, z))).collect();
        points.dedup_by(at_one_station);
        CutDesign { points, start, end }
    }

    fn is_cut(&self) -> bool {
        self.start.is_some() || self.end.is_some()
    }

    fn told(&self, stations: &Stationing, length: f64) -> String {
        let height = |z: f64| format!("{z:.3}").with_decimal_mark();
        let start = self.start.map(|z| tr_format!("het begin van de as (station {}, hoogte {} m)", "the start of the alignment (station {}, height {} m)", stations.shown(0.0), height(z)));
        let end = self.end.map(|z| tr_format!("het einde van de as (station {}, hoogte {} m)", "the end of the alignment (station {}, height {} m)", stations.shown(length), height(z)));
        let places = start.into_iter().chain(end).collect::<Vec<_>>().join(tr(" en ", " and "));
        if places.is_empty() { places } else { tr_format!(" Het ontwerp is afgesneden op {places}.", " The design was cut off at {places}.") }
    }
}

fn at_one_station(a: &mut (f64, f64), b: &mut (f64, f64)) -> bool {
    (a.0 - b.0).abs() < STORED_TO_M
}

pub fn design_profile(opt: &super::CivielOptions, drawn_line: Option<Handle>, axis_h: Option<Handle>, pvi: Option<Vec<(Typed, f64)>>) -> Result<String, String> {
    if drawn_line.is_some() && pvi.is_some() {
        return Err(tr("geef LIJN= of PVI= voor de ontwerplijn, niet beide", "give LIJN= or PVI= for the design line, not both").into());
    }
    let opt = opt.clone();
    let ctx = Ctx::new(&opt)?;
    let doc = super::document(&["lengteprofiel", "ontwerpprofiel"], &axis_h.into_iter().chain(drawn_line).collect::<Vec<_>>())?;
    let frames: Vec<(&EntityType, [f64; 4])> = doc
        .model_space_entities()
        .filter_map(|e| Some((e, long_section(e)?)))
        .collect();
    let mut from = None;
    let mut alignment_length = None;
    let (frame, drawn): (&EntityType, Result<Vec<(Typed, f64)>, Vec<XY>>) = match pvi {
        Some(list) => {
            let (al, h, _) = axis(&doc, axis_h)?;
            let frame = section_of(&doc, h, &al.name)
                .ok_or_else(|| tr_format!("maak eerst een lengteprofiel van {} (CIV_LONG_PROFILE)", "make a long section of {} first (CIV_LONG_PROFILE)", if al.name.is_empty() { tr("deze as", "this alignment") } else { &al.name }))?;
            alignment_length = Some(al.length());
            (frame, Ok(list))
        }
        None => {
            let sel: HashSet<Handle> = match drawn_line {
                Some(h) => [h].into_iter().collect(),
                None => crate::bridge::selection()?.into_iter().collect(),
            };
            let (line, pts) = doc
                .model_space_entities()
                .filter(|e| sel.contains(&e.common().handle))
                .find_map(|e| {
                    let pts: Vec<XY> = match e {
                        EntityType::LwPolyline(l) if l.vertices.len() >= 2 && super::data_value(e, "lengteprofiel").is_none() => l.vertices.iter().map(|v| [v.location.x, v.location.y]).collect(),
                        EntityType::Line(l) => vec![[l.start.x, l.start.y], [l.end.x, l.end.y]],
                        _ => return None,
                    };
                    Some((super::api::handle_text(e.common().handle), pts))
                })
                .ok_or(tr("selecteer de ontwerplijn: een polylijn getekend in een lengteprofiel (of geef PVI=station:hoogte;…)", "select the design line: a polyline drawn in a long section (or give PVI=station:level;…)"))?;
            let containing: Vec<_> = frames.iter()
                .filter(|(_, frame)| lies_in(&pts, *frame))
                .map(|(frame, _)| *frame)
                .collect();
            if containing.is_empty() {
                return Err(tr("de lijn ligt niet in een lengteprofiel van Open Infra (Profielen → Lengteprofiel)", "the line is outside an Open Infra long section (Alignment and profile → Long section)").into());
            }
            let choices = || containing.iter().map(|frame| {
                let name = super::data_value(frame, "as").unwrap_or_default();
                let axis = super::data_value(frame, "as_handle").map(|h| format!(" AS={h}")).unwrap_or_default();
                format!("{name}: CIV_DESIGN_PROFILE{axis} LIJN={line} BOOG={}", opt.vertical_curve)
            }).collect::<Vec<_>>().join(" | ");
            let frame = if let Some(h) = axis_h {
                let (al, h, _) = axis(&doc, Some(h))?;
                let own = section_of(&doc, h, &al.name).map(|own| own.common().handle);
                containing.iter().copied().find(|frame| Some(frame.common().handle) == own).or_else(|| containing.iter().rev().copied().find(|frame| made_for(frame, h, &al.name))).ok_or_else(|| tr_format!(
                    "lijn {line} ligt niet in het lengteprofiel van {} (AS={}). Voor de as waar de lijn wel ligt: {}",
                    "line {line} is outside the long section of {} (AS={}). For the alignment containing the line, use {}",
                    al.name, super::api::handle_text(h), choices()
                ))?
            } else if containing.len() == 1 {
                containing[0]
            } else {
                return Err(tr_format!("lijn {line} ligt in meer lengteprofielen. Kies de as met AS=: {}", "line {line} lies in several long sections. Choose the alignment with AS=: {}", choices()));
            };
            from = doc.get_entity(super::api::parse_handle(&line)?);
            (frame, Err(pts))
        }
    };
    let place = Graph::of(frame)?;
    if let Some(line) = from.zip(drawn.as_ref().err()).filter(|(line, points)| is_out_of_place(line, points, frame, &place)).map(|(line, _)| line) {
        return Err(tr_format!(
            "ontwerplijn {} en dit lengteprofiel passen niet bij elkaar, dus haar stations en hoogten zijn er niet uit af te lezen. Geef de punten met PVI=, of teken een nieuwe lijn in het lengteprofiel en kies die",
            "design line {} and this long section do not fit together, so its stations and levels cannot be read. Give the points with PVI=, or draw a new line in the long section and choose that one",
            super::api::handle_text(line.common().handle)
        ));
    }
    let length = data_f64(frame, "lengte_m").ok_or_else(|| lacks("lengte_m"))?;
    let stations = Stationing::of_section(&doc, frame, place.f, place.start);
    let became_longer = alignment_length.is_some_and(|now| now / place.f > length + 0.01);
    let onto_an_end_nearby = |s: f64| if (-STORED_TO_M..=length + STORED_TO_M).contains(&s) { s.clamp(0.0, length) } else { s };
    let typed = drawn.is_ok();
    let mut pts: Vec<(f64, f64)> = match drawn {
        Ok(typed) => typed.into_iter().map(|(at, z)| {
            let s = stations.distance(at)?;
            if (stations.has_equations() || became_longer) && s > length + 0.01 {
                return Err(tr_format!(
                    "station {} ligt voorbij het lengteprofiel, dat tot {} loopt: de as is langer geworden nadat het is getekend. Maak eerst het lengteprofiel opnieuw (CIV_LONG_PROFILE)",
                    "station {} is past the long section, which runs to {}: the alignment became longer after it was drawn. Make the long section again first (CIV_LONG_PROFILE)",
                    stations.shown(s),
                    stations.shown(length)
                ));
            }
            Ok((onto_an_end_nearby(s), z))
        }).collect::<Result<_, String>>()?,
        Err(drawn) => drawn.iter().map(|[x, y]| (onto_an_end_nearby((x - place.x_nul) / place.f), place.basis + (y - place.y_basis) / (place.v * place.f))).collect(),
    };
    pts.sort_by(|a, b| a.0.total_cmp(&b.0));
    pts.dedup_by(at_one_station);
    let cut = CutDesign::to_the_alignment(&pts, length);
    if cut.points.len() < 2 {
        return Err(tr("de ontwerplijn heeft minstens twee punten op verschillende stations nodig", "the design line needs at least two points at different stations").into());
    }
    let pvis = fit_curves(&cut.points, opt.vertical_curve.max(0.0));
    if typed && cut.is_cut() {
        let as_given = fit_curves(&pts, opt.vertical_curve.max(0.0));
        if cut.points.iter().any(|(s, _)| (design_z(&as_given, *s) - design_z(&pvis, *s)).abs() > STORED_TO_M) {
            return Err(tr_format!(
                "een deel van het ontwerp ligt buiten de as, die van station {} tot {} loopt. Afsnijden zou daar een verticale boog veranderen, en dus de hoogten. Geef punten binnen de as, of BOOG=0",
                "part of the design lies outside the alignment, which runs from station {} to {}. Cutting it off there would change a vertical curve, and so the heights. Give points within the alignment, or BOOG=0",
                stations.shown(0.0),
                stations.shown(length)
            ));
        }
    }
    let of = ProfiledAxis { name: super::data_value(frame, "as").unwrap_or_default(), handle: super::data_value(frame, "as_handle") };
    let as_name = &of.name;
    let points = pvis.iter().map(|p| format!("{:.3}:{:.3}", p.s, p.z)).collect::<Vec<_>>().join(";");
    let records = with_one_length(points, format!("{}", opt.vertical_curve));
    let n = draw_design(&ctx, &doc, (&place, &stations), &of, &pvis, records, None)?.len();
    super::api::note("pvi", pvis.iter().map(|p| stations.beside(serde_json::json!({"station": stations.raw(p.s), "hoogte": p.z, "boog_m": p.l}), &[("station", p.s)])).collect::<Vec<_>>());
    super::api::note("hellingen_pct", pvis.windows(2).map(|w| grade(&w[0], &w[1]) * 100.0).collect::<Vec<_>>());
    let grades: Vec<String> = pvis.windows(2).map(|w| format!("{:+.2} %", grade(&w[0], &w[1]) * 100.0).with_decimal_mark()).collect();
    Ok(tr_format!("Ontwerpprofiel {as_name}: {} PVI's, hellingen {} — {n} elementen.{}", "Design profile {as_name}: {} PVIs, grades {} — {n} elements.{}", pvis.len(), grades.join(" / "), cut.told(&stations, length)))
}

fn is_out_of_place(line: &EntityType, drawn: &[XY], frame: &EntityType, place: &Graph) -> bool {
    let of_the_section = ["as_handle", "as"].iter().any(|key| super::data_value(line, key).is_some_and(|own| super::data_value(frame, key) == Some(own)));
    let section_moved = Graph::as_drawn(frame).is_ok_and(|was| [was.x_nul, was.y_basis] != [place.x_nul, place.y_basis]);
    if super::data_value(line, "ontwerpprofiel").is_none() || !of_the_section || !section_moved {
        return false;
    }
    let stored = super::data_value(line, DESIGN_POINTS).or_else(|| super::data_value(line, POINTS_WITH_LENGTHS)).unwrap_or_default();
    let point = |text: &str| {
        let mut numbers = text.split(':').map(|number| number.parse::<f64>().ok());
        Some(place.to(numbers.next()??, numbers.next()??))
    };
    let in_place = |end: Option<&XY>, belongs: Option<&str>| end.zip(belongs.and_then(point)).is_some_and(|(end, belongs)| {
        (end[0] - belongs[0]).abs() <= STORED_TO_M * place.f && (end[1] - belongs[1]).abs() <= STORED_TO_M * place.v * place.f
    });
    !in_place(drawn.first(), stored.split(';').next()) && !in_place(drawn.last(), stored.split(';').next_back())
}

fn lacks(key: &str) -> String {
    tr_format!("het lengteprofiel mist '{key}'", "the long section lacks '{key}'")
}

#[derive(Clone, Copy)]
pub(super) struct Graph {
    x_nul: f64,
    y_basis: f64,
    basis: f64,
    v: f64,
    f: f64,
    start: f64,
}

impl Graph {
    pub(super) fn of(frame: &EntityType) -> Result<Graph, String> {
        let drawn = Graph::as_drawn(frame)?;
        let moved = section_moved(frame)?;
        Ok(Graph { x_nul: drawn.x_nul + moved[0], y_basis: drawn.y_basis + moved[1], ..drawn })
    }

    fn as_drawn(frame: &EntityType) -> Result<Graph, String> {
        let get = |k: &str| data_f64(frame, k).ok_or_else(|| lacks(k));
        Ok(Graph { x_nul: get("x_nul")?, y_basis: get("y_basis")?, basis: get("basis")?, v: get("overhoging")?, f: get("eenheid")?, start: get("beginstation")? })
    }

    fn below(ctx: &Ctx, clear: [f64; 4], al: &Alignment, pvis: &[Pvi]) -> Graph {
        let (f, k, v) = (ctx.f, ctx.k, ctx.opt.exaggeration.max(1.0));
        let (low, high) = pvis.iter().fold((f64::MAX, f64::MIN), |(low, high), p| (low.min(p.z), high.max(p.z)));
        let (first, last) = (pvis[0].s, pvis[pvis.len() - 1].s);
        let size = [(last - first) * f + 10.0 * k, (high - low) * v * f + 50.0 * k];
        let spot = crate::bridge::layout_spot("onder", size, clear, 30.0 * k);
        Graph { x_nul: spot[0] - first * f, y_basis: spot[1] + 10.0 * k, basis: low, v, f, start: al.start }
    }

    pub(super) fn to(&self, s: f64, z: f64) -> XY {
        [self.x_nul + s * self.f, self.y_basis + (z - self.basis) * self.v * self.f]
    }

    fn holds(&self, line: &EntityType, pvis: &[Pvi]) -> bool {
        let EntityType::LwPolyline(line) = line else { return false };
        let Some(first) = line.vertices.first() else { return false };
        let at = self.to(pvis[0].s, pvis[0].z);
        (first.location.x - at[0]).hypot(first.location.y - at[1]) < 1e-3 * self.f
    }

    fn holds_all_of(&self, line: &EntityType, pvis: &[Pvi]) -> bool {
        !strays(line, pvis, self, STORED_TO_M, STORED_TO_M * self.v)
    }

    fn draws_this_shape(&self, line: &EntityType, pvis: &[Pvi]) -> bool {
        let EntityType::LwPolyline(drawn) = line else { return false };
        let Some(first) = drawn.vertices.first().map(|v| v.location) else { return false };
        let shows_its_exaggeration = pvis.iter().any(|p| (p.z - pvis[0].z).abs() > NEARLY_LEVEL_M);
        let shifted = Graph { x_nul: first.x - pvis[0].s * self.f, y_basis: first.y, basis: pvis[0].z, ..*self };
        shows_its_exaggeration && shifted.holds_all_of(line, pvis)
    }

    fn still_reads(&self, line: &EntityType, pvis: &[Pvi]) -> bool {
        let EntityType::LwPolyline(line) = line else { return false };
        let drawn: Vec<XY> = line.vertices.iter().map(|v| [v.location.x, v.location.y]).collect();
        let stands_at = |end: Option<&XY>, s: f64| end.is_some_and(|end| (end[0] - self.to(s, self.basis)[0]).abs() <= STORED_TO_M * self.f);
        let on_the_design = |at: &&XY| (at[1] - self.to(0.0, design_z(pvis, (at[0] - self.x_nul) / self.f))[1]).abs() <= STORED_TO_M * self.v * self.f;
        let an_end_in_place = [(drawn.first(), pvis.first()), (drawn.last(), pvis.last())].into_iter().any(|(end, pvi)| pvi.is_some_and(|pvi| stands_at(end, pvi.s)) && end.as_ref().is_some_and(on_the_design));
        an_end_in_place && drawn.iter().filter(on_the_design).nth(1).is_some()
    }
}

struct ProfiledAxis {
    name: String,
    handle: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum SuppliedDesign {
    Drawn(usize),
    Revised(usize),
    AlreadyHere,
    OwnKept,
    ChangedByHandKept(String),
}

pub(super) fn supply_design(ctx: &Ctx, doc: &CadDocument, axis: Handle, (al, was): (&Alignment, &Alignment), clear: [f64; 4], pvis: &[Pvi], (file, heights): (&str, &super::heights::HeightReference)) -> Result<SuppliedDesign, String> {
    let here = match design_line(doc, axis, &al.name).map(|line| (line, design_of(line))) {
        Some((_, Err(why))) => return Err(tr_format!("{why}, of wis het en lees het bestand opnieuw in", "{why}, or erase it and import the file again")),
        Some((line, Ok(there))) => Some((line, there)),
        None => None,
    };
    let frame = section_of(&doc, axis, &al.name);
    if let Some((line, there)) = &here {
        let came_from_a_file = as_supplied(line);
        if came_from_a_file && changed_by_hand(line, there, ctx.f, frame.and_then(exaggeration_of)) {
            return Ok(SuppliedDesign::ChangedByHandKept(kept_as_changed_by_hand(line, there, frame.and_then(|frame| Graph::of(frame).ok()).as_ref())));
        }
        let heights_alike = !heights.known() || super::heights::HeightReference::from_object(line) == *heights;
        let written_alike = (was.start - al.start).abs() < 1e-3 && super::stationing::same_equations(was, al) && super::data_value(line, "as").as_deref() == Some(al.name.as_str());
        if same_design(there, pvis) && (!came_from_a_file || written_alike && heights_alike) {
            return Ok(SuppliedDesign::AlreadyHere);
        }
        if !came_from_a_file {
            return Ok(SuppliedDesign::OwnKept);
        }
    }
    let place = match (frame, &here) {
        (Some(frame), _) => Graph { start: al.start, ..Graph::of(frame)? },
        (None, Some((EntityType::LwPolyline(line), there))) if !line.vertices.is_empty() => {
            let at = line.vertices[0].location;
            Graph { x_nul: at.x - there[0].s * ctx.f, y_basis: at.y, basis: there[0].z, v: ctx.opt.exaggeration.max(1.0), f: ctx.f, start: al.start }
        }
        _ => Graph::below(ctx, clear, al, pvis),
    };
    let title = frame.is_none().then(|| tr_format!("Ontwerpprofiel {} uit {file}", "Design profile {} from {file}", al.name));
    let of = ProfiledAxis { name: al.name.clone(), handle: Some(super::api::handle_text(axis)) };
    let mut records: Vec<(&str, String)> = supplied_records(pvis).into_iter().chain([("bron", file.to_owned())]).collect();
    heights.write(&mut records);
    let n = draw_design(ctx, doc, (&place, &al.stationing(ctx.f)), &of, pvis, records, title.as_deref())?.len();
    Ok(if here.is_some() { SuppliedDesign::Revised(n) } else { SuppliedDesign::Drawn(n) })
}

enum DesignStands<'a> {
    InItsSection,
    Outside { line: &'a EntityType, pvis: Vec<Pvi>, place: Graph, moved_itself: Option<String> },
    Unusable(String),
}

fn exaggeration_of(frame: &EntityType) -> Option<f64> {
    data_f64(frame, "overhoging")
}

fn design_was_edited(doc: &CadDocument, axis: Handle, name: &str) -> bool {
    let Some((line, pvis)) = design_line(doc, axis, name).and_then(|line| Some((line, design_of(line).ok()?))) else { return false };
    let frame = section_of(doc, axis, name);
    let unit = frame.and_then(|frame| data_f64(frame, "eenheid")).unwrap_or_else(|| crate::bridge::target().map_or(1.0, |t| t.unit_factor));
    changed_by_hand(line, &pvis, unit, frame.and_then(exaggeration_of))
}

fn design_stands<'a>(doc: &'a CadDocument, axis: Handle, name: &str, edited: bool) -> Result<DesignStands<'a>, String> {
    let Some(line) = design_line(doc, axis, name) else { return Ok(DesignStands::InItsSection) };
    let pvis = match design_of(line) {
        Ok(pvis) => pvis,
        Err(why) => return Ok(DesignStands::Unusable(why)),
    };
    let Some(frame) = section_of(doc, axis, name) else { return Ok(DesignStands::InItsSection) };
    let place = Graph::of(frame)?;
    Ok(if place.holds(line, &pvis) {
        DesignStands::InItsSection
    } else if edited {
        DesignStands::Unusable(kept_as_changed_by_hand(line, &pvis, Some(&place)))
    } else {
        let left_behind = Graph::as_drawn(frame).is_ok_and(|was| was.holds_all_of(line, &pvis));
        let moved_itself = (!left_behind).then(|| how_to_go_on_with((line, &pvis), name, frame, &place));
        DesignStands::Outside { line, pvis, place, moved_itself }
    })
}

fn how_to_go_on_with((line, pvis): (&EntityType, &[Pvi]), name: &str, frame: &EntityType, place: &Graph) -> String {
    let handle = super::api::handle_text(line.common().handle);
    let axis = super::data_value(line, "as_handle").map(|h| format!(" AS={h}")).unwrap_or_default();
    let points: Vec<XY> = match line {
        EntityType::LwPolyline(drawn) => drawn.vertices.iter().map(|v| [v.location.x, v.location.y]).collect(),
        _ => Vec::new(),
    };
    let take_over = if place.draws_this_shape(line, pvis) && lies_in_its_long_section(line) && !is_out_of_place(line, &points, frame, place) {
        tr_format!("CIV_DESIGN_PROFILE{axis} LIJN={handle} BOOG=0 (neemt de punten over van de lijn zoals hij nu staat)", "CIV_DESIGN_PROFILE{axis} LIJN={handle} BOOG=0 (takes the points from the line as it stands now)")
    } else {
        tr_format!("CIV_DESIGN_PROFILE{axis} PVI=… (tekent hem op de punten die je opgeeft)", "CIV_DESIGN_PROFILE{axis} PVI=… (draws it at the points you give)")
    };
    tr_format!(
        "de ontwerplijn van {name} ({handle}) staat niet waar zijn opgeslagen punten in het lengteprofiel liggen, en is gebleven waar hij staat. Kies: CIV_LONG_PROFILE{axis} (tekent hem op zijn opgeslagen punten) of {take_over}",
        "the design line of {name} ({handle}) does not stand where its stored points lie in the long section, and was left where it is. Choose: CIV_LONG_PROFILE{axis} (draws it at its stored points) or {take_over}"
    )
}

pub(super) enum SectionStands {
    Whole { design_edited: bool },
    BesideItsDesign,
    Broken(String),
}

pub(super) fn section_stands(doc: &CadDocument, axis: Handle, name: &str) -> SectionStands {
    if let Some(why) = section_of(doc, axis, name).and_then(|frame| section_moved(frame).err()) {
        return SectionStands::Broken(why);
    }
    let design_edited = design_was_edited(doc, axis, name);
    match design_stands(doc, axis, name, design_edited) {
        Ok(DesignStands::InItsSection) => SectionStands::Whole { design_edited },
        Ok(DesignStands::Outside { moved_itself: None, .. }) => SectionStands::BesideItsDesign,
        Ok(DesignStands::Outside { moved_itself: Some(why), .. } | DesignStands::Unusable(why)) | Err(why) => SectionStands::Broken(why),
    }
}

pub(super) fn bring_design_into_section(opt: &super::CivielOptions, al: &Alignment, axis: Handle, edited: bool) -> Result<String, String> {
    let doc = super::document(&["lengteprofiel", "ontwerpprofiel"], &[axis])?;
    let (line, pvis, place) = match design_stands(&doc, axis, &al.name, edited)? {
        DesignStands::InItsSection => return Ok(String::new()),
        DesignStands::Unusable(why) => return Ok(tr_format!(" Zonder ontwerpprofiel: {why}.", " Without the design profile: {why}.")),
        DesignStands::Outside { line, pvis, place, .. } => (line, pvis, place),
    };
    let of = ProfiledAxis { name: al.name.clone(), handle: Some(super::api::handle_text(axis)) };
    let carried = super::grading::data_pairs(line);
    let records = carried.iter().filter(|(key, _)| !["ontwerpprofiel", "as", "as_handle"].contains(&key.as_str())).map(|(key, value)| (key.as_str(), value.clone())).collect();
    draw_design(&Ctx::new(opt)?, &doc, (&place, &al.stationing(place.f)), &of, &pvis, records, None)?;
    Ok(tr(" Het ontwerpprofiel is erin getekend.", " The design profile was drawn in it.").into())
}

fn draw_design(ctx: &Ctx, doc: &CadDocument, (place, stations): (&Graph, &Stationing), of: &ProfiledAxis, pvis: &[Pvi], records: Vec<(&str, String)>, title: Option<&str>) -> Result<Vec<Handle>, String> {
    let (as_name, as_handle) = (&of.name, &of.handle);
    let (k, v) = (ctx.k, place.v);
    let spec = ctx.layer("AM", "AS", Element::G)?;
    let spec_t = ctx.layer("AM", "AS", Element::T)?;
    let to = |s: f64, z: f64| place.to(s, z);
    let (s0, s1) = (pvis[0].s, pvis[pvis.len() - 1].s);
    let mut ss: Vec<f64> = Vec::new();
    let step = (ctx.opt.step.max(0.1)).min((s1 - s0) / 4.0).max(0.01);
    let mut s = s0;
    while s < s1 {
        ss.push(s);
        s += step;
    }
    ss.push(s1);
    for p in pvis {
        ss.extend([p.s - p.l / 2.0, p.s + p.l / 2.0]);
    }
    ss.retain(|s| *s >= s0 && *s <= s1);
    ss.sort_by(f64::total_cmp);
    ss.dedup_by(|a, b| (*a - *b).abs() < 1e-6);
    let curve: Vec<XY> = ss.iter().map(|s| to(*s, design_z(pvis, *s))).collect();
    let mut pairs = vec![("ontwerpprofiel", format!("Ontwerpprofiel {as_name}")), ("as", as_name.clone())];
    pairs.extend(as_handle.clone().map(|h| ("as_handle", h)));
    pairs.extend(records);
    let data = super::whole_record(&pairs).map_err(|_| {
        tr_format!("{} PVI's passen niet in één ontwerpprofiel; verdeel ze over meer assen", "{} PVIs do not fit in one design profile; divide them over more alignments", pvis.len())
    })?;
    let tag = record(&[("rol", "profiel".into())]);
    let mut out = Out::default();
    out.put(&spec, crate::emit::polylines(&[(curve, false)], &spec.name, k, Some(&data)));
    for w in pvis.windows(2) {
        let g = grade(&w[0], &w[1]);
        let (a, b) = (w[0].s + w[0].l / 2.0, w[1].s - w[1].l / 2.0);
        let mid = (a + b) / 2.0;
        let ang = (g * v).atan();
        let p = to(mid, design_z(pvis, mid));
        let at = [p[0] - ang.sin() * 2.5 * k, p[1] + ang.cos() * 2.5 * k];
        let label = format!("{:+.2} %", g * 100.0).with_decimal_mark();
        out.put(&spec_t, [ctx.text(at, &label, 1.8, ang, &spec_t, Some(&tag))]);
    }
    for (j, p) in pvis.iter().enumerate() {
        let at = to(p.s, p.z);
        out.put(&spec, crate::emit::polylines(&[(vec![at, [at[0], at[1] + 6.0 * k]], false)], &spec.name, k, Some(&tag)));
        let mut label = format!("{} {}", stations.shown(p.s), nap(p.z, 2));
        if p.l > 0.0 {
            let (g1, g2) = (grade(&pvis[j - 1], p), grade(p, &pvis[j + 1]));
            let dg = (g2 - g1).abs();
            let kind = if g2 < g1 { tr("topboog", "crest curve") } else { tr("voetboog", "sag curve") };
            if dg > 1e-9 {
                label.push_str(&format!(" · {kind} L {:.0} R {:.0}", p.l, p.l / dg));
            }
        }
        let t = ctx.text([at[0] - 1.0 * k, at[1] + 7.0 * k], &label, 1.8, FRAC_PI_2, &spec_t, Some(&tag));
        out.put(&spec_t, [aligned(t, TextHorizontalAlignment::Left, TextVerticalAlignment::Middle)]);
    }
    if let Some(title) = title {
        let [x, y] = place.to(pvis[0].s, place.basis);
        let t = ctx.text([x, y - 6.0 * k], title, 2.5, 0.0, &spec_t, Some(&tag));
        out.put(&spec_t, [aligned(t, TextHorizontalAlignment::Left, TextVerticalAlignment::Middle)]);
    }
    let key = as_handle.clone().unwrap_or_else(|| as_name.clone());
    let run = super::rerun::key("ontwerpprofiel", &key);
    let axis = as_handle.as_deref().and_then(|h| super::api::parse_handle(h).ok());
    let ours = |e: &EntityType| super::data_value(e, "ontwerpprofiel").is_some() && axis.map_or(super::data_value(e, "as").as_deref() == Some(as_name.as_str()), |h| made_for(e, h, &as_name));
    let earlier = |mut earlier: Vec<Handle>| {
        if earlier.is_empty() && as_handle.is_some() {
            let by_name = super::rerun::drawn(&super::rerun::key("ontwerpprofiel", &as_name));
            let named: Vec<EntityType> = crate::bridge::entities(&by_name).unwrap_or_default().into_iter().flatten().filter(|e| super::data_value(e, "ontwerpprofiel").is_some()).collect();
            if !named.is_empty() && named.iter().all(ours) {
                earlier = by_name;
            }
        }
        if earlier.is_empty() {
            earlier = doc.model_space_entities().filter(|e| ours(e)).map(|e| e.common().handle).collect();
        }
        Ok(earlier)
    };
    let replaced: Vec<Handle> = doc.model_space_entities().filter(|e| ours(e)).map(|e| e.common().handle).collect();
    crate::bridge::with_import_undo("Ontwerpprofiel", || {
        let (handles, _, _) = super::rerun::replace("Ontwerpprofiel", Some(&run), earlier, || {
            let handles = out.write_handles(tr("Ontwerpprofiel", "Design profile"))?;
            if let Some(h) = handles.first() {
                crate::bridge::index_add("ontwerpprofiel", &key, &[*h], true);
            }
            Ok(handles)
        })?;
        if let Some(h) = handles.first() {
            super::api::note("ontwerpprofiel", super::api::handle_text(*h));
            super::labels::follow(&ctx.opt, &replaced, *h)?;
        }
        Ok(handles)
    })
}

pub fn sections_extent(al: &Alignment, opt: &super::CivielOptions, f: f64) -> (f64, f64) {
    let k = opt.nlcs.scale / 1000.0 * f;
    let n = al.stations(opt.section_every.max(1.0) * f, true).len();
    let per_row = opt.per_row.max(1);
    let w = (opt.left + opt.right) * f + 30.0 * k;
    (per_row.min(n) as f64 * w, n.div_ceil(per_row) as f64 * (10.0 * opt.section_exaggeration * f + 30.0 * k))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: XY, b: XY) -> bool {
        (a[0] - b[0]).abs() < 1e-9 && (a[1] - b[1]).abs() < 1e-9
    }

    fn stored(pvis: &[Pvi]) -> EntityType {
        let mut line = EntityType::LwPolyline(ocs_plugin_api::host::codec::LwPolyline::new());
        line.common_mut().extended_data.add_record(record(&supplied_records(pvis)));
        crate::object_data::pieces::split_texts(&mut line);
        line
    }

    #[test]
    fn a_design_profile_keeps_every_point_and_its_curve_length() {
        let design = |n: u32, length: fn(u32) -> f64| -> Vec<Pvi> {
            (0..n).map(|i| Pvi { s: f64::from(i) * 100.0 + 0.678, z: f64::from(i % 7) * 1.234 - 4.0, l: if i == 0 || i + 1 == n { 0.0 } else { length(i) } }).collect()
        };
        for (n, length, in_old_versions) in [(4, (|_| 30.0) as fn(u32) -> f64, true), (4, |i| 20.0 * f64::from(i), false), (121, |_| 30.0, false), (121, |i| f64::from(10 + i % 3), false)] {
            let pvis = design(n, length);
            let mut line = stored(&pvis);
            assert_eq!(super::super::data_value(&line, DESIGN_POINTS).is_some(), in_old_versions);
            crate::object_data::pieces::join_texts(&mut line);
            assert!(same_design(&design_of(&line).unwrap(), &pvis));
            assert!(as_supplied(&line));
        }
    }

    #[test]
    fn an_alignment_is_not_revised_when_more_than_one_in_the_file_could_be_it() {
        for id in [None, Some("A")] {
            let mut line = LwPolyline::new();
            line.add_point_with_bulge(Vector2::new(0.0, 40.0), 0.0);
            line.add_point_with_bulge(Vector2::new(100.0, 40.0), 0.0);
            let mut line = EntityType::LwPolyline(line);
            line.common_mut().layer = "B-WE-AM-AS-G".into();
            let id_of_it = id.map(|id| (super::super::uitwisseling::SOURCE_ID, id.to_string()));
            line.common_mut().extended_data.add_record(record(&[("as", "BX".to_string())].into_iter().chain(id_of_it).collect::<Vec<_>>()));
            let mut doc = CadDocument::new();
            doc.add_entity(line).unwrap();
            let revised = |supplied: &[(&str, Option<&str>)]| axes_supplied(&doc, supplied, crate::nlcs::Status::B).unwrap().iter().filter(|one| matches!(one, Supplied::Again(..))).count();
            assert_eq!(revised(&[("BX", id)]), 1);
            assert_eq!(revised(&[("BX", id), ("BX", id)]), 0);
        }
    }

    #[test]
    fn an_alignment_is_not_revised_when_more_than_one_in_the_drawing_could_be_it() {
        let lines: Vec<EntityType> = [40.0, 240.0].iter().zip(1_u64..).map(|(north, handle)| {
            let mut line = LwPolyline::new();
            line.add_point_with_bulge(Vector2::new(0.0, *north), 0.0);
            line.add_point_with_bulge(Vector2::new(100.0, *north), 0.0);
            let mut line = EntityType::LwPolyline(line);
            line.common_mut().handle = Handle::from(handle);
            line.common_mut().extended_data.add_record(record(&[("as", "BX".to_string()), (super::super::uitwisseling::SOURCE_ID, "A".to_string())]));
            line
        }).collect();
        let [first, second] = [1_u64, 2].map(Handle::from);
        let revised = |drawn_here: &[Handle]| which_are_supplied(&lines, drawn_here, &[("BX", Some("A"))]);
        assert!(revised(&[first, second]).is_err());
        assert!(matches!(revised(&[second]).unwrap().as_slice(), [Supplied::Again(h, _)] if *h == second));
    }

    #[test]
    fn a_design_profile_that_lost_points_is_not_used() {
        let pvis: Vec<Pvi> = (0..60).map(|i| Pvi { s: f64::from(i) * 10.0, z: 10.0, l: f64::from(i % 2) }).collect();
        let mut line = stored(&pvis);
        let mut record = line.common().extended_data.get_record(crate::bridge::XDATA_APP).unwrap().clone();
        record.values.remove(0);
        line.common_mut().extended_data.upsert_record(record);
        crate::object_data::pieces::join_texts(&mut line);
        assert!(design_of(&line).is_err());
    }

    #[test]
    fn bulges_become_arcs() {
        let s = Seg::from_bulge([0.0, 0.0], [2.0, 0.0], 1.0);
        assert!((s.length() - PI).abs() < 1e-9);
        assert!(close(s.at(PI / 2.0).0, [1.0, -1.0]));
        assert!(close(s.at(PI).0, [2.0, 0.0]));
        assert!((s.vertices(0.0, 1e-3)[0].1 - 1.0).abs() < 1e-9);
        let s = Seg::from_bulge([0.0, 0.0], [2.0, 0.0], -1.0);
        assert!(close(s.at(PI / 2.0).0, [1.0, 1.0]));
    }

    #[test]
    fn an_axis_with_a_curve() {
        let b = (PI / 8.0).tan();
        let mut lw = LwPolyline::new();
        lw.add_point_with_bulge(Vector2::new(0.0, 0.0), 0.0);
        lw.add_point_with_bulge(Vector2::new(100.0, 0.0), b);
        lw.add_point_with_bulge(Vector2::new(150.0, 50.0), 0.0);
        lw.add_point_with_bulge(Vector2::new(150.0, 150.0), 0.0);
        let al = Alignment::from_entity(&EntityType::LwPolyline(lw)).unwrap();
        let len = 200.0 + 25.0 * PI;
        assert!((al.length() - len).abs() < 1e-9);
        let codes: Vec<&str> = al.marks().iter().map(|m| m.code).collect();
        assert_eq!(codes, ["BA", "BB", "EB", "EA"]);
        let (p, dir) = al.at(100.0 + 12.5 * PI);
        assert!(close(p, [100.0 + 50.0 * (PI / 4.0).sin(), 50.0 - 50.0 * (PI / 4.0).cos()]));
        assert!((dir - PI / 4.0).abs() < 1e-9);
        let st = al.stations(50.0, true);
        assert_eq!(st[..4], [0.0, 50.0, 100.0, 150.0]);
        assert!(st.contains(&(100.0 + 25.0 * PI)));
        assert_eq!(*st.last().unwrap(), len);
        let back = al.to_polyline();
        assert!((back.vertices[1].bulge - b).abs() < 1e-9);
    }

    #[test]
    fn offsets_and_stations_of_points() {
        let b = (PI / 8.0).tan();
        let mut lw = LwPolyline::new();
        lw.add_point_with_bulge(Vector2::new(0.0, 0.0), 0.0);
        lw.add_point_with_bulge(Vector2::new(100.0, 0.0), b);
        lw.add_point_with_bulge(Vector2::new(150.0, 50.0), 0.0);
        lw.add_point_with_bulge(Vector2::new(150.0, 150.0), 0.0);
        let al = Alignment::from_entity(&EntityType::LwPolyline(lw)).unwrap();
        let right = Alignment::from_entity(&EntityType::LwPolyline(al.offset_polyline(3.0).unwrap())).unwrap();
        assert!((right.length() - (200.0 + 26.5 * PI)).abs() < 1e-6);
        let left = Alignment::from_entity(&EntityType::LwPolyline(al.offset_polyline(-3.0).unwrap())).unwrap();
        assert!((left.length() - (200.0 + 23.5 * PI)).abs() < 1e-6);
        let (s, off) = al.station_offset([50.0, 2.0]);
        assert!((s - 50.0).abs() < 1e-9 && (off + 2.0).abs() < 1e-9);
        let (p, dir) = al.at(100.0 + 12.5 * PI);
        let q = [p[0] + dir.sin() * 4.0, p[1] - dir.cos() * 4.0];
        let (s, off) = al.station_offset(q);
        assert!((s - (100.0 + 12.5 * PI)).abs() < 1e-6 && (off - 4.0).abs() < 1e-9);
        let mut lw = LwPolyline::new();
        for (x, y) in [(0.0, 0.0), (10.0, 0.0), (10.0, 10.0)] {
            lw.add_point_with_bulge(Vector2::new(x, y), 0.0);
        }
        let al = Alignment::from_entity(&EntityType::LwPolyline(lw)).unwrap();
        let o = al.offset_polyline(1.0).unwrap();
        let pts: Vec<XY> = o.vertices.iter().map(|v| [v.location.x, v.location.y]).collect();
        assert_eq!(pts, vec![[0.0, -1.0], [11.0, -1.0], [11.0, 10.0]]);
    }

    #[test]
    fn a_design_profile_with_a_crest() {
        let pvis = fit_curves(&[(0.0, 0.0), (100.0, 2.0), (200.0, 1.0)], 50.0);
        assert_eq!(pvis[1].l, 50.0);
        assert!((design_z(&pvis, 50.0) - 1.0).abs() < 1e-9);
        assert!((design_z(&pvis, 150.0) - 1.5).abs() < 1e-9);
        assert!((design_z(&pvis, 75.0) - 1.5).abs() < 1e-9);
        assert!((design_z(&pvis, 125.0) - 1.75).abs() < 1e-9);
        assert!((design_z(&pvis, 100.0) - (2.0 - 0.03 * 50.0 / 8.0)).abs() < 1e-9);
        let short = fit_curves(&[(0.0, 0.0), (20.0, 1.0), (200.0, 0.0)], 50.0);
        assert_eq!(short[1].l, 20.0);
    }

    #[test]
    fn an_axis_by_layout() {
        let al = Alignment::from_pis(&[[0.0, 0.0], [100.0, 0.0], [100.0, 100.0]], &[50.0]).unwrap();
        assert_eq!(al.segs.len(), 3);
        assert!((al.length() - (50.0 + 25.0 * PI + 50.0)).abs() < 1e-9);
        match &al.segs[1] {
            Seg::Arc { c, r, sweep, .. } => {
                assert!(close(*c, [50.0, 50.0]) && (*r - 50.0).abs() < 1e-9 && (sweep - PI / 2.0).abs() < 1e-9);
            }
            s => panic!("{s:?}"),
        }
        assert!(close(al.at(al.length()).0, [100.0, 100.0]));
        let codes: Vec<&str> = al.marks().iter().map(|m| m.code).collect();
        assert_eq!(codes, ["BA", "BB", "EB", "EA"]);
        let right = Alignment::from_pis(&[[0.0, 0.0], [100.0, 0.0], [100.0, -100.0]], &[30.0]).unwrap();
        assert!(matches!(right.segs[1], Seg::Arc { sweep, .. } if sweep < 0.0));
        assert!(Alignment::from_pis(&[[0.0, 0.0], [100.0, 0.0], [100.0, 100.0]], &[200.0]).is_err());
        assert_eq!(Alignment::from_pis(&[[0.0, 0.0], [10.0, 0.0], [10.0, 10.0]], &[0.0]).unwrap().marks()[1].code, "HP");
    }

    #[test]
    fn corners_between_straights() {
        let mut lw = LwPolyline::new();
        for (x, y) in [(0.0, 0.0), (10.0, 0.0), (10.0, 10.0), (20.0, 10.0)] {
            lw.add_point_with_bulge(Vector2::new(x, y), 0.0);
        }
        let al = Alignment::from_entity(&EntityType::LwPolyline(lw)).unwrap();
        let codes: Vec<&str> = al.marks().iter().map(|m| m.code).collect();
        assert_eq!(codes, ["BA", "HP", "HP", "EA"]);
    }

    fn series(a: f64, len: f64) -> XY {
        let l = len / a;
        let (mut x, mut y, mut fact) = (0.0, 0.0, 1.0_f64);
        for n in 0..12 {
            let n = n as f64;
            let f2n = fact;
            let f2n1 = fact * (2.0 * n + 1.0);
            let sign = if (n as i64) % 2 == 0 { 1.0 } else { -1.0 };
            x += sign * l.powf(4.0 * n) / ((4.0 * n + 1.0) * f2n * 2f64.powf(2.0 * n));
            y += sign * l.powf(4.0 * n + 2.0) / ((4.0 * n + 3.0) * f2n1 * 2f64.powf(2.0 * n + 1.0));
            fact = f2n1 * (2.0 * n + 2.0);
        }
        [a * l * x, a * l * y]
    }

    #[test]
    fn clothoid_against_tables() {
        let g = Seg::Spiral { a: [0.0, 0.0], dir: 0.0, len: 50.0, k0: 0.0, k1: 50.0 / 10_000.0 };
        let (p, dir) = g.at(50.0);
        assert!((p[0] - 49.921_93).abs() < 1e-5 && (p[1] - 2.081_01).abs() < 1e-5, "{p:?}");
        assert!((dir - 0.125).abs() < 1e-12, "τ = L / 2R");
        assert!((g.spiral_a().unwrap() - 100.0).abs() < 1e-9);
        let e = clothoid_local(0.0, 1.0 / 10_000.0, 100.0);
        assert!((e[0] - 97.528_77).abs() < 1e-4 && (e[1] - 16.371_40).abs() < 1e-4, "{e:?}");
        for (a, len) in [(30.0, 25.0), (60.0, 40.0), (100.0, 50.0), (250.0, 120.0), (400.0, 300.0), (800.0, 200.0), (1200.0, 1000.0)] {
            let e = clothoid_local(0.0, 1.0 / (a * a), len);
            let w = series(a, len);
            assert!((e[0] - w[0]).abs() < 1e-6 && (e[1] - w[1]).abs() < 1e-6, "A {a} L {len}: {e:?} vs {w:?}");
        }
    }

    #[test]
    fn clothoid_between_two_curvatures() {
        let (k0, k1, len) = (-1.0 / 300.0, -1.0 / 120.0, 80.0);
        let g = Seg::Spiral { a: [1000.0, 2000.0], dir: 0.7, len, k0, k1 };
        let n = 200_000;
        let h = len / n as f64;
        let mut p = [1000.0, 2000.0];
        for i in 0..n {
            let t = (i as f64 + 0.5) * h;
            let th = 0.7 + k0 * t + (k1 - k0) * t * t / (2.0 * len);
            p = [p[0] + h * th.cos(), p[1] + h * th.sin()];
        }
        let (q, dir) = g.at(len);
        assert!((p[0] - q[0]).abs() < 1e-6 && (p[1] - q[1]).abs() < 1e-6, "{p:?} {q:?}");
        assert!((dir - (0.7 + (k0 + k1) / 2.0 * len)).abs() < 1e-12);
        assert!((g.curvature(40.0) - (k0 + k1) / 2.0).abs() < 1e-15);
        let back = Seg::spiral_between([1000.0, 2000.0], q, len, k0, k1).unwrap();
        assert!(close(back.at(33.0).0, g.at(33.0).0));
        assert!(Seg::spiral_between([1000.0, 2000.0], [q[0] + 0.5, q[1]], len, k0, k1).is_none());
    }

    fn layout() -> Alignment {
        let pi2 = [300.0 + 300.0 * (PI / 3.0).cos(), 300.0 * (PI / 3.0).sin()];
        Alignment::from_layout(&[[0.0, 0.0], [300.0, 0.0], pi2], &[200.0], &[Transition::Length(60.0)]).unwrap()
    }

    #[test]
    fn clothoid_arc_clothoid_by_layout() {
        let al = layout();
        let codes: Vec<&str> = al.marks().iter().map(|m| m.code).collect();
        assert_eq!(codes, ["BA", "BO", "BC", "EC", "EO", "EA"]);
        for w in al.segs.windows(2) {
            let ((p0, d0), (p1, d1)) = (w[0].at(w[0].length()), w[1].at(0.0));
            assert!((p0[0] - p1[0]).hypot(p0[1] - p1[1]) < 1e-9);
            assert!((d0 - d1).abs() < 1e-12);
            assert!((w[0].curvature(w[0].length()) - w[1].curvature(0.0)).abs() < 1e-12);
        }
        let (end, dir) = al.at(al.length());
        let pi2 = [300.0 + 300.0 * (PI / 3.0).cos(), 300.0 * (PI / 3.0).sin()];
        assert!((end[0] - pi2[0]).hypot(end[1] - pi2[1]) < 1e-9);
        assert!((dir - PI / 3.0).abs() < 1e-12);
        match &al.segs[2] {
            Seg::Arc { r, sweep, .. } => assert!((r - 200.0).abs() < 1e-12 && (sweep - (PI / 3.0 - 0.3)).abs() < 1e-12),
            s => panic!("{s:?}"),
        }
        let ts = al.segs[0].length();
        let (st_pt, _) = al.segs[4].at(0.0);
        assert!(((st_pt[0] - 300.0).hypot(st_pt[1]) - (300.0 - ts)).abs() < 1e-9);
        let by_a = Alignment::from_layout(&[[0.0, 0.0], [300.0, 0.0], pi2], &[200.0], &[Transition::Parameter((200.0f64 * 60.0).sqrt())]).unwrap();
        assert!(close(by_a.at(250.0).0, al.at(250.0).0));
        assert!(Alignment::from_layout(&[[0.0, 0.0], [300.0, 0.0], pi2], &[200.0], &[Transition::Length(250.0)]).is_err());
        assert!((al.segs[1].spiral_a().unwrap() - (12_000.0f64).sqrt()).abs() < 1e-9);
    }

    #[test]
    fn stations_and_offsets_on_clothoids() {
        let al = layout();
        let len = al.length();
        for i in 0..=40 {
            let s = len * i as f64 / 40.0;
            for d in [-6.5, -1.0, 0.0, 2.25, 9.0] {
                let (p, dir) = al.at(s);
                let q = [p[0] + dir.sin() * d, p[1] - dir.cos() * d];
                let (s2, d2) = al.station_offset(q);
                assert!((s2 - s).abs() < 1e-7 && (d2 - d).abs() < 1e-7, "s {s} d {d}: {s2} {d2}");
            }
        }
        let s0 = al.segs[0].length();
        assert!((al.curvature(s0 + 30.0) - 0.5 / 200.0).abs() < 1e-12);
        assert!((al.curvature(s0 + 60.0 + 10.0) - 1.0 / 200.0).abs() < 1e-12);
    }

    #[test]
    fn clothoids_drawn_and_read_back() {
        let al = layout();
        let (lw, data) = al.to_polyline_data(0.001);
        assert_eq!(data.len(), 2);
        let plain = Alignment::from_entity(&EntityType::LwPolyline(lw.clone())).unwrap();
        assert!(plain.segs.iter().all(|g| !matches!(g, Seg::Spiral { .. })));
        for i in 0..=200 {
            let s = al.length() * i as f64 / 200.0;
            let p = al.at(s).0;
            let (s2, _) = plain.station_offset(p);
            let q = plain.at(s2).0;
            assert!((p[0] - q[0]).hypot(p[1] - q[1]) < 0.001 + 1e-9, "at {s}");
        }
        assert!(lw.vertices.len() < 40, "{} vertices", lw.vertices.len());
        let pairs: Vec<(&str, String)> = data.iter().map(|(k, v)| (k.as_str(), v.clone())).collect();
        let mut e = EntityType::LwPolyline(lw);
        e.common_mut().extended_data.add_record(record(&pairs));
        let back = Alignment::from_entity(&e).unwrap();
        assert_eq!(back.segs.len(), al.segs.len());
        for (g, h) in back.segs.iter().zip(&al.segs) {
            assert!((g.length() - h.length()).abs() < 1e-9);
            assert!((g.curvature(0.0) - h.curvature(0.0)).abs() < 1e-12);
        }
        for i in 0..=50 {
            let s = al.length() * i as f64 / 50.0;
            assert!((back.at(s).0[0] - al.at(s).0[0]).hypot(back.at(s).0[1] - al.at(s).0[1]) < 1e-8);
        }
        let mut moved = e.clone();
        if let EntityType::LwPolyline(l) = &mut moved {
            for v in &mut l.vertices {
                let (x, y) = (v.location.x, v.location.y);
                v.location = Vector2::new(1000.0 + x * 0.6 - y * 0.8, 500.0 + x * 0.8 + y * 0.6);
            }
        }
        let m = Alignment::from_entity(&moved).unwrap();
        assert_eq!(m.segs.iter().filter(|g| matches!(g, Seg::Spiral { .. })).count(), 2);
        assert!((m.length() - al.length()).abs() < 1e-8);
        let mut scaled = e;
        if let EntityType::LwPolyline(l) = &mut scaled {
            for v in &mut l.vertices {
                v.location = Vector2::new(v.location.x * 2.0, v.location.y * 2.0);
            }
        }
        assert_eq!(Alignment::from_entity(&scaled).unwrap().segs.iter().filter(|g| matches!(g, Seg::Spiral { .. })).count(), 0);
    }

    #[test]
    fn a_curve_drawn_as_one_that_changes_direction_keeps_its_line_and_turns_its_cant() {
        use crate::civiel::{landxml, spoor, uitwisseling};
        let drawn = |segs: Vec<Seg>| {
            let (line, data) = Alignment { name: "as".into(), start: 100.0, segs, equations: Equations::default() }.to_polyline_data(0.001);
            let pairs: Vec<(&str, String)> = data.iter().map(|(k, v)| (k.as_str(), v.clone())).collect();
            let mut e = EntityType::LwPolyline(line);
            e.common_mut().extended_data.add_record(record(&pairs));
            Alignment::from_entity(&e).unwrap()
        };
        for (len, first, last) in [(60.0, 80.0, -40.0), (60.0, -80.0, 40.0), (60.0, 40.0, -80.0), (80.0, 100.0, -100.0), (50.0, 80.0, 40.0), (90.0, 20.0, 15.0)] {
            let curve = Seg::Spiral { a: [155_000.0, 463_000.0], dir: 2.4, len, k0: 1.0 / first, k1: 1.0 / last };
            let axis = uitwisseling::Axis { name: "as".into(), id: None, start: 100.0, segs: drawn(vec![curve.clone()]).segs, ground: None, design: None, equations: Vec::new() };
            let text = landxml::write(&uitwisseling::Model { axes: vec![axis], ..Default::default() }, &landxml::Stamp::now()).unwrap();
            let read = landxml::parse(&text).unwrap();
            assert!(read.warnings.is_empty(), "{first} to {last}: {:?}", read.warnings);
            let line = Alignment { name: "as".into(), start: 0.0, segs: read.alignments[0].segs.clone(), equations: Equations::default() };
            assert!((line.length() - len).abs() < 1e-4, "{first} to {last}: {} m", line.length());
            for i in 0..=20 {
                let along = len * f64::from(i) / 20.0;
                let (was, is) = (curve.at(along).0, line.at(along).0);
                assert!((was[0] - is[0]).hypot(was[1] - is[1]) < 1e-3, "{first} to {last} at {along}: {was:?} {is:?}");
            }
        }
        let cant = spoor::cant_segments(&drawn(vec![Seg::Spiral { a: [0.0, 0.0], dir: 0.0, len: 120.0, k0: 1.0 / 800.0, k1: -1.0 / 800.0 }]), 1.0, 80.0, "");
        assert_eq!(cant.iter().map(|c| (c.len, c.side)).collect::<Vec<_>>(), [(60.0, 1.0), (60.0, -1.0)]);
        assert!(cant[0].d0 > 90.0 && cant[0].d1 == 0.0 && cant[1].d0 == 0.0 && cant[1].d1 > 90.0, "{cant:?}");
    }

    #[test]
    fn offset_lines_beside_clothoids() {
        let al = layout();
        for d in [-4.0, 3.5] {
            let lw = al.offset_polyline(d).unwrap();
            let off = Alignment::from_entity(&EntityType::LwPolyline(lw.clone())).unwrap();
            for v in &lw.vertices {
                let (_, o) = al.station_offset([v.location.x, v.location.y]);
                assert!((o - d).abs() < 1e-7, "{o} vs {d}");
            }
            for i in 0..=300 {
                let p = off.at(off.length() * i as f64 / 300.0).0;
                let (_, o) = al.station_offset(p);
                assert!((o - d).abs() < 0.001 + 1e-9, "{o} vs {d}");
            }
        }
    }
}
