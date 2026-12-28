use std::collections::BTreeMap;

use ocs_plugin_api::host::codec::entities::{TextHorizontalAlignment, TextVerticalAlignment};
use ocs_plugin_api::host::codec::EntityType;
use serde_json::{json, Value as Json};
use uuid::Uuid;

use super::{fixed, level, number, tag, Drawn, Look, Looks, Sheet, Shown, Stored, View};
use crate::civiel::doorsnede::inside_intervals;
use crate::datum::Datum;
use crate::gis::crs::XY;
use crate::lang::tr;
use crate::nlcs::LayerSpec;
use crate::things::body::Model;
use crate::things::datums::{self, Converted, Place};
use crate::things::ground::{self, level_of, rise, Foot, Ground, Lacking, Level, Under};
use crate::things::kinds::{Base, Footprint, Kind, Kinds, Plan, Quantity, Section};
use crate::things::place::status_of;
use crate::things::record::{Record, Value};
use crate::things::shape::Geometry;

pub const WHAT: &str = "section";
const MOST_LISTED: usize = 30;

#[derive(Clone, Debug, PartialEq)]
pub struct Spec {
    pub name: String,
    pub line: Vec<XY>,
    pub width: f64,
    pub kinds: Vec<String>,
    pub scale: f64,
    pub at: Option<XY>,
    pub datum: Option<Datum>,
}

impl Spec {
    pub fn of(spec: &Json) -> Result<Spec, String> {
        let point = |p: &Json| -> Option<XY> { Some([p.get(0)?.as_f64()?, p.get(1)?.as_f64()?]) };
        let line: Vec<XY> = spec["line"].as_array().map(|a| a.iter().filter_map(point).collect()).unwrap_or_default();
        if line.len() < 2 || Cut::new(&line).length() <= 0.0 {
            return Err(tr("Een snijlijn heeft minstens twee verschillende punten.", "A cut line has at least two different points.").into());
        }
        Ok(Spec {
            name: spec["name"].as_str().unwrap_or("A").to_string(),
            line,
            width: spec["width"].as_f64().unwrap_or(0.0).max(0.0),
            kinds: spec["kinds"].as_array().map(|k| k.iter().filter_map(|k| k.as_str().map(str::to_string)).collect()).unwrap_or_default(),
            scale: spec["scale"].as_f64().filter(|s| *s > 0.0).unwrap_or(200.0),
            at: spec.get("at").and_then(point),
            datum: spec["datum"].as_u64().map(|d| Datum::known(d as u32)).or_else(|| spec["datum"].as_str().and_then(Datum::declared)),
        })
    }

    pub fn json(&self) -> Json {
        json!({"name": self.name, "line": self.line, "width": self.width, "kinds": self.kinds, "scale": self.scale, "at": self.at, "datum": self.datum})
    }
}

pub struct Cut {
    points: Vec<XY>,
    starts: Vec<f64>,
}

fn distance(a: XY, b: XY) -> f64 {
    (b[0] - a[0]).hypot(b[1] - a[1])
}

fn cross(a: XY, b: XY, c: XY, d: XY) -> Option<(f64, f64)> {
    let (r, s) = ([b[0] - a[0], b[1] - a[1]], [d[0] - c[0], d[1] - c[1]]);
    let den = r[0] * s[1] - r[1] * s[0];
    if den.abs() < 1e-12 {
        return None;
    }
    let (qx, qy) = (c[0] - a[0], c[1] - a[1]);
    let t = (qx * s[1] - qy * s[0]) / den;
    let u = (qx * r[1] - qy * r[0]) / den;
    ((0.0..=1.0).contains(&t) && (0.0..=1.0).contains(&u)).then_some((t, u))
}

fn subtract(from: Vec<(f64, f64)>, holes: &[(f64, f64)]) -> Vec<(f64, f64)> {
    let mut out = from;
    for &(h0, h1) in holes {
        out = out
            .into_iter()
            .flat_map(|(a, b)| {
                let mut kept = Vec::new();
                if h0 > a {
                    kept.push((a, h0.min(b)));
                }
                if h1 < b {
                    kept.push((h1.max(a), b));
                }
                kept.into_iter().filter(|(x, y)| y - x > 1e-9)
            })
            .collect();
    }
    out
}

struct Vertical {
    d: f64,
    spans: Vec<(f64, f64)>,
    projected: bool,
}

impl Cut {
    pub fn new(points: &[XY]) -> Cut {
        let mut starts = vec![0.0];
        for w in points.windows(2) {
            starts.push(starts.last().unwrap() + distance(w[0], w[1]));
        }
        Cut { points: points.to_vec(), starts }
    }

    pub fn length(&self) -> f64 {
        *self.starts.last().unwrap_or(&0.0)
    }

    fn through(&self, model: &Model) -> Vec<Vec<XY>> {
        self.segments().filter(|(.., len)| *len > 0.0).flat_map(|(a, b, start, _)| model.cut(a, b).into_iter().map(move |line| line.into_iter().map(|[d, z]| [start + d, z]).collect())).collect()
    }

    fn at(&self, d: f64) -> XY {
        self.segments()
            .find(|(.., start, len)| d <= start + len)
            .or_else(|| self.segments().last())
            .map_or(self.points[0], |(a, b, start, len)| {
                let t = if len > 0.0 { ((d - start) / len).clamp(0.0, 1.0) } else { 0.0 };
                [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t]
            })
    }

    fn segments(&self) -> impl Iterator<Item = (XY, XY, f64, f64)> + '_ {
        self.points.windows(2).zip(&self.starts).map(|(w, s)| (w[0], w[1], *s, distance(w[0], w[1])))
    }

    pub fn project(&self, p: XY) -> Option<(f64, f64)> {
        let last = self.points.len().saturating_sub(2);
        self.segments()
            .enumerate()
            .filter(|(_, (.., len))| *len > 0.0)
            .map(|(i, (a, b, start, len))| {
                let raw = ((p[0] - a[0]) * (b[0] - a[0]) + (p[1] - a[1]) * (b[1] - a[1])) / (len * len);
                let t = raw.clamp(0.0, 1.0);
                let foot = [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t];
                let to_the_right = (p[0] - a[0]) * (b[1] - a[1]) - (p[1] - a[1]) * (b[0] - a[0]);
                (start + t * len, distance(p, foot).copysign(to_the_right), (i == 0 && raw < 0.0) || (i == last && raw > 1.0))
            })
            .min_by(|x, y| x.1.abs().total_cmp(&y.1.abs()))
            .filter(|(.., beyond)| !beyond)
            .map(|(d, off, _)| (d, off))
    }

    pub fn intervals(&self, rings: &[Vec<XY>]) -> Vec<(f64, f64)> {
        let mut out = Vec::new();
        for (a, b, start, len) in self.segments() {
            let on = |ring: &Vec<XY>| inside_intervals(a, b, ring).into_iter().map(|(t0, t1)| (start + t0 * len, start + t1 * len)).collect::<Vec<_>>();
            let holes: Vec<(f64, f64)> = rings.iter().skip(1).flat_map(on).collect();
            out.extend(subtract(rings.first().map(on).unwrap_or_default(), &holes));
        }
        Self::joined(out)
    }

    fn joined(mut out: Vec<(f64, f64)>) -> Vec<(f64, f64)> {
        out.sort_by(|x, y| x.0.total_cmp(&y.0));
        let mut joined: Vec<(f64, f64)> = Vec::new();
        for (a, b) in out {
            match joined.last_mut() {
                Some(last) if a - last.1 < 1e-9 => last.1 = last.1.max(b),
                _ => joined.push((a, b)),
            }
        }
        joined
    }

    fn circle(&self, at: XY, radius: f64) -> Vec<(f64, f64)> {
        let spans = self.segments().filter_map(|(a, b, start, len)| {
            if len <= 0.0 {
                return None;
            }
            let (dx, dy) = ((b[0] - a[0]) / len, (b[1] - a[1]) / len);
            let (x, y) = (at[0] - a[0], at[1] - a[1]);
            let offset = x * dy - y * dx;
            if offset.abs() >= radius {
                return None;
            }
            let half = (radius * radius - offset * offset).sqrt();
            let d = x * dx + y * dy;
            let (lo, hi) = ((d - half).max(0.0), (d + half).min(len));
            (hi > lo).then_some((start + lo, start + hi))
        });
        Self::joined(spans.collect())
    }

    fn vertical(&self, at: XY, footprint: Option<Footprint>, scale: f64, strip: Strip) -> Option<Vertical> {
        let spans = match footprint {
            Some(Footprint::Round { diameter }) => self.circle(at, diameter * scale / 2.0),
            Some(rectangle) => self.intervals(&[rectangle.corners(at, scale)?]),
            None => Vec::new(),
        };
        if let Some(&(lo, hi)) = spans.iter().max_by(|a, b| (a.1 - a.0).total_cmp(&(b.1 - b.0))) {
            return Some(Vertical { d: (lo + hi) / 2.0, spans, projected: false });
        }
        let (d, off) = self.project(at).filter(|(_, off)| strip.holds(*off))?;
        let Some(shape) = footprint else {
            return Some(Vertical { d, spans, projected: off.abs() > 1e-9 });
        };
        let half = match shape.corners(at, scale) {
            Some(corners) => {
                let (a, b, _, len) = self.segments().find(|&(_, _, start, len)| len > 0.0 && d <= start + len)?;
                corners.iter().map(|p| ((p[0] - at[0]) * (b[0] - a[0]) + (p[1] - at[1]) * (b[1] - a[1])).abs() / len).fold(0.0, f64::max)
            }
            None => shape.across() * scale / 2.0,
        };
        Some(Vertical { d, spans: vec![(d - half, d + half)], projected: true })
    }

    pub fn crossings(&self, parts: &[Vec<XY>]) -> Vec<(f64, f64)> {
        let fractions = super::fractions(parts);
        let mut out: Vec<(f64, f64)> = Vec::new();
        for (a, b, start, len) in self.segments() {
            for (part, at) in parts.iter().zip(&fractions) {
                for (w, f) in part.windows(2).zip(at.windows(2)) {
                    if let Some((t, u)) = cross(a, b, w[0], w[1]) {
                        let found = (start + t * len, f[0] + u * (f[1] - f[0]));
                        if !out.iter().any(|seen| (seen.0 - found.0).abs() < 1e-9 && (seen.1 - found.1).abs() < 1e-9) {
                            out.push(found);
                        }
                    }
                }
            }
        }
        out.sort_by(|x, y| x.0.total_cmp(&y.0).then(x.1.total_cmp(&y.1)));
        out
    }
}

fn length_of(r: &Record, kind: &Kind, name: &str) -> Option<f64> {
    match r.value(kind, name) {
        Value::Number(n) => Some(n),
        _ => None,
    }
}

fn datum_of(r: &Record, kind: &Kind, name: &str) -> Option<Datum> {
    match r.value(kind, name) {
        Value::Elevation(e) => e.datum(),
        _ => None,
    }
}

fn elevations(section: &Section, kind: &Kind) -> Vec<String> {
    let is_elevation = |n: &String| kind.property(n).and_then(|p| p.quantity) == Some(Quantity::Elevation);
    match section {
        Section::PointVertical { top, bottom, .. } => [Some(top), bottom.as_ref()].into_iter().flatten().filter(|n| is_elevation(n)).cloned().collect(),
        Section::AreaExtrusion { bottom, top, .. } => vec![bottom.clone(), top.clone()],
        Section::LineCircle { invert, .. } => invert.iter().flatten().cloned().collect(),
        Section::LineBox { bottom, top, .. } => bottom.iter().chain(top).cloned().collect(),
        Section::Mark { level, .. } => level.iter().cloned().collect(),
    }
}

fn cause<'a>(kind: &'a Kind, r: &Record, name: &'a str) -> &'a str {
    kind.sums().find(|(sum, _, _)| *sum == name).and_then(|(_, a, b)| [a, b].into_iter().find(|p| matches!(r.value(kind, p), Value::Unknown(_)))).unwrap_or(name)
}

#[derive(Clone, Debug)]
enum Mark {
    Line(Vec<XY>),
    Closed(Vec<XY>),
    Circle(XY, f64),
}

struct Item<'a> {
    shown: &'a Shown,
    kind: &'a Kind,
    at: f64,
    marks: Vec<Mark>,
    label: Option<(XY, String, bool)>,
    hatch: Vec<Vec<XY>>,
    measured: Json,
    on_ground: bool,
}

struct Listed<'a> {
    shown: &'a Shown,
    kind: &'a Kind,
    at: f64,
    reason: String,
    drawn: bool,
}

fn source(shown: &Shown) -> String {
    shown.record.origin.as_ref().and_then(|o| o.source.clone()).unwrap_or_else(|| shown.id.to_string()[..8].to_string())
}

fn named(kind: &Kind, r: &Record, looks: &Looks) -> Option<String> {
    let words = super::plan::label_text(kind, looks.language, &|n| r.value(kind, n));
    (!words.is_empty() && words != "?").then_some(words)
}

struct Frame {
    datum: Option<Datum>,
    looks: Looks,
}

impl Frame {
    fn missing(&self, what: &str, level: &Level) -> String {
        let l = &self.looks;
        match level {
            Level::Other(d) => format!(
                "{} {} {}, {} {}",
                what,
                l.words("in", "in"),
                d.name(),
                l.words("doorsnede in", "section in"),
                self.datum.map_or_else(|| l.words("maaiveldhoogtes", "heights above ground").to_string(), Datum::name)
            ),
            Level::Unreferenced => format!("{what} {}", l.words("zonder peil", "without datum")),
            _ => format!("{what} {}", l.words("onbekend", "unknown")),
        }
    }

    fn lacking(&self, kind: &Kind, r: &Record, lacking: &Lacking) -> String {
        match lacking {
            Lacking::Property(name, level) => self.missing(&kind.property_name(cause(kind, r, name), self.looks.language), level),
            Lacking::Ground(level) => self.missing(self.looks.words("maaiveldhoogte", "ground level"), level),
        }
    }

    fn foot(&self, shown: &Shown, kind: &Kind, bottom: Option<&String>, top: Option<&str>, base: Option<Base>, ground: Option<&Ground>) -> Result<Foot, String> {
        ground::foot(kind, &shown.record, bottom.map(String::as_str), top, base, self.datum, ground, &ground::plan_of(&shown.geometry)).map_err(|l| self.lacking(kind, &shown.record, &l))
    }

    fn level_text(&self, z: f64) -> String {
        match self.datum {
            Some(_) => level(self.looks.from_metres(z), self.looks.language),
            None => format!("{} {}", fixed(self.looks.from_metres(z), 1, self.looks.language), self.looks.length_unit()),
        }
    }
}

type Outcome<'a> = (Option<Item<'a>>, Option<Listed<'a>>);

#[allow(clippy::too_many_arguments)]
fn point_vertical<'a>(shown: &'a Shown, kind: &'a Kind, cut: Vertical, frame: &Frame, top: &str, bottom: Option<&String>, crown: Option<&String>, base: Option<Base>, ground: Option<&Ground>) -> Outcome<'a> {
    let Vertical { d, spans, projected } = cut;
    let r = &shown.record;
    let l = &frame.looks;
    let listed = |reason: String| (None, Some(Listed { shown, kind, at: d, reason, drawn: false }));
    let top_is_level = kind.property(top).and_then(|p| p.quantity) == Some(Quantity::Elevation);
    let foot = match frame.datum {
        Some(_) => match frame.foot(shown, kind, bottom, Some(top), base, ground) {
            Ok(f) => f,
            Err(reason) => return listed(reason),
        },
        None => Foot::Own(0.0),
    };
    let base = foot.level();
    let peak = if top_is_level {
        match (level_of(r, kind, top, frame.datum), foot, bottom.and_then(|b| rise(kind, r, b, top))) {
            (Level::At(z), ..) => z,
            (_, Foot::Ground(z, _), Some(h)) => z + h,
            (other, ..) => return listed(frame.missing(&kind.property_name(cause(kind, r, top), l.language), &other)),
        }
    } else {
        match length_of(r, kind, top) {
            Some(h) => base + h,
            None => return listed(frame.missing(&kind.property_name(cause(kind, r, top), l.language), &Level::Unknown)),
        }
    };
    let height = peak - base;
    if height <= 0.0 {
        return listed(format!("{} {} {}", l.words("hoogte", "height"), number(l.from_metres(height), l.language), l.length_unit()));
    }
    let mut marks = Vec::new();
    let mut crown_bottom = peak;
    let crown_size = crown.and_then(|c| length_of(r, kind, c)).filter(|c| *c > 0.0);
    if let Some(c) = crown_size {
        let symbol = super::Crown::new(c, height);
        marks.push(Mark::Closed(symbol.outline([d, peak - symbol.half_height], l.unit_factor)));
        crown_bottom = peak - 2.0 * symbol.half_height;
    }
    if spans.is_empty() {
        marks.push(Mark::Line(vec![[d, base], [d, crown_bottom]]));
    }
    for &(lo, hi) in &spans {
        marks.push(Mark::Closed(vec![[lo, base], [hi, base], [hi, crown_bottom], [lo, crown_bottom]]));
    }
    let shown_height = if frame.datum.is_some() { frame.level_text(peak) } else { format!("{} {}", number(l.from_metres(height), l.language), l.length_unit()) };
    let words = named(kind, r, l).map_or(shown_height.clone(), |w| format!("{w} ({shown_height})"));
    let words = if projected { format!("{words} ({})", l.words("projectie", "projection")) } else { words };
    let on_ground = matches!(foot, Foot::Ground(..));
    let item = Item { shown, kind, at: d, marks, label: Some(([d, peak], words, true)), hatch: Vec::new(), measured: json!({"d": d, "base": base, "top": peak, "height": height, "crown": crown_size, "on_ground": on_ground, "spans": spans, "projected": projected}), on_ground };
    let note = (crown.is_some() && crown_size.is_none()).then(|| Listed { shown, kind, at: d, reason: frame.missing(&kind.property_name(crown.map_or("", String::as_str), l.language), &Level::Unknown), drawn: true });
    (Some(item), note)
}

impl Frame {
    fn can_cut(&self, shown: &Shown) -> bool {
        self.datum.is_some() && shown.model.as_ref().is_some_and(|m| m.datum == self.datum)
    }
}

fn modelled<'a>(shown: &'a Shown, kind: &'a Kind, spans: &[(f64, f64)], frame: &Frame, line: &Cut) -> Outcome<'a> {
    let metres = frame.looks.unit_factor;
    let cut: Vec<Vec<XY>> = shown.model.iter().flat_map(|model| line.through(model)).map(|l| l.into_iter().map(|[d, z]| [d, z / metres]).collect()).collect();
    let (mut marks, mut hatch) = (Vec::new(), Vec::new());
    for mut outline in cut.iter().cloned() {
        let closes = outline.len() > 3 && distance(outline[0], outline[outline.len() - 1]) < 1e-3;
        if closes {
            outline.pop();
            hatch.push(outline.clone());
        }
        marks.push(if closes { Mark::Closed(outline) } else { Mark::Line(outline) });
    }
    let zs = || cut.iter().flatten().map(|p| p[1]);
    let (base, peak) = (zs().fold(f64::INFINITY, f64::min), zs().fold(f64::NEG_INFINITY, f64::max));
    let at = spans[0].0;
    if marks.is_empty() {
        return (None, Some(Listed { shown, kind, at, reason: frame.looks.words("het model in 3D raakt de snijlijn niet", "the 3D model does not meet the section line").into(), drawn: false }));
    }
    let middle = spans.iter().max_by(|a, b| (a.1 - a.0).total_cmp(&(b.1 - b.0))).map_or(at, |(a, b)| (a + b) / 2.0);
    let label = Some(([middle, peak], frame.level_text(peak), false));
    let measured = json!({"spans": spans, "base": base, "top": peak, "model": true, "on_ground": false});
    (Some(Item { shown, kind, at, marks, label, hatch, measured, on_ground: false }), None)
}

#[allow(clippy::too_many_arguments)]
fn area_extrusion<'a>(shown: &'a Shown, kind: &'a Kind, spans: &[(f64, f64)], frame: &Frame, bottom: &String, top: &str, open: f64, base: Option<Base>, ground: Option<&Ground>) -> Outcome<'a> {
    let r = &shown.record;
    let l = &frame.looks;
    let at = spans[0].0;
    let (base, peak, foot) = match frame.datum {
        Some(_) => {
            let foot = match frame.foot(shown, kind, Some(bottom), Some(top), base, ground) {
                Ok(f) => f,
                Err(reason) => return (None, Some(Listed { shown, kind, at, reason, drawn: false })),
            };
            let peak = match (level_of(r, kind, top, frame.datum), foot) {
                (Level::At(z), _) => Some(z),
                (_, Foot::Ground(z, _)) => rise(kind, r, bottom, top).map(|h| z + h),
                _ => None,
            };
            (foot.level(), peak, Some(foot))
        }
        None => (0.0, rise(kind, r, bottom, top), None),
    };
    let on_ground = matches!(foot, Some(Foot::Ground(..)));
    let peak = peak.filter(|p| *p > base);
    let mut marks = Vec::new();
    let mut hatch = Vec::new();
    for &(d0, d1) in spans {
        match peak {
            Some(z) => {
                let outline = vec![[d0, base], [d1, base], [d1, z], [d0, z]];
                hatch.push(outline.clone());
                marks.push(Mark::Closed(outline));
            }
            None => marks.push(Mark::Line(vec![[d0, base + open], [d0, base], [d1, base], [d1, base + open]])),
        }
    }
    let middle = spans.iter().max_by(|a, b| (a.1 - a.0).total_cmp(&(b.1 - b.0))).map(|(a, b)| (a + b) / 2.0).unwrap_or(at);
    let words = match peak {
        Some(z) if frame.datum.is_some() => frame.level_text(z),
        Some(z) => format!("{} {}", number(l.from_metres(z - base), l.language), l.length_unit()),
        None => l.words("hoogte onbekend", "height unknown").to_string(),
    };
    let item = Item {
        shown,
        kind,
        at,
        marks,
        label: Some(([middle, peak.unwrap_or(base + open)], words, false)),
        hatch,
        measured: json!({"spans": spans, "base": base, "top": peak, "open": peak.is_none(), "on_ground": on_ground}),
        on_ground,
    };
    let reasons: Vec<String> = [
        peak.is_none().then(|| frame.missing(&kind.property_name(cause(kind, r, top), l.language), &Level::Unknown)),
        matches!(foot, Some(Foot::Ground(_, Under::Part))).then(|| l.words("maaiveld bekend onder een deel ervan", "ground known under part of it").to_string()),
    ]
    .into_iter()
    .flatten()
    .collect();
    let listed = (!reasons.is_empty()).then(|| Listed { shown, kind, at, reason: reasons.join("; "), drawn: true });
    (Some(item), listed)
}

struct Crossing {
    d: f64,
    along: f64,
    at: XY,
}

impl Frame {
    fn ground_at(&self, base: Option<Base>, ground: Option<&Ground>, at: XY) -> Result<f64, String> {
        if self.datum.is_none() && base.is_some() {
            return Ok(0.0);
        }
        ground::at_ground(base, ground, self.datum, at).map_err(|l| match l {
            Lacking::Ground(level) => self.missing(self.looks.words("maaiveldhoogte", "ground level"), &level),
            Lacking::Property(name, level) => self.missing(&name, &level),
        })
    }

    fn level_along(&self, r: &Record, kind: &Kind, names: &[String], along: f64) -> Result<Option<f64>, String> {
        let at = |n: &String| match level_of(r, kind, n, self.datum) {
            Level::At(z) => Ok(z),
            other => Err(self.missing(&kind.property_name(n, self.looks.language), &other)),
        };
        match names {
            [] => Ok(None),
            [one] => at(one).map(Some),
            [first, last, ..] => Ok(Some(at(first)? + (at(last)? - at(first)?) * along)),
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn line_circle<'a>(shown: &'a Shown, kind: &'a Kind, hit: &Crossing, frame: &Frame, invert: Option<&[String; 2]>, cover: Option<&String>, base: Option<Base>, ground: Option<&Ground>) -> Outcome<'a> {
    let r = &shown.record;
    let l = &frame.looks;
    let d = hit.d;
    let listed = |reason: String| (None, Some(Listed { shown, kind, at: d, reason, drawn: false }));
    let bore = match kind.bore(&|n| r.value(kind, n)) {
        Ok(bore) => bore,
        Err(name) => return listed(frame.missing(&kind.property_name(&name, l.language), &Level::Unknown)),
    };
    let bottom = match (invert, cover) {
        (Some(invert), _) => match frame.level_along(r, kind, invert, hit.along) {
            Ok(Some(z)) => z,
            Ok(None) => return listed(frame.missing(&kind.property_name(&invert[0], l.language), &Level::Unknown)),
            Err(reason) => return listed(reason),
        },
        (None, Some(cover)) => {
            let Some(c) = length_of(r, kind, cover) else {
                return listed(frame.missing(&kind.property_name(cover, l.language), &Level::Unknown));
            };
            match frame.ground_at(base, ground, hit.at) {
                Ok(g) => g - c - bore.height,
                Err(reason) => return listed(reason),
            }
        }
        (None, None) => return listed(l.words("geen hoogte", "no level").to_string()),
    };
    let centre = [d, bottom + bore.height / 2.0];
    let mark = if bore.is_round() {
        Mark::Circle(centre, bore.width / 2.0)
    } else {
        Mark::Closed(bore.outline().into_iter().map(|[x, z]| [d + x * l.unit_factor, bottom + z]).collect())
    };
    let words = named(kind, r, l).map_or_else(String::new, |w| format!("{w}  "));
    (Some(Item {
        shown,
        kind,
        at: d,
        marks: vec![mark],
        label: Some(([d, bottom + bore.height], format!("{words}{} {}", l.words("BOB", "IL"), frame.level_text(bottom)), true)),
        hatch: Vec::new(),
        measured: json!({"d": d, "along": hit.along, "invert": bottom, "centre": centre[1], "diameter": bore.is_round().then_some(bore.width), "width": bore.width, "height": bore.height, "cover": cover.and_then(|c| length_of(r, kind, c))}),
        on_ground: invert.is_none(),
    }), None)
}

#[allow(clippy::too_many_arguments)]
fn line_box<'a>(shown: &'a Shown, kind: &'a Kind, hit: &Crossing, frame: &Frame, bottom: &[String], top: &[String], height: Option<&String>, width: Option<&String>, base: Option<Base>, ground: Option<&Ground>) -> Outcome<'a> {
    let r = &shown.record;
    let l = &frame.looks;
    let d = hit.d;
    let mut unknown: Vec<String> = Vec::new();
    let mut level = |names: &[String]| match frame.level_along(r, kind, names, hit.along) {
        Ok(z) => z,
        Err(reason) => {
            unknown.push(reason);
            None
        }
    };
    let own_low = level(bottom);
    let own_high = level(top);
    let rise = height.and_then(|h| length_of(r, kind, h)).filter(|h| *h > 0.0);
    let w = width.and_then(|w| length_of(r, kind, w)).filter(|w| *w > 0.0);
    let on_ground = own_low.is_none() && base.is_some();
    let ground_level = if on_ground { frame.ground_at(base, ground, hit.at).map_err(|e| unknown.push(e)).ok() } else { None };
    let low = own_low.or(ground_level).or_else(|| own_high.zip(rise).map(|(z, h)| z - h));
    let high = own_high.or_else(|| low.zip(rise).map(|(z, h)| z + h));
    for (name, value) in [(height, rise.map(|_| ())), (width, w.map(|_| ()))] {
        if let (Some(name), None) = (name, value) {
            unknown.push(frame.missing(&kind.property_name(name, l.language), &Level::Unknown));
        }
    }
    let half = w.unwrap_or(0.0) * l.unit_factor / 2.0;
    let tick = l.paper(2.0) / l.unit_factor;
    let marks = match (low, high) {
        (Some(a), Some(b)) if b > a && half > 0.0 => vec![Mark::Closed(vec![[d - half, a], [d + half, a], [d + half, b], [d - half, b]])],
        (Some(a), Some(b)) if b > a => vec![Mark::Line(vec![[d, a], [d, b]])],
        (Some(z), _) | (None, Some(z)) if half > 0.0 => vec![Mark::Line(vec![[d - half, z + tick / 2.0], [d - half, z], [d + half, z], [d + half, z + tick / 2.0]])],
        (Some(z), _) | (None, Some(z)) => vec![Mark::Line(vec![[d, z], [d, z + tick]])],
        (None, None) => {
            let reason = unknown.first().cloned().unwrap_or_else(|| l.words("geen hoogte", "no level").to_string());
            return (None, Some(Listed { shown, kind, at: d, reason, drawn: false }));
        }
    };
    let peak = high.or(low).unwrap_or(0.0);
    let words = named(kind, r, l).unwrap_or_else(|| l.kind_name(kind));
    let item = Item {
        shown,
        kind,
        at: d,
        marks,
        label: Some(([d, peak], words, true)),
        hatch: Vec::new(),
        measured: json!({"d": d, "along": hit.along, "bottom": low, "top": high, "width": w, "on_ground": on_ground}),
        on_ground,
    };
    let note = unknown.into_iter().next().map(|reason| Listed { shown, kind, at: d, reason, drawn: true });
    (Some(item), note)
}

enum Reach {
    Point(f64, XY),
    Crossing(Crossing),
    Spans(Vec<(f64, f64)>, XY),
}

fn mark<'a>(shown: &'a Shown, kind: &'a Kind, reach: &Reach, frame: &Frame, level: Option<&String>, base: Option<Base>, ground: Option<&Ground>) -> Outcome<'a> {
    let r = &shown.record;
    let l = &frame.looks;
    let (d, at) = match reach {
        Reach::Point(d, at) => (*d, *at),
        Reach::Spans(spans, at) => (spans[0].0, *at),
        Reach::Crossing(c) => (c.d, c.at),
    };
    let own = level.map(|n| (n, level_of(r, kind, n, frame.datum)));
    let z = match own {
        Some((_, Level::At(z))) => Ok(z),
        Some((name, other)) if base.is_none() || matches!(other, Level::Other(_)) => Err(frame.missing(&kind.property_name(name, l.language), &other)),
        _ => match base {
            Some(_) => frame.ground_at(base, ground, at),
            None if frame.datum.is_none() => Ok(0.0),
            None => Err(l.words("geen hoogte", "no level").to_string()),
        },
    };
    let z = match z {
        Ok(z) => z,
        Err(reason) => return (None, Some(Listed { shown, kind, at: d, reason, drawn: false })),
    };
    let on_ground = !matches!(own, Some((_, Level::At(_))));
    let tick = l.paper(2.5) / l.unit_factor;
    let words = named(kind, r, l).unwrap_or_else(|| l.kind_name(kind));
    let (marks, label, upright) = match reach {
        Reach::Spans(spans, _) => {
            let marks = spans.iter().map(|(a, b)| Mark::Line(vec![[*a, z + tick], [*a, z], [*b, z], [*b, z + tick]])).collect();
            let middle = spans.iter().max_by(|a, b| (a.1 - a.0).total_cmp(&(b.1 - b.0))).map_or(d, |(a, b)| (a + b) / 2.0);
            (marks, [middle, z], false)
        }
        _ => {
            let foot = l.paper(1.0);
            (vec![Mark::Line(vec![[d, z], [d, z + tick]]), Mark::Line(vec![[d - foot, z], [d + foot, z]])], [d, z + tick], true)
        }
    };
    let item = Item { shown, kind, at: d, marks, label: Some((label, words, upright)), hatch: Vec::new(), measured: json!({"d": d, "level": z, "on_ground": on_ground}), on_ground };
    (Some(item), None)
}

fn nice(v: f64) -> f64 {
    if v <= 0.0 || !v.is_finite() {
        return 1.0;
    }
    let p = 10f64.powf(v.log10().floor());
    [1.0, 2.0, 2.5, 5.0, 10.0].iter().map(|m| m * p).find(|s| *s >= v).unwrap_or(10.0 * p)
}

struct Pen<'a> {
    out: Vec<(LayerSpec, EntityType)>,
    at: XY,
    zref: f64,
    unit: f64,
    view: Uuid,
    looks: &'a Looks,
}

impl Pen<'_> {
    fn xy(&self, p: XY) -> XY {
        [self.at[0] + p[0], self.at[1] + (p[1] - self.zref) * self.unit]
    }

    fn raw(&self, p: XY) -> XY {
        [self.at[0] + p[0], self.at[1] + p[1]]
    }

    fn put(&mut self, look: &LayerSpec, e: EntityType, thing: Uuid, what: &str) {
        self.out.push((look.clone(), tag(e, thing, what, self.view)));
    }

    fn line(&mut self, look: &LayerSpec, pts: Vec<XY>, closed: bool, thing: Uuid, what: &str) {
        let e = crate::emit::polyline(&pts, closed, false, &look.name, 1.0, None);
        self.put(look, e, thing, what);
    }

    fn text(&mut self, look: &Look, at: XY, words: &str, mm: f64, rotation: f64, align: (TextHorizontalAlignment, TextVerticalAlignment), thing: Uuid, what: &str) {
        let mut e = crate::emit::text(at, words, self.looks.paper(mm), rotation, &look.layer.name, None);
        if let EntityType::Text(t) = &mut e {
            t.horizontal_alignment = align.0;
            t.vertical_alignment = align.1;
        }
        if mm < TITLE {
            crate::tekenblad::text_pen(&mut e, mm);
        }
        self.put(&look.layer, e, thing, what);
    }
}

const TITLE: f64 = 3.5;
const LEFT: (TextHorizontalAlignment, TextVerticalAlignment) = (TextHorizontalAlignment::Left, TextVerticalAlignment::Middle);
const CENTRE: (TextHorizontalAlignment, TextVerticalAlignment) = (TextHorizontalAlignment::Center, TextVerticalAlignment::Middle);
const RIGHT: (TextHorizontalAlignment, TextVerticalAlignment) = (TextHorizontalAlignment::Right, TextVerticalAlignment::Middle);
const ABOVE: (TextHorizontalAlignment, TextVerticalAlignment) = (TextHorizontalAlignment::Center, TextVerticalAlignment::Bottom);

const SCALES: [f64; 7] = [50.0, 100.0, 200.0, 500.0, 1000.0, 2000.0, 5000.0];

pub fn fitting_scale(length: f64, height: f64) -> f64 {
    SCALES.into_iter().find(|s| length / s <= 0.6 && height / s <= 0.3).unwrap_or(SCALES[SCALES.len() - 1])
}

pub fn draw(view: &Stored, shown: &[Shown], kinds: &Kinds, ground: Option<&Ground>) -> Result<Drawn, String> {
    let spec = Spec::of(&view.spec)?;
    let looks = super::looks(spec.scale)?;
    let site = crate::bridge::site();
    let project = site.as_ref().and_then(crate::things::place::project_datum);
    let place = datums::place(site, looks.unit_factor);
    Ok(cut(view.id, &spec, shown, kinds, looks, project, ground, place))
}

fn ground_line(line: &Cut, ground: &Ground, unit: f64) -> Vec<Vec<XY>> {
    let length = line.length();
    let step = (length / 1000.0).max(0.1 * unit);
    let mut runs: Vec<Vec<XY>> = Vec::new();
    let mut open = false;
    let mut d: f64 = 0.0;
    loop {
        let at = d.min(length);
        match ground.at(line.at(at)) {
            Some(z) if open => runs.last_mut().unwrap().push([at, z]),
            Some(z) => {
                runs.push(vec![[at, z]]);
                open = true;
            }
            None => open = false,
        }
        if at >= length {
            break;
        }
        d += step;
    }
    runs.retain(|r| r.len() > 1);
    runs
}

enum Reached {
    Point(Vertical),
    Spans(Vec<(f64, f64)>),
    Crossing(Crossing),
    Mark(Reach),
}

struct Hit<'a> {
    shown: &'a Shown,
    kind: &'a Kind,
    section: &'a Section,
    reached: Reached,
}

fn plan_parts(lines: &[Vec<[f64; 3]>]) -> Vec<Vec<XY>> {
    lines.iter().map(|l| l.iter().map(|p| [p[0], p[1]]).collect()).collect()
}

fn hits<'a>(line: &Cut, shown: impl IntoIterator<Item = &'a Shown>, kinds: &'a Kinds, unit: f64, wanted: &dyn Fn(&Kind) -> bool, strip: &dyn Fn(&Shown, &Kind) -> Strip) -> Vec<Hit<'a>> {
    let crossing = |lines: &[Vec<[f64; 3]>]| -> Vec<Crossing> { line.crossings(&plan_parts(lines)).into_iter().map(|(d, along)| Crossing { d, along, at: line.at(d) }).collect() };
    let mut out = Vec::new();
    for s in shown {
        let Some(kind) = kinds.get(&s.record.kind) else { continue };
        let Some(section) = kind.section.as_ref().filter(|_| wanted(kind)) else { continue };
        let strip = strip(s, kind);
        let mut hit = |reached: Reached| out.push(Hit { shown: s, kind, section, reached });
        match (&s.geometry, section) {
            (Geometry::Point(p), Section::PointVertical { crown, .. }) => {
                let radius = crown.as_ref().and_then(|c| length_of(&s.record, kind, c)).map_or(0.0, |c| c * unit / 2.0);
                let body = kind.footprint(&|n| s.record.value(kind, n));
                if let Some(cut) = line.vertical([p[0], p[1]], body, unit, strip.at_least(radius)) {
                    hit(Reached::Point(cut));
                }
            }
            (Geometry::Areas(polygons), Section::AreaExtrusion { .. }) => {
                let spans: Vec<(f64, f64)> = polygons.iter().flat_map(|rings| line.intervals(rings)).collect();
                if !spans.is_empty() {
                    hit(Reached::Spans(spans));
                }
            }
            (Geometry::Lines(lines), Section::LineCircle { .. } | Section::LineBox { .. }) => crossing(lines).into_iter().for_each(|c| hit(Reached::Crossing(c))),
            (Geometry::Point(p), Section::Mark { .. }) if !kind.is_a_boundary() => {
                if let Some((d, _)) = line.project([p[0], p[1]]).filter(|(_, off)| strip.holds(*off)) {
                    hit(Reached::Mark(Reach::Point(d, [p[0], p[1]])));
                }
            }
            (Geometry::Lines(lines), Section::Mark { .. }) => crossing(lines).into_iter().for_each(|c| hit(Reached::Mark(Reach::Crossing(c)))),
            (Geometry::Areas(polygons), Section::Mark { .. }) => {
                let spans: Vec<(f64, f64)> = polygons.iter().flat_map(|rings| line.intervals(rings)).collect();
                if let Some(first) = spans.first() {
                    let at = line.at((first.0 + first.1) / 2.0);
                    hit(Reached::Mark(Reach::Spans(spans, at)));
                }
            }
            _ => {}
        }
    }
    out
}

fn cut_hits<'a>(spec: &Spec, line: &Cut, shown: impl IntoIterator<Item = &'a Shown>, kinds: &'a Kinds, unit: f64) -> Vec<Hit<'a>> {
    let wanted = |k: &Kind| spec.kinds.is_empty() || spec.kinds.iter().any(|w| w.split('@').next() == Some(k.kind.as_str()));
    hits(line, shown, kinds, unit, &wanted, &|_, _| Strip::both(spec.width / 2.0))
}

fn facts(hits: &[Hit], ground: u64) -> u64 {
    let along = |spans: &[(f64, f64)]| spans.iter().map(|(from, to)| format!("{from:.3}-{to:.3}")).collect::<Vec<_>>().join(" ");
    super::facts(hits.iter().map(|Hit { shown, kind, reached, .. }| {
        let place = match (reached, &shown.geometry) {
            (_, Geometry::Point(p)) => format!("{:.3} {:.3} {:.3}", p[0], p[1], p[2]),
            (Reached::Spans(spans) | Reached::Mark(Reach::Spans(spans, _)), _) => along(spans),
            (Reached::Crossing(c) | Reached::Mark(Reach::Crossing(c)), _) => format!("{:.3} {:.6}", c.d, c.along),
            _ => String::new(),
        };
        let model = shown.model.as_ref().map(|m| format!(" {}", m.triangles.len())).unwrap_or_default();
        format!("{} {} {} {place}{model}", shown.id, kind.id(), shown.record.rev)
    })).wrapping_add(ground)
}

fn things(hits: &[Hit]) -> Vec<Uuid> {
    hits.iter().map(|h| h.shown.stored).collect()
}

pub(crate) struct Met {
    pub facts: u64,
    pub things: Vec<Uuid>,
}

pub(crate) fn met<'a>(view: &Stored, shown: impl IntoIterator<Item = &'a Shown>, kinds: &'a Kinds, ground: u64) -> Result<Met, String> {
    let spec = Spec::of(&view.spec)?;
    let hits = cut_hits(&spec, &Cut::new(&spec.line), shown, kinds, super::looks(spec.scale)?.unit_factor);
    Ok(Met { facts: facts(&hits, ground), things: things(&hits) })
}

fn datums_of<'a>(of: impl Iterator<Item = (&'a Shown, &'a Kind)>) -> BTreeMap<Datum, usize> {
    let mut datums = BTreeMap::new();
    for (s, kind) in of {
        let named = kind.section.iter().flat_map(|section| elevations(section, kind)).filter_map(|name| datum_of(&s.record, kind, &name));
        for d in named.chain(s.model.as_ref().and_then(|model| model.datum)) {
            *datums.entry(d).or_default() += 1;
        }
    }
    datums
}

fn most_used(datums: &BTreeMap<Datum, usize>) -> Option<Datum> {
    datums.iter().max_by_key(|(d, n)| (**n, std::cmp::Reverse(**d))).map(|(d, _)| *d)
}

impl Frame {
    fn seen<'a>(&self, line: &Cut, hit: Hit<'a>, ground: Option<&Ground>, open: f64) -> Outcome<'a> {
        let Hit { shown, kind, section, reached } = hit;
        match (section, reached) {
            (Section::PointVertical { top, bottom, crown, base, .. }, Reached::Point(cut)) => point_vertical(shown, kind, cut, self, top, bottom.as_ref(), crown.as_ref(), *base, ground),
            (Section::AreaExtrusion { .. }, Reached::Spans(spans)) if self.can_cut(shown) => modelled(shown, kind, &spans, self, line),
            (Section::AreaExtrusion { bottom, top, base }, Reached::Spans(spans)) => area_extrusion(shown, kind, &spans, self, bottom, top, open, *base, ground),
            (Section::LineCircle { invert, cover, base, .. }, Reached::Crossing(c)) => line_circle(shown, kind, &c, self, invert.as_ref(), cover.as_ref(), *base, ground),
            (Section::LineBox { bottom, top, height, width, base }, Reached::Crossing(c)) => line_box(shown, kind, &c, self, bottom, top, height.as_ref(), width.as_ref(), *base, ground),
            (Section::Mark { level, base }, Reached::Mark(reach)) => mark(shown, kind, &reach, self, level.as_ref(), *base, ground),
            _ => (None, None),
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub fn cut(view: Uuid, spec: &Spec, shown: &[Shown], kinds: &Kinds, looks: Looks, project: Option<Datum>, ground: Option<&Ground>, place: Place) -> Drawn {
    let line = Cut::new(&spec.line);
    let u = looks.unit_factor;
    let hits = cut_hits(spec, &line, shown, kinds, u);
    let facts = facts(&hits, ground.map_or(0, |g| g.print));
    let things = things(&hits);
    let datums = datums_of(hits.iter().map(|h| (h.shown, h.kind)));
    let datum = spec
        .datum
        .or_else(|| project.filter(|p| datums.contains_key(p) || ground.and_then(|g| g.datum) == Some(*p)))
        .or_else(|| most_used(&datums))
        .or_else(|| ground.and_then(|g| g.datum));
    let mut converted = datum.map(|to| Converted::new(to, place));
    let raised = converted.as_mut().and_then(|c| c.ground(ground?, line.at(line.length() / 2.0)));
    let ground = raised.as_ref().or(ground);
    let moved: Vec<Option<Shown>> = hits.iter().map(|h| Some(Shown { record: converted.as_mut()?.record(&h.shown.record, h.kind, h.shown.point())?, ..h.shown.clone() })).collect();
    let hits = hits.into_iter().zip(&moved).map(|(hit, moved)| Hit { shown: moved.as_ref().unwrap_or(hit.shown), ..hit });
    let frame = Frame { datum, looks };
    let surface = ground.filter(|g| datum.is_some() && g.level(datum) == Level::At(0.0)).map(|g| (ground_line(&line, g, u), g.names.clone()));
    let open = frame.looks.paper(12.0) / u;
    let mut items: Vec<Item> = Vec::new();
    let mut listed: Vec<Listed> = Vec::new();
    for hit in hits {
        let (item, note) = frame.seen(&line, hit, ground, open);
        items.extend(item);
        listed.extend(note);
    }
    items.sort_by(|a, b| a.at.total_cmp(&b.at));
    listed.sort_by(|a, b| (a.drawn, a.at).partial_cmp(&(b.drawn, b.at)).unwrap_or(std::cmp::Ordering::Equal));
    let mut drawn = Drawn { things, ..render(view, spec, &line, frame, items, listed, surface, converted) };
    if let Some((_, title)) = drawn.entities.iter_mut().find(|(_, e)| matches!(e, EntityType::Text(_)) && crate::identity::view_of(e).is_some_and(|(_, tag)| tag == "section-frame")) {
        crate::identity::state_facts(title, facts);
    }
    drawn
}

pub struct Trace {
    pub layer: LayerSpec,
    pub lines: Vec<Vec<XY>>,
    pub label: Option<(XY, String)>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Untraced {
    pub thing: Uuid,
    pub name: String,
    pub at: f64,
    pub reason: String,
}

pub struct Tracer<'a> {
    pub shown: &'a [Shown],
    pub kinds: &'a Kinds,
    pub looks: Looks,
    pub ground: Option<&'a Ground>,
    pub datum: Option<Datum>,
}

#[derive(Clone, Copy)]
pub struct Strip {
    pub left: f64,
    pub right: f64,
}

impl Strip {
    pub fn both(width: f64) -> Strip {
        Strip { left: width, right: width }
    }

    fn at_least(self, width: f64) -> Strip {
        Strip { left: self.left.max(width), right: self.right.max(width) }
    }

    fn holds(&self, to_the_right: f64) -> bool {
        (-self.left - 1e-9..=self.right + 1e-9).contains(&to_the_right)
    }
}

#[derive(Clone, Copy)]
pub struct Nearby {
    pub any: Strip,
    pub levelled: Strip,
    pub alongside: bool,
}

pub(crate) struct Run {
    pub(crate) points: Vec<(f64, f64, XY)>,
}

impl Run {
    pub(crate) fn follows(&self, along: f64) -> bool {
        let (Some(first), Some(last)) = (self.points.first(), self.points.last()) else { return false };
        (first.1 - 1e-9..=last.1 + 1e-9).contains(&along)
    }
}

const ALONGSIDE: f64 = std::f64::consts::FRAC_1_SQRT_2;

pub(crate) fn runs(line: &Cut, parts: &[Vec<XY>], strip: Strip, step: f64) -> Vec<Run> {
    let mut out: Vec<Run> = Vec::new();
    for (part, at) in parts.iter().zip(super::fractions(parts)) {
        let mut open = false;
        for (w, f) in part.windows(2).zip(at.windows(2)) {
            let length = distance(w[0], w[1]);
            let steps = (length / step).ceil().clamp(1.0, 1000.0) as usize;
            let spot = |i: usize| {
                let t = i as f64 / steps as f64;
                let p = [w[0][0] + (w[1][0] - w[0][0]) * t, w[0][1] + (w[1][1] - w[0][1]) * t];
                line.project(p).filter(|(_, off)| strip.holds(*off)).map(|(d, _)| (d, f[0] + (f[1] - f[0]) * t, p))
            };
            for i in 0..steps {
                match (spot(i), spot(i + 1)) {
                    (Some(a), Some(b)) if (b.0 - a.0).abs() >= ALONGSIDE * length / steps as f64 && length > 0.0 => {
                        if !open {
                            out.push(Run { points: vec![a] });
                            open = true;
                        }
                        out.last_mut().unwrap().points.push(b);
                    }
                    _ => open = false,
                }
            }
        }
    }
    out
}

pub(crate) fn straightened(points: Vec<XY>) -> Vec<XY> {
    let mut out: Vec<XY> = Vec::new();
    for p in points {
        if let [.., a, b] = out[..] {
            let t = if p[0] == a[0] { 0.0 } else { (b[0] - a[0]) / (p[0] - a[0]) };
            if (0.0..=1.0).contains(&t) && (a[1] + (p[1] - a[1]) * t - b[1]).abs() < 1e-4 {
                out.pop();
            }
        }
        out.push(p);
    }
    out
}

impl Tracer<'_> {
    pub fn common_datum(shown: &[Shown], kinds: &Kinds, ground: Option<Datum>, project: Option<Datum>) -> Option<Datum> {
        let datums = datums_of(shown.iter().filter_map(|s| Some((s, kinds.get(&s.record.kind)?))));
        ground.or_else(|| project.filter(|p| datums.contains_key(p))).or_else(|| most_used(&datums))
    }

    fn levelled(&self, s: &Shown, kind: &Kind) -> bool {
        kind.section.iter().flat_map(|section| elevations(section, kind)).any(|n| matches!(s.record.value(kind, &n), Value::Elevation(_)))
    }

    fn untraced(&self, shown: &Shown, kind: &Kind, at: f64, reason: String) -> Untraced {
        Untraced { thing: shown.id, name: format!("{} {}", self.looks.kind_name(kind), source(shown)), at, reason }
    }

    fn layer(&self, shown: &Shown, kind: &Kind) -> LayerSpec {
        self.looks.look(&kind.kind, View::Section, status_of(&shown.record), &|p| shown.record.effective(p).cloned()).layer
    }

    fn alongside(&self, frame: &Frame, shown: &Shown, kind: &Kind, run: &Run) -> Option<Result<Trace, Untraced>> {
        let r = &shown.record;
        let l = &self.looks;
        let missing = |name: &str| frame.missing(&kind.property_name(name, l.language), &Level::Unknown);
        let ends = |names: &[String], along: f64| frame.level_along(r, kind, names, along);
        let spans: Result<Vec<(f64, f64, f64)>, String> = match kind.section.as_ref()? {
            Section::LineCircle { invert, cover, base, .. } => run
                .points
                .iter()
                .map(|(d, along, at)| {
                    let height = kind.bore(&|n| r.value(kind, n)).map(|bore| bore.height);
                    let low = match (invert, cover) {
                        (Some(invert), _) => ends(invert, *along)?.ok_or_else(|| missing(&invert[0]))?,
                        (None, Some(cover)) => frame.ground_at(*base, self.ground, *at)? - length_of(r, kind, cover).ok_or_else(|| missing(cover))? - height.clone().map_err(|name| missing(&name))?,
                        (None, None) => return Err(l.words("geen hoogte", "no level").to_string()),
                    };
                    Ok((*d, low, low + height.unwrap_or(0.0)))
                })
                .collect(),
            Section::LineBox { bottom, top, height, .. } if self.levelled(shown, kind) => run
                .points
                .iter()
                .map(|(d, along, _)| {
                    let rise = height.as_ref().and_then(|h| length_of(r, kind, h)).filter(|h| *h > 0.0);
                    let (low, high) = (ends(bottom, *along), ends(top, *along));
                    let known = |z: &Result<Option<f64>, String>| z.as_ref().ok().copied().flatten();
                    match (known(&low), known(&high)) {
                        (Some(a), Some(b)) => Ok((*d, a, b)),
                        (Some(a), None) => Ok((*d, a, a + rise.unwrap_or(0.0))),
                        (None, Some(b)) => Ok((*d, b - rise.unwrap_or(0.0), b)),
                        (None, None) => Err(low.err().or(high.err()).unwrap_or_else(|| l.words("geen hoogte", "no level").to_string())),
                    }
                })
                .collect(),
            _ => return None,
        };
        let spans = match spans {
            Ok(s) => s,
            Err(reason) => return Some(Err(self.untraced(shown, kind, run.points[0].0, reason))),
        };
        let low = straightened(spans.iter().map(|(d, z, _)| [*d, *z]).collect());
        let high = straightened(spans.iter().map(|(d, _, z)| [*d, *z]).collect());
        let mut lines = vec![low];
        if spans.iter().any(|(_, a, b)| b > a) {
            let ends = [spans[0], spans[spans.len() - 1]];
            lines.push(high);
            lines.extend(ends.map(|(d, a, b)| vec![[d, a], [d, b]]));
        }
        let (first, last, middle) = (spans[0], spans[spans.len() - 1], spans[spans.len() / 2]);
        let words = named(kind, r, l).unwrap_or_else(|| l.kind_name(kind));
        let from_to = |a: f64, b: f64| if (a - b).abs() < 0.005 { frame.level_text(a) } else { format!("{} – {}", frame.level_text(a), frame.level_text(b)) };
        let words = format!("{words}  {} {}", l.words("BOB", "IL"), if first.0 <= last.0 { from_to(first.1, last.1) } else { from_to(last.1, first.1) });
        Some(Ok(Trace { layer: self.layer(shown, kind), lines, label: Some(([(first.0 + last.0) / 2.0, middle.2.max(middle.1)], words)) }))
    }

    pub fn trace(&self, points: &[XY], near: Nearby) -> (Vec<Trace>, Vec<Untraced>) {
        let line = Cut::new(points);
        let u = self.looks.unit_factor;
        let frame = Frame { datum: self.datum, looks: self.looks };
        let open = self.looks.paper(12.0) / u;
        let (mut traces, mut untraced) = (Vec::new(), Vec::new());
        let mut followed: Vec<(Uuid, Run)> = Vec::new();
        if near.alongside {
            for s in self.shown {
                let (Geometry::Lines(lines), Some(kind)) = (&s.geometry, self.kinds.get(&s.record.kind)) else { continue };
                for run in runs(&line, &plan_parts(lines), near.levelled, u) {
                    match self.datum.and_then(|_| self.alongside(&frame, s, kind, &run)) {
                        Some(Ok(t)) => traces.push(t),
                        Some(Err(why)) => untraced.push(why),
                        None => continue,
                    }
                    followed.push((s.id, run));
                }
            }
        }
        for hit in hits(&line, self.shown, self.kinds, u, &|_| true, &|s, k| if matches!(k.section, Some(Section::PointVertical { .. })) && self.levelled(s, k) { near.levelled } else { near.any }) {
            let (shown, kind) = (hit.shown, hit.kind);
            let is_followed = |run: &Run| match &hit.reached {
                Reached::Crossing(c) | Reached::Mark(Reach::Crossing(c)) => run.follows(c.along),
                _ => true,
            };
            if followed.iter().any(|(id, run)| *id == shown.id && is_followed(run)) {
                continue;
            }
            if self.datum.is_none() {
                let at = match &hit.reached {
                    Reached::Point(v) => v.d,
                    Reached::Spans(s) => s[0].0,
                    Reached::Crossing(c) => c.d,
                    Reached::Mark(Reach::Point(d, _)) => *d,
                    Reached::Mark(Reach::Crossing(c)) => c.d,
                    Reached::Mark(Reach::Spans(s, _)) => s[0].0,
                };
                untraced.push(self.untraced(shown, kind, at, self.looks.words("het maaiveld in de tekening noemt geen peil", "the ground in the drawing names no height datum").to_string()));
                continue;
            }
            let (item, note) = frame.seen(&line, hit, self.ground, open);
            if let Some(n) = note.filter(|n| !n.drawn) {
                untraced.push(self.untraced(shown, kind, n.at, n.reason));
            }
            let Some(item) = item else { continue };
            let lines = item
                .marks
                .into_iter()
                .map(|m| match m {
                    Mark::Line(p) => p,
                    Mark::Closed(mut p) => {
                        p.extend(p.first().copied());
                        p
                    }
                    Mark::Circle(c, r) => (0..=24).map(|i| (i % 24) as f64 / 24.0 * std::f64::consts::TAU).map(|a| [c[0] + r * u * a.cos(), c[1] + r * a.sin()]).collect(),
                })
                .collect();
            traces.push(Trace { layer: self.layer(shown, kind), lines, label: item.label.map(|(at, words, _)| (at, words)) });
        }
        (traces, untraced)
    }
}

#[allow(clippy::too_many_arguments)]
fn render(view: Uuid, spec: &Spec, line: &Cut, frame: Frame, items: Vec<Item>, listed: Vec<Listed>, surface: Option<(Vec<Vec<XY>>, String)>, converted: Option<Converted>) -> Drawn {
    let looks = &frame.looks;
    let u = looks.unit_factor;
    let length = line.length();
    let mut zs: Vec<f64> = items.iter().flat_map(|i| i.marks.iter()).flat_map(|m| match m {
        Mark::Line(p) | Mark::Closed(p) => p.iter().map(|q| q[1]).collect::<Vec<_>>(),
        Mark::Circle(c, r) => vec![c[1] - r, c[1] + r],
    }).collect();
    if frame.datum.is_none() {
        zs.push(0.0);
    }
    zs.extend(surface.iter().flat_map(|(runs, _)| runs.iter().flatten().map(|p| p[1])));
    let (low, high) = zs.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), z| (a.min(*z), b.max(*z)));
    let (low, high) = if low.is_finite() { (low, high.max(low + 1.0)) } else { (0.0, 5.0) };
    let shown_metre = looks.from_metres(1.0);
    let step = nice(((high - low) * shown_metre / 5.0).max(looks.from_metres(looks.paper(8.0) / u))) / shown_metre;
    let zref = if frame.datum.is_some() { (low / step).floor() * step } else { 0.0 };
    let ztop = ((high / step).ceil() * step).max(zref + step);
    let mut pen = Pen { out: Vec::new(), at: spec.at.unwrap_or([0.0, 0.0]), zref, unit: u, view, looks };
    let frame_line = looks.sheet(Sheet::Frame, false);
    let frame_text = looks.sheet(Sheet::Frame, true);
    let tick = looks.paper(1.5);
    let leftmost = items.iter().flat_map(|i| i.marks.iter()).map(|m| match m {
        Mark::Line(p) | Mark::Closed(p) => p.iter().map(|q| q[0]).fold(f64::INFINITY, f64::min),
        Mark::Circle(c, r) => c[0] - r * u,
    }).fold(0.0, f64::min);
    let left = leftmost - looks.paper(8.0);
    let mut drawn = Vec::new();
    let mut free = f64::NEG_INFINITY;
    for item in &items {
        let status = status_of(&item.shown.record);
        let said = |p: &str| Some(item.shown.record.value(item.kind, p));
        let look = looks.look(&item.kind.kind, View::Section, status, &said);
        let label = looks.look(&item.kind.kind, View::Label, status, &said);
        let id = item.shown.id;
        for m in &item.marks {
            match m {
                Mark::Line(p) => pen.line(&look.layer, p.iter().map(|q| pen.xy(*q)).collect(), false, id, "section"),
                Mark::Closed(p) => pen.line(&look.layer, p.iter().map(|q| pen.xy(*q)).collect(), true, id, "section"),
                Mark::Circle(c, r) => {
                    let e = crate::emit::marker(pen.xy(*c), &look.layer.name, r * u, None);
                    pen.put(&look.layer, e, id, "section");
                }
            }
        }
        if item.kind.plan.iter().any(|p| matches!(p, Plan::Hatch)) && !item.hatch.is_empty() {
            let hatch = looks.look(&item.kind.kind, View::Hatch, status, &said);
            for outline in &item.hatch {
                let ring: Vec<XY> = outline.iter().map(|q| pen.xy(*q)).collect();
                let e = super::plan::hatch(&[ring], looks.paper(hatch.paper), &hatch.layer.name);
                pen.put(&hatch.layer, e, id, "section");
            }
        }
        if let Some((at, words, upright)) = &item.label {
            let gap = looks.paper(1.0);
            let p = pen.xy(*at);
            if *upright {
                let x = p[0].max(free);
                let foot = if x > p[0] + gap * 0.1 {
                    let foot = [x, p[1] + gap * 3.0];
                    pen.line(&label.layer, vec![p, foot], false, id, "section");
                    foot
                } else {
                    p
                };
                free = x + looks.paper(label.paper * 1.6);
                pen.text(&label, [x, foot[1] + gap], words, label.paper, std::f64::consts::FRAC_PI_2, LEFT, id, "section");
            } else {
                pen.text(&label, [p[0], p[1] + gap], words, label.paper, 0.0, ABOVE, id, "section");
            }
        }
        drawn.push(json!({"thing": id, "source": source(item.shown), "kind": item.kind.id(), "measured": item.measured}));
    }
    if let Some((runs, _)) = &surface {
        let ground_look = looks.sheet(Sheet::Ground, false);
        let ground_text = looks.sheet(Sheet::Ground, true);
        for run in runs {
            pen.line(&ground_look.layer, run.iter().map(|p| pen.xy(*p)).collect(), false, view, "section-ground");
        }
        if let Some(end) = runs.last().and_then(|r| r.last()) {
            pen.text(&ground_text, { let p = pen.xy(*end); [p[0] + looks.paper(2.0), p[1]] }, looks.words("maaiveld", "ground"), ground_text.paper, 0.0, LEFT, view, "section-ground");
        }
    }
    let base_y = 0.0;
    pen.line(&frame_line.layer, vec![pen.raw([left, base_y]), pen.raw([length, base_y])], false, view, "section-frame");
    if frame.datum.is_none() {
        pen.text(&frame_text, pen.raw([length + looks.paper(2.0), base_y]), looks.words("maaiveld", "ground"), frame_text.paper, 0.0, LEFT, view, "section-frame");
    }
    pen.line(&frame_line.layer, vec![pen.xy([left, zref]), pen.xy([left, ztop])], false, view, "section-frame");
    let mut z = zref;
    while z <= ztop + step * 1e-6 {
        let y = pen.xy([left, z]);
        pen.line(&frame_line.layer, vec![[y[0] - tick, y[1]], y], false, view, "section-frame");
        let words = match frame.datum {
            Some(_) => level(looks.from_metres(z), looks.language),
            None => number(looks.from_metres(z), looks.language),
        };
        pen.text(&frame_text, [y[0] - tick * 1.5, y[1]], &words, frame_text.paper, 0.0, RIGHT, view, "section-frame");
        z += step;
    }
    let chain = nice(length / 8.0);
    let mut d = 0.0;
    while d <= length + chain * 1e-6 {
        let p = pen.raw([d, base_y]);
        pen.line(&frame_line.layer, vec![p, [p[0], p[1] - tick]], false, view, "section-frame");
        pen.text(&frame_text, [p[0], p[1] - tick * 2.5], &number(looks.from_metres(d / u), looks.language), frame_text.paper, 0.0, CENTRE, view, "section-frame");
        d += chain;
    }
    let top_y = (ztop - zref) * u + looks.paper(6.0);
    let cut_text = looks.sheet(Sheet::Cut, true);
    let ends = [(0.0, spec.name.clone()), (length, format!("{}'", spec.name))];
    for (d, letter) in &ends {
        pen.text(&cut_text, pen.raw([*d, top_y]), letter, cut_text.paper, 0.0, CENTRE, view, "section-frame");
    }
    let mut y = base_y - looks.paper(9.0);
    let title = format!("{} {}-{}'   {}", looks.words("DOORSNEDE", "SECTION"), spec.name, spec.name, looks.words("lengte en hoogte op dezelfde schaal", "length and height at the same scale"));
    pen.text(&frame_text, pen.raw([left, y]), &title, TITLE, 0.0, LEFT, view, "section-frame");
    y -= looks.paper(5.0);
    let unit = looks.length_unit();
    let reference = match frame.datum {
        Some(d) => format!("{} {unit} {} {}", looks.words("Hoogtes in", "Levels in"), looks.words("t.o.v.", ""), d.name()).replace("  ", " "),
        None => format!("{} {unit} {}", looks.words("Hoogtes in", "Heights in"), looks.words("boven maaiveld; maaiveldhoogte niet bekend", "above ground; ground level not known")),
    };
    pen.text(&frame_text, pen.raw([left, y]), &reference, frame_text.paper, 0.0, LEFT, view, "section-frame");
    let row = looks.paper(frame_text.paper * 1.7);
    let datums_said = converted.as_ref().map(|c| c.says(&|nl, en| looks.words(nl, en))).unwrap_or_default();
    for words in &datums_said {
        y -= row;
        pen.text(&frame_text, pen.raw([left, y]), words, frame_text.paper, 0.0, LEFT, view, "section-frame");
    }
    let mut standing: BTreeMap<String, usize> = BTreeMap::new();
    for item in items.iter().filter(|i| i.on_ground) {
        *standing.entry(looks.kind_name(item.kind)).or_default() += 1;
    }
    if let Some((_, names)) = surface.as_ref().filter(|_| !standing.is_empty()) {
        y -= row;
        let things = standing.iter().map(|(k, n)| format!("{k} {n}")).collect::<Vec<_>>().join(", ");
        let words = format!("{}: {things}; {} {names}", looks.words("Zonder eigen hoogte, op het maaiveld gezet", "Without a level of their own, set on the ground"), looks.words("maaiveld uit", "ground from"));
        pen.text(&frame_text, pen.raw([left, y]), &words, frame_text.paper, 0.0, LEFT, view, "section-frame");
    }
    let mut out_listed = Vec::new();
    for (heading, drawn_too) in [(looks.words("Niet getekend:", "Not drawn:"), false), (looks.words("Getekend, met onbekende maat:", "Drawn, with a size unknown:"), true)] {
        let group: Vec<&Listed> = listed.iter().filter(|l| l.drawn == drawn_too).collect();
        if group.is_empty() {
            continue;
        }
        y -= row * 1.5;
        pen.text(&frame_text, pen.raw([left, y]), &format!("{heading} {}", group.len()), frame_text.paper, 0.0, LEFT, view, "section-frame");
        for (n, l) in group.iter().enumerate() {
            out_listed.push(json!({"thing": l.shown.id, "source": source(l.shown), "kind": l.kind.id(), "reason": l.reason, "drawn": l.drawn}));
            if n == MOST_LISTED {
                y -= row;
                let more = format!("{} {} {}", looks.words("en nog", "and"), group.len() - MOST_LISTED, looks.words("meer", "more"));
                pen.text(&frame_text, pen.raw([left + looks.paper(3.0), y]), &more, frame_text.paper, 0.0, LEFT, view, "section-frame");
            }
            if n >= MOST_LISTED {
                continue;
            }
            y -= row;
            let words = format!("{} {} ({} {}): {}", looks.kind_name(l.kind), source(l.shown), looks.words("op", "at"), number(looks.from_metres(l.at / u), looks.language), l.reason);
            pen.text(&frame_text, pen.raw([left + looks.paper(3.0), y]), &words, frame_text.paper, 0.0, LEFT, l.shown.id, "section-list");
        }
    }
    let size = [length - left + looks.paper(20.0), top_y - y + looks.paper(4.0)];
    let cut_line = looks.sheet(Sheet::Cut, false);
    let plan = line.points.clone();
    let e = crate::emit::polyline(&plan, false, false, &cut_line.layer.name, 1.0, None);
    pen.out.push((cut_line.layer.clone(), tag(e, view, "section-cut", view)));
    let offset = looks.paper(cut_text.paper * 1.2);
    let (first, last) = (plan[0], plan[plan.len() - 1]);
    let span = distance(first, last).max(1e-9);
    let side = [-(last[1] - first[1]) / span, (last[0] - first[0]) / span];
    for (end, inward, letter) in [(plan[0], plan[1], &ends[0].1), (plan[plan.len() - 1], plan[plan.len() - 2], &ends[1].1)] {
        let len = distance(end, inward).max(1e-9);
        let out = [(end[0] - inward[0]) / len, (end[1] - inward[1]) / len];
        let tip = [end[0] + side[0] * looks.paper(6.0), end[1] + side[1] * looks.paper(6.0)];
        let (back, wide) = (looks.paper(1.6), looks.paper(0.7));
        let barb = |s: f64| [tip[0] - side[0] * back + out[0] * wide * s, tip[1] - side[1] * back + out[1] * wide * s];
        let arrow = crate::emit::polyline(&[end, tip, barb(1.0), barb(-1.0), tip], false, false, &cut_line.layer.name, 1.0, None);
        pen.out.push((cut_line.layer.clone(), tag(arrow, view, "section-cut", view)));
        let mut t = crate::emit::text([end[0] + out[0] * offset, end[1] + out[1] * offset], letter, looks.paper(cut_text.paper), 0.0, &cut_text.layer.name, None);
        if cut_text.paper < TITLE {
            crate::tekenblad::text_pen(&mut t, cut_text.paper);
        }
        pen.out.push((cut_text.layer.clone(), tag(t, view, "section-cut", view)));
    }
    let report = json!({
        "name": spec.name,
        "datum": frame.datum.map(|d| d.to_string()),
        "relative": frame.datum.is_none(),
        "datums": converted.as_ref().map(Converted::json),
        "datums_said": datums_said,
        "length": length,
        "zref": zref,
        "ztop": ztop,
        "unit_factor": u,
        "at": pen.at,
        "size": size,
        "top": top_y,
        "bottom": y,
        "left": left,
        "drawn": drawn,
        "listed": out_listed,
        "ground": surface.as_ref().map(|(runs, names)| json!({"names": names, "runs": runs})),
    });
    Drawn { entities: pen.out, report, things: Vec::new() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cut_through_a_courtyard_leaves_it_open() {
        let line = Cut::new(&[[-5.0, 10.0], [45.0, 10.0]]);
        let outer = vec![[0.0, 0.0], [40.0, 0.0], [40.0, 20.0], [0.0, 20.0]];
        let hole = vec![[10.0, 5.0], [30.0, 5.0], [30.0, 15.0], [10.0, 15.0]];
        let spans = line.intervals(&[outer, hole]);
        assert_eq!(spans.len(), 2, "{spans:?}");
        assert!((spans[0].0 - 5.0).abs() < 1e-9 && (spans[0].1 - 15.0).abs() < 1e-9, "{spans:?}");
        assert!((spans[1].0 - 35.0).abs() < 1e-9 && (spans[1].1 - 45.0).abs() < 1e-9, "{spans:?}");
    }

    #[test]
    fn a_bent_cut_line_measures_along_itself() {
        let line = Cut::new(&[[0.0, 0.0], [10.0, 0.0], [10.0, 10.0]]);
        let (d, off) = line.project([11.0, 4.0]).unwrap();
        assert!((d - 14.0).abs() < 1e-9 && (off - 1.0).abs() < 1e-9);
        assert!(line.project([-1.0, 0.0]).is_none());
        let crossed = line.crossings(&[vec![[5.0, -1.0], [5.0, 1.0], [15.0, 5.0]]]);
        assert_eq!(crossed.len(), 2, "{crossed:?}");
        assert!((crossed[0].0 - 5.0).abs() < 1e-9);
    }
}
