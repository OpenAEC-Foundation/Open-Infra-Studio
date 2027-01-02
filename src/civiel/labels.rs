use std::collections::{HashMap, HashSet};
use std::f64::consts::FRAC_PI_2;

use ocs_plugin_api::host::codec::entities::{TextHorizontalAlignment, TextVerticalAlignment};
use ocs_plugin_api::host::codec::{CadDocument, EntityType, Handle, Vector3};
use ocs_plugin_api::host::{ExtendedDataRecord, XDataValue};
use serde::{Deserialize, Serialize};

use super::as_profiel::{design_z, Alignment, Pvi, Seg};
use super::bladen::aligned;
use super::stationing::Stationing;
use super::{api, data_value, record, station, CivielOptions, Ctx};
use crate::bridge;
use crate::gis::crs::XY;
use crate::lang::{tr, DecimalMark};
use crate::nlcs::{Element, LayerSpec};
use crate::object_data::value;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Style {
    pub tekst_mm: f64,
    pub decimalen: Decimals,
    pub stationering: StationStyle,
    pub bogen: CurveStyle,
    pub pvi: PviStyle,
    pub hellingen: LayerOnly,
    pub hoogtes: SpotStyle,
    pub afschot: SlopeStyle,
    pub punten: PointStyle,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Decimals {
    pub hoogte: usize,
    pub station: usize,
    pub helling: usize,
    pub straal: usize,
    pub lengte: usize,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct StationStyle {
    pub klein_m: f64,
    pub groot_m: f64,
    pub formaat: String,
    pub voorvoegsel: String,
    pub laag: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CurveStyle {
    pub voorvoegsel_straal: String,
    pub voorvoegsel_lengte: String,
    pub laag: String,
    pub laag_punten: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PviStyle {
    pub voorvoegsel: String,
    pub laag: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LayerOnly {
    pub laag: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SpotStyle {
    pub voorvoegsel: String,
    pub raster_m: f64,
    pub laag: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SlopeStyle {
    pub raster_m: f64,
    pub pijl_mm: f64,
    pub min_procent: f64,
    pub laag: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PointStyle {
    pub naam: bool,
    pub hoogte: bool,
    pub code: bool,
    pub laag: String,
}

impl Default for Style {
    fn default() -> Self {
        Style {
            tekst_mm: 1.8,
            decimalen: Decimals::default(),
            stationering: StationStyle::default(),
            bogen: CurveStyle::default(),
            pvi: PviStyle::default(),
            hellingen: LayerOnly { laag: "AM AS".into() },
            hoogtes: SpotStyle::default(),
            afschot: SlopeStyle::default(),
            punten: PointStyle::default(),
        }
    }
}

impl Default for Decimals {
    fn default() -> Self {
        Decimals { hoogte: 2, station: 2, helling: 2, straal: 2, lengte: 2 }
    }
}

impl Default for StationStyle {
    fn default() -> Self {
        StationStyle { klein_m: 20.0, groot_m: 100.0, formaat: "station".into(), voorvoegsel: String::new(), laag: "AM KILOMETRERING".into() }
    }
}

impl Default for CurveStyle {
    fn default() -> Self {
        CurveStyle { voorvoegsel_straal: "R = ".into(), voorvoegsel_lengte: "L = ".into(), laag: "AM AS".into(), laag_punten: "AM TANGENTPUNT".into() }
    }
}

impl Default for PviStyle {
    fn default() -> Self {
        PviStyle { voorvoegsel: "PVI ".into(), laag: "AM AS".into() }
    }
}

impl Default for LayerOnly {
    fn default() -> Self {
        LayerOnly { laag: "AM AS".into() }
    }
}

impl Default for SpotStyle {
    fn default() -> Self {
        SpotStyle { voorvoegsel: String::new(), raster_m: 20.0, laag: "ZZ HOOGTELABEL".into() }
    }
}

impl Default for SlopeStyle {
    fn default() -> Self {
        SlopeStyle { raster_m: 20.0, pijl_mm: 8.0, min_procent: 0.1, laag: "ZZ AANPIJLING".into() }
    }
}

impl Default for PointStyle {
    fn default() -> Self {
        PointStyle { naam: true, hoogte: true, code: true, laag: "OG HOOGTEPUNT".into() }
    }
}

pub fn style_path() -> std::path::PathBuf {
    crate::gis::servers::config_dir().join("labels.json")
}

pub fn style() -> Result<Style, String> {
    let path = style_path();
    match std::fs::read_to_string(&path) {
        Ok(t) => serde_json::from_str(&t).map_err(|e| format!("{}: {e}", path.display())),
        Err(_) => {
            let s = Style::default();
            if let Some(dir) = path.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            let _ = std::fs::write(&path, serde_json::to_string_pretty(&s).unwrap_or_default());
            Ok(s)
        }
    }
}

fn layer(ctx: &Ctx, spec: &str, el: Element) -> Result<LayerSpec, String> {
    let (g, o) = spec.trim().split_once([' ', '-', '/']).ok_or_else(|| crate::lang::tr_format!("labels.json: laag '{spec}' moet 'GROEP OBJECT' zijn, bijv. 'AM KILOMETRERING'", "labels.json: layer '{spec}' must be 'GROUP OBJECT', e.g. 'AM KILOMETRERING'"))?;
    ctx.layer(g.trim(), o.trim(), el)
}

pub fn num(v: f64, decimals: usize) -> String {
    format!("{v:.decimals$}").with_decimal_mark()
}

pub fn height(v: f64, decimals: usize) -> String {
    format!("{v:+.decimals$}").with_decimal_mark()
}

fn station_label(stations: &Stationing, s: f64, without_equations: f64, style: &StationStyle, decimals: usize) -> String {
    let finest = if style.formaat.eq_ignore_ascii_case("hectometer") {
        100.0
    } else if decimals == 0 {
        1.0
    } else {
        0.01
    };
    stations.numbered(s, without_equations, finest, |number| station_text(number, style, decimals))
}

pub fn station_text(m: f64, s: &StationStyle, decimals: usize) -> String {
    let body = if s.formaat.eq_ignore_ascii_case("hectometer") {
        num(m / 1000.0, 1)
    } else if decimals == 0 || (m - m.round()).abs() < 0.005 {
        station(m.round())
    } else {
        station(m)
    };
    format!("{}{body}", s.voorvoegsel)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    Stationering,
    Bogen,
    Pvi,
    Hellingen,
    Hoogtes,
    Afschot,
    Punten,
}

impl Kind {
    pub const ALL: [Kind; 7] = [Kind::Stationering, Kind::Bogen, Kind::Pvi, Kind::Hellingen, Kind::Hoogtes, Kind::Afschot, Kind::Punten];

    pub fn code(self) -> &'static str {
        match self {
            Kind::Stationering => "stationering",
            Kind::Bogen => "bogen",
            Kind::Pvi => "pvi",
            Kind::Hellingen => "hellingen",
            Kind::Hoogtes => "hoogtes",
            Kind::Afschot => "afschot",
            Kind::Punten => "punten",
        }
    }

    pub fn parse(s: &str) -> Option<Kind> {
        let s = s.trim().to_ascii_lowercase();
        Some(match s.as_str() {
            "stationering" | "station" | "hectometrering" | "km" => Kind::Stationering,
            "bogen" | "boog" | "boogdata" | "curves" => Kind::Bogen,
            "pvi" | "pvis" | "verticale_bogen" => Kind::Pvi,
            "hellingen" | "helling" | "grades" => Kind::Hellingen,
            "hoogtes" | "hoogte" | "hoogtepunten" | "spot" => Kind::Hoogtes,
            "afschot" | "hellingpijlen" | "pijlen" => Kind::Afschot,
            "punten" | "punt" | "puntlabels" => Kind::Punten,
            _ => return None,
        })
    }

    pub fn list(s: &str) -> Result<Vec<Kind>, String> {
        if s.trim().eq_ignore_ascii_case("alles") {
            return Ok(Kind::ALL.to_vec());
        }
        s.split([';', ',']).filter(|t| !t.trim().is_empty()).map(|t| Kind::parse(t).ok_or_else(|| {
                let all = Kind::ALL.map(Kind::code).join(", ");
                crate::lang::tr_format!("SOORT: onbekend '{t}'; kies {all}", "SOORT: unknown '{t}'; choose {all}")
            }))
            .collect()
    }
}

fn key(kind: Kind, bron: &str, variant: &str) -> String {
    if variant.is_empty() {
        format!("{} {bron}", kind.code())
    } else {
        format!("{} {bron} {variant}", kind.code())
    }
}

fn parse_key(k: &str) -> Option<(Kind, String, String)> {
    let mut p = k.splitn(3, ' ');
    let kind = Kind::parse(p.next()?)?;
    let bron = p.next()?.to_string();
    Some((kind, bron, p.next().unwrap_or("").to_string()))
}

pub fn fingerprint(values: &[f64], texts: &[String]) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    let mut eat = |b: &[u8]| {
        for x in b {
            h ^= *x as u64;
            h = h.wrapping_mul(0x0100_0000_01b3);
        }
    };
    for v in values {
        eat(&((v * 1000.0).round() as i64).to_le_bytes());
    }
    for t in texts {
        eat(t.as_bytes());
        eat(&[0]);
    }
    format!("{h:016x}")
}

pub fn shape_fingerprint(e: &EntityType) -> String {
    fingerprint(&shape(e), &[])
}

fn shape(e: &EntityType) -> Vec<f64> {
    let mut v: Vec<f64> = Vec::new();
    match e {
        EntityType::LwPolyline(l) => {
            for p in &l.vertices {
                v.extend([p.location.x, p.location.y, p.bulge]);
            }
        }
        EntityType::Point(p) => v.extend([p.location.x, p.location.y, p.location.z]),
        EntityType::Line(l) => v.extend([l.start.x, l.start.y, l.start.z, l.end.x, l.end.y, l.end.z]),
        EntityType::Arc(a) => v.extend([a.center.x, a.center.y, a.radius, a.start_angle, a.end_angle]),
        other => {
            if let Some(al) = Alignment::from_entity(other) {
                let len = al.length();
                for i in 0..=64 {
                    let (p, _) = al.at(len * i as f64 / 64.0);
                    v.extend(p);
                }
            }
        }
    }
    v
}

pub fn entity_fingerprint(e: &EntityType) -> String {
    let texts: Vec<String> = e
        .common()
        .extended_data
        .get_record(bridge::XDATA_APP)
        .map(|r| {
            r.values
                .iter()
                .filter_map(|x| match x {
                    XDataValue::String(s) => Some(s.clone()),
                    _ => None,
                })
                .collect()
        })
        .unwrap_or_default();
    fingerprint(&shape(e), &texts)
}

fn source_fingerprint(doc: &CadDocument, kind: Kind, e: &EntityType) -> String {
    let of_the_line = entity_fingerprint(e);
    let stations = match kind {
        Kind::Pvi => profile_map(doc, e).ok().map(|map| map.stations),
        Kind::Stationering | Kind::Bogen => Alignment::from_entity(e).map(|al| al.stationing(1.0)),
        _ => None,
    };
    let equations = stations.map(|stations| stations.listed()).unwrap_or_default();
    if equations.is_empty() { of_the_line } else { fingerprint(&[], &[of_the_line, serde_json::Value::from(equations).to_string()]) }
}

fn surface_of(doc: &CadDocument, status: char, spots: &[XY]) -> Result<Option<super::terrein::Tin>, String> {
    if status == 'N' {
        return super::terrein::Tin::design(doc);
    }
    let scope = if spots.is_empty() {
        super::levering::Scope::All
    } else {
        let b = spots.iter().fold([f64::MAX, f64::MAX, f64::MIN, f64::MIN], |b, p| [b[0].min(p[0]), b[1].min(p[1]), b[2].max(p[0]), b[3].max(p[1])]);
        super::levering::Scope::Area(b)
    };
    let Some(mut c) = super::levering::surface(doc, status, scope)? else { return Ok(None) };
    if spots.is_empty() {
        c.check_all()?;
    } else {
        c.check_at(spots)?;
    }
    Ok(Some(c.tin))
}

pub(crate) fn tin_fingerprint(t: &super::terrein::Tin) -> String {
    let mut v = Vec::with_capacity(t.points.len() * 3 + 1);
    v.push(t.triangles.len() as f64);
    for p in &t.points {
        v.extend(p);
    }
    let reference = &t.reference;
    if reference.known() {
        fingerprint(&v, &[reference.datum.clone(), reference.system.clone()])
    } else {
        fingerprint(&v, &[])
    }
}

fn hex(h: Handle) -> String {
    api::handle_text(h)
}

struct Group {
    key: String,
    ents: Vec<(LayerSpec, EntityType)>,
}

struct Painter<'a> {
    ctx: &'a Ctx,
    style: &'a Style,
}

impl Painter<'_> {
    fn mm(&self) -> f64 {
        self.style.tekst_mm.max(0.5)
    }

    fn line(&self, a: XY, b: XY, spec: &LayerSpec, d: &ExtendedDataRecord) -> EntityType {
        crate::emit::polylines(&[(vec![a, b], false)], &spec.name, self.ctx.k, Some(d)).remove(0)
    }

    fn text(&self, at: XY, value: &str, rot: f64, spec: &LayerSpec, d: &ExtendedDataRecord, h: TextHorizontalAlignment) -> EntityType {
        aligned(self.ctx.text(at, value, self.mm(), rot, spec, Some(d)), h, TextVerticalAlignment::Middle)
    }

    fn outward(&self, at: XY, value: &str, rot: f64, spec: &LayerSpec, d: &ExtendedDataRecord) -> EntityType {
        let r = crate::emit::readable(rot);
        let flipped = (r - rot.rem_euclid(std::f64::consts::TAU)).abs() > 1e-6;
        let h = if flipped { TextHorizontalAlignment::Right } else { TextHorizontalAlignment::Left };
        self.text(at, value, r, spec, d, h)
    }

    fn stationing(&self, al: &Alignment, d: &ExtendedDataRecord) -> Result<Vec<(LayerSpec, EntityType)>, String> {
        let (f, k) = (self.ctx.f, self.ctx.k);
        let st = &self.style.stationering;
        let g = layer(self.ctx, &st.laag, Element::G)?;
        let t = layer(self.ctx, &st.laag, Element::T)?;
        let small = st.klein_m.max(1.0) * f;
        let big = st.groot_m.max(st.klein_m.max(1.0)) * f;
        let stations = al.stationing(f);
        let mut out = Vec::new();
        for (s, number) in stations.rounds(small) {
            let is_big = ((number * f / big).round() * big - number * f).abs() < 1e-6 * f.max(1.0);
            let (p, dir) = al.at(s);
            let nrm = [-dir.sin(), dir.cos()];
            let half = if is_big { 2.5 } else { 1.2 } * k;
            out.push((g.clone(), self.line([p[0] - nrm[0] * half, p[1] - nrm[1] * half], [p[0] + nrm[0] * half, p[1] + nrm[1] * half], &g, d)));
            if is_big {
                let at = [p[0] + nrm[0] * (half + 1.0 * k), p[1] + nrm[1] * (half + 1.0 * k)];
                out.push((t.clone(), self.outward(at, &station_label(&stations, s / f, number, st, 0), dir + FRAC_PI_2, &t, d)));
            }
        }
        Ok(out)
    }

    fn curves(&self, al: &Alignment, d: &ExtendedDataRecord) -> Result<Vec<(LayerSpec, EntityType)>, String> {
        let (f, k) = (self.ctx.f, self.ctx.k);
        let cs = &self.style.bogen;
        let dec = &self.style.decimalen;
        let pg = layer(self.ctx, &cs.laag_punten, Element::G)?;
        let pt = layer(self.ctx, &cs.laag_punten, Element::T)?;
        let tt = layer(self.ctx, &cs.laag, Element::T)?;
        let stations = al.stationing(f);
        let mut out = Vec::new();
        for m in al.marks() {
            if !matches!(m.code, "BB" | "EB" | "OB" | "HP") {
                continue;
            }
            let (p, dir) = al.at(m.s);
            let nrm = [-dir.sin(), dir.cos()];
            let half = 4.0 * k;
            out.push((pg.clone(), self.line([p[0] - nrm[0] * half, p[1] - nrm[1] * half], [p[0] + nrm[0] * half, p[1] + nrm[1] * half], &pg, d)));
            let at = [p[0] - nrm[0] * (half + 1.0 * k), p[1] - nrm[1] * (half + 1.0 * k)];
            let label = format!("{} {}", m.code, station_label(&stations, m.s / f, al.start + m.s / f, &self.style.stationering, dec.station));
            out.push((pt.clone(), self.outward(at, &label, dir - FRAC_PI_2, &pt, d)));
        }
        let mut run = 0.0;
        for seg in &al.segs {
            let l = seg.length();
            match seg {
                Seg::Line { .. } => {}
                Seg::Spiral { k0, k1, .. } => {
                    let (p, dir) = al.at(run + l / 2.0);
                    let nrm = [-dir.sin(), dir.cos()];
                    let side = if k1.abs() >= k0.abs() { k1.signum() } else { k0.signum() };
                    let rot = crate::emit::readable(dir);
                    let aa = seg.spiral_a().unwrap_or(0.0);
                    for (i, text) in [format!("A {}", num(aa / f, dec.straal)), format!("{}{}", cs.voorvoegsel_lengte, num(l / f, dec.lengte))].iter().enumerate() {
                        let off = (3.0 + 3.2 * i as f64) * k * side;
                        out.push((tt.clone(), self.text([p[0] + nrm[0] * off, p[1] + nrm[1] * off], text, rot, &tt, d, TextHorizontalAlignment::Center)));
                    }
                }
                Seg::Arc { r, sweep, .. } => {
                    let (p, dir) = al.at(run + l / 2.0);
                    let nrm = [-dir.sin(), dir.cos()];
                    let side = sweep.signum();
                    let rot = crate::emit::readable(dir);
                    for (i, text) in [format!("{}{}", cs.voorvoegsel_straal, num(r / f, dec.straal)), format!("{}{}", cs.voorvoegsel_lengte, num(l / f, dec.lengte))].iter().enumerate() {
                        let off = (3.0 + 3.2 * i as f64) * k * side;
                        out.push((tt.clone(), self.text([p[0] + nrm[0] * off, p[1] + nrm[1] * off], text, rot, &tt, d, TextHorizontalAlignment::Center)));
                    }
                }
            }
            run += l;
        }
        Ok(out)
    }

    fn pvis(&self, map: &ProfileMap, base: &[(&str, String)]) -> Result<Vec<(LayerSpec, EntityType)>, String> {
        let k = self.ctx.k;
        let ps = &self.style.pvi;
        let dec = &self.style.decimalen;
        let g = layer(self.ctx, &ps.laag, Element::G)?;
        let t = layer(self.ctx, &ps.laag, Element::T)?;
        let p = &map.pvis;
        let mut out = Vec::new();
        for (j, q) in p.iter().enumerate() {
            let tip = map.to(q.s, q.z);
            let on = map.to(q.s, design_z(p, q.s));
            let placed = |part: &str, at: XY| placed(base, map, part, &[q.s], at);
            out.extend(crate::emit::markers(&[tip], &g.name, 0.8 * k, Some(&placed(POINT, tip))).into_iter().map(|e| (g.clone(), e)));
            let top = [tip[0], tip[1].max(on[1]) + 4.0 * k];
            out.push((g.clone(), self.line([on[0], on[1].min(tip[1])], top, &g, &record(base))));
            let label = format!("{}{} {}", ps.voorvoegsel, station_label(&map.stations, q.s, map.start + q.s, &self.style.stationering, dec.station), height(q.z, dec.hoogte));
            let at = [top[0] - 1.2 * k, top[1] + 1.0 * k];
            out.push((t.clone(), self.text(at, &label, FRAC_PI_2, &t, &placed(HEIGHT, at), TextHorizontalAlignment::Left)));
            if q.l > 0.0 && j > 0 && j + 1 < p.len() {
                let (g1, g2) = (grade(&p[j - 1], q), grade(q, &p[j + 1]));
                let dg = (g2 - g1).abs();
                if dg > 1e-9 {
                    let kind = if g2 < g1 { tr("topboog", "crest curve") } else { tr("voetboog", "sag curve") };
                    let curve = format!("{kind} R {} L {}", num(q.l / dg, 0), num(q.l, dec.lengte.min(1)));
                    let at = [top[0] + 1.6 * k, top[1] + 1.0 * k];
                    out.push((t.clone(), self.text(at, &curve, FRAC_PI_2, &t, &placed("curve", at), TextHorizontalAlignment::Left)));
                }
            }
        }
        Ok(out)
    }

    fn grades(&self, map: &ProfileMap, base: &[(&str, String)]) -> Result<Vec<(LayerSpec, EntityType)>, String> {
        let k = self.ctx.k;
        let t = layer(self.ctx, &self.style.hellingen.laag, Element::T)?;
        let p = &map.pvis;
        let mut out = Vec::new();
        for w in p.windows(2) {
            let gr = grade(&w[0], &w[1]);
            let (a, b) = (w[0].s + w[0].l / 2.0, w[1].s - w[1].l / 2.0);
            let mid = (a + b) / 2.0;
            let ang = (gr * map.v).atan();
            let q = map.to(mid, design_z(p, mid));
            let at = [q[0] - ang.sin() * 2.5 * k, q[1] + ang.cos() * 2.5 * k];
            out.push((t.clone(), self.text(at, &format!("{} %", height(gr * 100.0, self.style.decimalen.helling)), ang, &t, &placed(base, map, "grade", &[w[0].s, w[1].s], at), TextHorizontalAlignment::Center)));
        }
        Ok(out)
    }

    fn spot(&self, at: XY, z: f64, base: &[(&str, String)]) -> Result<Vec<(LayerSpec, EntityType)>, String> {
        let k = self.ctx.k;
        let sp = &self.style.hoogtes;
        let g = layer(self.ctx, &sp.laag, Element::S)?;
        let t = layer(self.ctx, &sp.laag, Element::T)?;
        let mut pairs = base.to_vec();
        pairs.push(("plek", format!("{:.3},{:.3}", at[0], at[1])));
        let d = record(&pairs);
        let arm = 0.8 * k;
        Ok(vec![
            (g.clone(), self.line([at[0] - arm, at[1]], [at[0] + arm, at[1]], &g, &d)),
            (g.clone(), self.line([at[0], at[1] - arm], [at[0], at[1] + arm], &g, &d)),
            (t.clone(), self.text([at[0] + 1.2 * k, at[1] + 1.2 * k], &format!("{}{}", sp.voorvoegsel, height(z, self.style.decimalen.hoogte)), 0.0, &t, &d, TextHorizontalAlignment::Left)),
        ])
    }

    fn slope(&self, at: XY, gx: f64, gy: f64, d: &ExtendedDataRecord) -> Result<Vec<(LayerSpec, EntityType)>, String> {
        let k = self.ctx.k;
        let sl = &self.style.afschot;
        let g = layer(self.ctx, &sl.laag, Element::G)?;
        let t = layer(self.ctx, &sl.laag, Element::T)?;
        let s = gx.hypot(gy);
        let u = [-gx / s, -gy / s];
        let half = sl.pijl_mm.max(2.0) * k / 2.0;
        let (a, b) = ([at[0] - u[0] * half, at[1] - u[1] * half], [at[0] + u[0] * half, at[1] + u[1] * half]);
        let head = 1.5 * k;
        let ang = u[1].atan2(u[0]);
        let wing = |da: f64| [b[0] - head * (ang + da).cos(), b[1] - head * (ang + da).sin()];
        let mut out = vec![(g.clone(), self.line(a, b, &g, d))];
        out.push((g.clone(), crate::emit::polylines(&[(vec![wing(0.4), b, wing(-0.4)], false)], &g.name, k, Some(d)).remove(0)));
        let nrm = [-u[1], u[0]];
        let tat = [at[0] + nrm[0] * 1.6 * k, at[1] + nrm[1] * 1.6 * k];
        out.push((t.clone(), self.text(tat, &format!("{} %", num(s * 100.0, 1)), crate::emit::readable(ang), &t, d, TextHorizontalAlignment::Center)));
        Ok(out)
    }

    fn point(&self, e: &EntityType, d: &ExtendedDataRecord) -> Result<Vec<(LayerSpec, EntityType)>, String> {
        let k = self.ctx.k;
        let ps = &self.style.punten;
        let t = layer(self.ctx, &ps.laag, Element::T)?;
        let Some(p) = crate::object_data::DrawingPoint::read(e) else { return Ok(Vec::new()) };
        let at = p.xy;
        let mut rows: Vec<String> = Vec::new();
        if ps.naam {
            rows.extend(p.number.map(str::to_owned));
        }
        if ps.hoogte {
            rows.extend(p.height_m(self.ctx.f).map(|z| height(z, self.style.decimalen.hoogte)));
        }
        if ps.code {
            rows.extend(p.code.filter(|c| !c.is_empty()).map(str::to_owned));
        }
        Ok(rows
            .iter()
            .enumerate()
            .map(|(i, r)| (t.clone(), self.text([at[0] + 1.2 * k, at[1] + 1.4 * k - i as f64 * 2.7 * k], r, 0.0, &t, d, TextHorizontalAlignment::Left)))
            .collect())
    }
}

fn grade(a: &Pvi, b: &Pvi) -> f64 {
    (b.z - a.z) / (b.s - a.s).max(1e-9)
}

#[derive(Clone, Copy)]
struct ProfileScale {
    origin: XY,
    level: f64,
    per_metre: f64,
}

impl ProfileScale {
    fn redrawn_as(&self, now: &ProfileScale) -> XY {
        let same_exaggeration = (self.per_metre - now.per_metre).abs() < 1e-9 * self.per_metre.abs();
        let other_level = if same_exaggeration { (self.level - now.level) * now.per_metre } else { 0.0 };
        [now.origin[0] - self.origin[0], now.origin[1] - self.origin[1] + other_level]
    }
}

#[derive(Clone)]
struct ProfileMap {
    pvis: Vec<Pvi>,
    x_nul: f64,
    y_basis: f64,
    basis: f64,
    v: f64,
    f: f64,
    start: f64,
    stations: Stationing,
    shift: XY,
    frame: Option<[f64; 4]>,
}

impl ProfileMap {
    fn to(&self, s: f64, z: f64) -> XY {
        [self.x_nul + s * self.f + self.shift[0], self.y_basis + (z - self.basis) * self.v * self.f + self.shift[1]]
    }

    fn scale(&self) -> ProfileScale {
        ProfileScale { origin: [self.x_nul + self.shift[0], self.y_basis + self.shift[1]], level: self.basis, per_metre: self.v * self.f }
    }

    fn from(&self, at: XY) -> (f64, f64) {
        ((at[0] - self.shift[0] - self.x_nul) / self.f, self.basis + (at[1] - self.shift[1] - self.y_basis) / (self.v * self.f))
    }
}

fn profile_map(doc: &CadDocument, design: &EntityType) -> Result<ProfileMap, String> {
    let pvis = super::as_profiel::design_of(design)?;
    let axis = data_value(design, "as").unwrap_or_default();
    let of_axis = |e: &EntityType| match data_value(design, "as_handle").and_then(|h| super::api::parse_handle(&h).ok()) {
        Some(h) => super::as_profiel::made_for(e, h, &axis),
        None => data_value(e, "as").unwrap_or_default() == axis,
    };
    let frame = doc
        .model_space_entities()
        .filter(|e| data_value(e, "lengteprofiel").is_some() && of_axis(e))
        .last()
        .ok_or_else(|| crate::lang::tr_format!("geen lengteprofiel van {axis} gevonden: maak er eerst een (CIV_LONG_PROFILE)", "no long profile of {axis} found: make one first (CIV_LONG_PROFILE)"))?;
    let get = |k: &str| data_value(frame, k).and_then(|v| v.parse::<f64>().ok()).ok_or_else(|| crate::lang::tr_format!("het lengteprofiel mist '{k}'", "the long profile lacks '{k}'"));
    let (f, start) = (get("eenheid")?, get("beginstation")?);
    let stations = Stationing::of_section(doc, frame, f, start);
    let mut map = ProfileMap { x_nul: get("x_nul")?, y_basis: get("y_basis")?, basis: get("basis")?, v: get("overhoging")?, f, start, stations, pvis, shift: [0.0, 0.0], frame: super::as_profiel::long_section(frame) };
    if let EntityType::LwPolyline(l) = design {
        if let Some(first) = l.vertices.first() {
            let s0 = map.pvis[0].s;
            let at = map.to(s0, design_z(&map.pvis, s0));
            map.shift = [first.location.x - at[0], first.location.y - at[1]];
        }
    }
    Ok(map)
}

fn grid(t: &super::terrein::Tin, step: f64) -> Vec<XY> {
    let b = t.points.iter().fold([f64::MAX, f64::MAX, f64::MIN, f64::MIN], |b, p| [b[0].min(p[0]), b[1].min(p[1]), b[2].max(p[0]), b[3].max(p[1])]);
    let mut out = Vec::new();
    let mut x = (b[0] / step).ceil() * step;
    while x <= b[2] {
        let mut y = (b[1] / step).ceil() * step;
        while y <= b[3] {
            out.push([x, y]);
            y += step;
        }
        x += step;
    }
    out
}

fn gradient(t: &super::terrein::Tin, p: XY, h: f64) -> Option<(f64, f64)> {
    let (e, w) = (t.height([p[0] + h, p[1]])?, t.height([p[0] - h, p[1]])?);
    let (n, s) = (t.height([p[0], p[1] + h])?, t.height([p[0], p[1] - h])?);
    Some(((e - w) / (2.0 * h), (n - s) / (2.0 * h)))
}

#[derive(Clone, Debug, Default)]
struct TinParams {
    spots: Vec<XY>,
    raster: Option<f64>,
}

fn tin_groups(p: &Painter, kind: Kind, status: char, tin: &super::terrein::Tin, params: &TinParams, variant: &str) -> Result<Group, String> {
    let f = p.ctx.f;
    let bron = format!("tin:{status}");
    let fp = tin_fingerprint(tin);
    let mut base: Vec<(&str, String)> = vec![("label", kind.code().to_string()), ("bron", bron.clone()), ("vingerafdruk", fp)];
    if let Some(r) = params.raster {
        base.push(("raster", format!("{r}")));
    }
    let mut ents = Vec::new();
    match kind {
        Kind::Hoogtes => {
            let spots = match params.raster {
                Some(r) => grid(tin, r * f),
                None => params.spots.clone(),
            };
            if spots.len() > 20_000 {
                let n = spots.len();
                return Err(crate::lang::tr_format!("{n} hoogtepunten is te veel: kies een groter raster", "{n} spot heights is too many: choose a larger grid"));
            }
            for at in spots {
                if let Some(z) = tin.height(at) {
                    ents.extend(p.spot(at, z / f, &base)?);
                }
            }
        }
        Kind::Afschot => {
            let r = params.raster.unwrap_or(p.style.afschot.raster_m) * f;
            let pts = grid(tin, r);
            if pts.len() > 20_000 {
                let n = pts.len();
                return Err(crate::lang::tr_format!("{n} hellingpijlen is te veel: kies een groter raster", "{n} slope arrows is too many: choose a larger grid"));
            }
            let d = record(&base);
            let h = (r / 4.0).min(1.0 * f).max(0.01 * f);
            for at in pts {
                if let Some((gx, gy)) = gradient(tin, at, h) {
                    if gx.hypot(gy) * 100.0 >= p.style.afschot.min_procent {
                        ents.extend(p.slope(at, gx, gy, &d)?);
                    }
                }
            }
        }
        _ => {}
    }
    Ok(Group { key: key(kind, &bron, variant), ents })
}

fn entity_group(p: &Painter, doc: &CadDocument, kind: Kind, e: &EntityType) -> Result<Group, String> {
    let bron = hex(e.common().handle);
    let base = [("label", kind.code().to_string()), ("bron", bron.clone()), ("vingerafdruk", source_fingerprint(doc, kind, e))];
    let d = record(&base);
    let ents = match kind {
        Kind::Stationering | Kind::Bogen => {
            let al = Alignment::from_entity(e).ok_or(tr("de bron is geen as", "the source is no alignment"))?;
            if kind == Kind::Stationering {
                p.stationing(&al, &d)?
            } else {
                p.curves(&al, &d)?
            }
        }
        Kind::Pvi | Kind::Hellingen => {
            let map = profile_map(doc, e)?;
            if kind == Kind::Pvi {
                p.pvis(&map, &base)?
            } else {
                p.grades(&map, &base)?
            }
        }
        Kind::Punten => p.point(e, &d)?,
        Kind::Hoogtes | Kind::Afschot => Vec::new(),
    };
    Ok(Group { key: key(kind, &bron, ""), ents })
}

fn circle(e: &EntityType) -> Option<XY> {
    match e {
        EntityType::Circle(c) => Some([c.center.x, c.center.y]),
        _ => None,
    }
}

fn words(e: &EntityType) -> Option<(&str, XY)> {
    match e {
        EntityType::Text(t) => {
            let at = crate::emit::text_anchor(t);
            Some((t.value.as_str(), [at.x, at.y]))
        }
        _ => None,
    }
}

fn distance(a: XY, b: XY) -> f64 {
    (a[0] - b[0]).hypot(a[1] - b[1])
}

fn points_labelled(map: &ProfileMap, labels: &[EntityType]) -> Vec<Pvi> {
    let mut points: Vec<Pvi> = Vec::new();
    for label in labels {
        if let Some(at) = circle(label) {
            let (s, z) = map.from(at);
            points.push(Pvi { s, z, l: 0.0 });
        } else if let (Some(point), Some((text, _))) = (points.last_mut(), words(label)) {
            let curve = text.contains(" R ").then(|| text.rsplit_once(" L ")).flatten();
            point.l = curve.and_then(|(_, length)| length.replace(',', ".").parse().ok()).unwrap_or(point.l);
        }
    }
    points.sort_by(|a, b| a.s.total_cmp(&b.s));
    points.dedup_by(|a, b| (a.s - b.s).abs() < 1e-6);
    points
}

const PART: &str = "oi.label.v1.part";
const STATIONS: &str = "oi.label.v1.stations";
const PUT_AT: &str = "oi.label.v1.at";
const SCALE: &str = "oi.label.v1.scale";
const POINT: &str = "point";
const HEIGHT: &str = "height";

fn placed(base: &[(&str, String)], map: &ProfileMap, part: &str, stations: &[f64], at: XY) -> ExtendedDataRecord {
    let numbers = |values: &[f64]| values.iter().map(f64::to_string).collect::<Vec<_>>().join(" ");
    let ProfileScale { origin: [x, y], level, per_metre } = map.scale();
    let mut pairs = base.to_vec();
    pairs.extend([(PART, part.to_owned()), (STATIONS, numbers(stations)), (PUT_AT, numbers(&at)), (SCALE, numbers(&[x, y, level, per_metre, map.f]))]);
    record(&pairs)
}

#[derive(Clone)]
struct Placed<'a> {
    part: String,
    stations: Vec<f64>,
    put: XY,
    scale: ProfileScale,
    label: &'a EntityType,
}

impl<'a> Placed<'a> {
    fn read(label: &'a EntityType) -> Option<Self> {
        let numbers = |key: &str| -> Option<Vec<f64>> { value(label, key)?.split(' ').map(|v| v.parse().ok()).collect() };
        let put = <[f64; 2]>::try_from(numbers(PUT_AT)?).ok()?;
        let [x, y, level, per_metre, _] = <[f64; 5]>::try_from(numbers(SCALE)?).ok()?;
        Some(Placed { part: value(label, PART)?.to_owned(), stations: numbers(STATIONS)?, put, scale: ProfileScale { origin: [x, y], level, per_metre }, label })
    }

    fn stands_at(&self) -> Option<XY> {
        circle(self.label).or_else(|| words(self.label).map(|(_, at)| at))
    }

    fn away(&self) -> Option<XY> {
        self.stands_at().map(|at| [at[0] - self.put[0], at[1] - self.put[1]])
    }
}

#[derive(Default)]
struct Earlier<'a> {
    placed: Vec<Placed<'a>>,
    points: Vec<Placed<'a>>,
    stations: Vec<f64>,
    not_told: usize,
}

fn same_place(a: XY, b: XY, k: f64) -> bool {
    distance(a, b) <= 0.1 * k
}

fn earlier<'a>(p: &Painter, map: &ProfileMap, kind: Kind, labels: &'a [EntityType], at_points: &'a [EntityType]) -> Result<Earlier<'a>, String> {
    let texts: Vec<&EntityType> = labels.iter().filter(|e| words(e).is_some()).collect();
    let points: Vec<Placed> = labels.iter().filter_map(Placed::read).filter(|placed| placed.part == POINT).collect();
    let recorded: Vec<Placed> = texts.iter().filter_map(|e| Placed::read(e)).collect();
    if recorded.len() == texts.len() {
        let mut stations: Vec<f64> = recorded.iter().chain(&points).flat_map(|placed| placed.stations.iter().copied()).collect();
        stations.sort_by(f64::total_cmp);
        stations.dedup();
        return Ok(Earlier { placed: recorded, points, stations, not_told: 0 });
    }
    let was = ProfileMap { pvis: points_labelled(map, at_points), ..map.clone() };
    let painted = match kind {
        _ if was.pvis.len() < 2 => Vec::new(),
        Kind::Pvi => p.pvis(&was, &[])?,
        _ => p.grades(&was, &[])?,
    };
    let mut belongs: Vec<&EntityType> = painted.iter().map(|(_, e)| e).filter(|e| words(e).is_some()).collect();
    let mut left = texts;
    let before = left.len();
    left.retain(|label| match belongs.iter().position(|put| stands_as_put(label, put, p.ctx.k)) {
        Some(at) => {
            belongs.remove(at);
            false
        }
        None => true,
    });
    if left.len() == before {
        return Ok(Earlier { not_told: before, ..Earlier::default() });
    }
    let said = |e: &EntityType| words(e).map(|(text, _)| text.to_owned());
    let only = |among: &[&EntityType], text: &Option<String>| among.iter().filter(|e| said(e) == *text).count() == 1;
    let placed: Vec<Placed> = left
        .iter()
        .filter_map(|label| {
            let text = said(label);
            let put = belongs.iter().find(|put| said(put) == text).filter(|_| only(&left, &text) && only(&belongs, &text))?;
            let Placed { part, stations, put, scale, .. } = Placed::read(put)?;
            Some(Placed { part, stations, put, scale, label })
        })
        .collect();
    Ok(Earlier { not_told: left.len() - placed.len(), placed, points, stations: was.pvis.iter().map(|q| q.s).collect() })
}

fn stands_as_put(label: &EntityType, put: &EntityType, k: f64) -> bool {
    let (EntityType::Text(a), EntityType::Text(b), Some((said, at)), Some((text, there))) = (label, put, words(label), words(put)) else { return false };
    said == text && same_place(at, there, k) && (a.rotation - b.rotation).abs() < 1e-3
}

fn where_points_went(old: &[f64], new: &[f64]) -> Vec<(f64, f64)> {
    const AT_ITS_PLACE: f64 = 0.005;
    let stayed: Vec<(usize, usize)> = old.iter().enumerate().filter_map(|(i, was)| Some((i, new.iter().position(|is| (is - was).abs() < AT_ITS_PLACE)?))).collect();
    let mut found: Vec<(f64, f64)> = stayed.iter().map(|(i, j)| (old[*i], new[*j])).collect();
    let (mut i, mut j) = (0, 0);
    for (next_i, next_j) in stayed.into_iter().chain([(old.len(), new.len())]) {
        if next_i == i + 1 && next_j == j + 1 {
            found.push((old[i], new[j]));
        }
        (i, j) = (next_i + 1, next_j + 1);
    }
    found
}

#[derive(Clone, Copy, Default)]
struct Kept {
    in_place: usize,
    in_doubt: usize,
}

fn keep_texts_moved_by_hand(p: &Painter, map: &ProfileMap, earlier: &Earlier, group: &mut Group) -> Kept {
    let k = p.ctx.k;
    let went = where_points_went(&earlier.stations, &map.pvis.iter().map(|q| q.s).collect::<Vec<_>>());
    let now = |was: &f64| went.iter().find(|(old, _)| old == was).map(|(_, new)| *new);
    let mut kept = Kept::default();
    for placed in &earlier.placed {
        let (Some(away), Some(stations)) = (placed.away(), placed.stations.iter().map(now).collect::<Option<Vec<f64>>>()) else { continue };
        let redrawn_elsewhere = placed.scale.redrawn_as(&map.scale());
        let its_point = earlier.points.iter().find(|point| placed.stations.contains(&point.stations[0])).and_then(Placed::away);
        let told = its_point.or_else(|| moved_with_the_section(earlier, map, redrawn_elsewhere, k));
        let along = told.unwrap_or(redrawn_elsewhere);
        if same_place(away, along, k) || same_place(away, [0.0, 0.0], k) {
            continue;
        }
        let by = Vector3::new(redrawn_elsewhere[0] - along[0], redrawn_elsewhere[1] - along[1], 0.0);
        let same_part = |e: &EntityType| Placed::read(e).is_some_and(|new| new.part == placed.part && new.stations == stations);
        if let (EntityType::Text(stands), Some(EntityType::Text(text))) = (placed.label, group.ents.iter_mut().map(|(_, e)| e).find(|e| same_part(e))) {
            (text.insertion_point, text.alignment_point, text.rotation) = (stands.insertion_point + by, stands.alignment_point.map(|at| at + by), stands.rotation);
            (text.horizontal_alignment, text.vertical_alignment) = (stands.horizontal_alignment, stands.vertical_alignment);
            *(if told.is_some() { &mut kept.in_place } else { &mut kept.in_doubt }) += 1;
        }
    }
    kept
}

fn moved_with_the_section(earlier: &Earlier, map: &ProfileMap, section: XY, k: f64) -> Option<XY> {
    const NOT: XY = [0.0, 0.0];
    let others_moved = |by: XY| earlier.placed.iter().filter_map(Placed::away).any(|other| same_place(other, by, k));
    let design_moved_since_it_was_drawn = !same_place(map.shift, NOT, k);
    if same_place(section, NOT, k) || others_moved(section) || design_moved_since_it_was_drawn && !others_moved(NOT) {
        Some(section)
    } else {
        others_moved(NOT).then_some(NOT)
    }
}

enum Under<'a> {
    Gone,
    Profile(&'a EntityType),
    NotTold,
}

fn design_under<'a>(p: &Painter, doc: &'a CadDocument, labels: &[&EntityType]) -> Under<'a> {
    let drawn: Vec<&EntityType> = doc.model_space_entities().filter(|e| data_value(e, "ontwerpprofiel").is_some()).collect();
    let recorded: Vec<Placed> = labels.iter().filter_map(|e| Placed::read(e)).collect();
    let fitting = |map: &ProfileMap| match recorded.as_slice() {
        [] => texts_right_at_their_points(p, map, labels),
        recorded => recorded.iter().filter(|placed| same_place(placed.scale.redrawn_as(&map.scale()), [0.0, 0.0], p.ctx.k)).count(),
    };
    let maps: Vec<(ProfileMap, &EntityType)> = drawn.iter().filter_map(|design| Some((profile_map(doc, design).ok()?, *design))).collect();
    let mut found: Vec<(usize, &EntityType)> = maps.iter().map(|(map, design)| (fitting(map), *design)).filter(|(fit, _)| *fit > 0).collect();
    found.sort_by_key(|(fit, _)| std::cmp::Reverse(*fit));
    let sections = doc.model_space_entities().filter(|e| super::as_profiel::long_section(e).is_some()).count();
    match (found.as_slice(), maps.as_slice()) {
        ([(_, design)], _) => Under::Profile(design),
        ([(most, design), (next, _), ..], _) if most > next => Under::Profile(design),
        ([], [(map, design)]) if sections == 1 && drawn.len() == 1 && lie_near(map, design, labels) => Under::Profile(design),
        ([], _) if drawn.is_empty() || !recorded.is_empty() => Under::Gone,
        _ => Under::NotTold,
    }
}

fn texts_right_at_their_points(p: &Painter, map: &ProfileMap, labels: &[&EntityType]) -> usize {
    let labels: Vec<EntityType> = labels.iter().map(|e| (*e).clone()).collect();
    let was = ProfileMap { pvis: points_labelled(map, &labels), ..map.clone() };
    let said: HashSet<&str> = labels.iter().filter_map(words).map(|(text, _)| text).collect();
    let painted = p.pvis(&was, &[]).unwrap_or_default();
    painted.iter().filter(|(_, e)| Placed::read(e).is_some_and(|placed| placed.part == HEIGHT) && words(e).is_some_and(|(text, _)| said.contains(text))).count()
}

fn lie_near(map: &ProfileMap, design: &EntityType, labels: &[&EntityType]) -> bool {
    let Some([left, bottom, right, top]) = map.frame else { return false };
    let line = design.as_entity().bounding_box();
    let (bottom, top) = (bottom.min(line.min.y), top.max(line.max.y));
    let beyond = (top - bottom) / 2.0;
    let at = labels.iter().filter_map(|e| circle(e).or_else(|| words(e).map(|(_, at)| at)));
    at.into_iter().any(|at| super::as_profiel::lies_in(&[at], [left, bottom - beyond, right, top + beyond]))
}

fn marks_left_at_replaced_profiles(listed: &[(String, Vec<Handle>)]) -> Vec<(String, Vec<Handle>)> {
    if !bridge::index_read().iter().any(|(kind, _, _)| kind == "ontwerpprofiel") {
        return Vec::new();
    }
    let Some(doc) = bridge::view() else { return Vec::new() };
    let listed: HashSet<Handle> = listed.iter().flat_map(|(_, handles)| handles).copied().collect();
    let mut left: std::collections::BTreeMap<String, Vec<&EntityType>> = std::collections::BTreeMap::new();
    for e in doc.model_space_entities().filter(|e| !listed.contains(&e.common().handle)) {
        let Some(kind) = data_value(e, "label").and_then(|kind| Kind::parse(&kind)).filter(|kind| matches!(kind, Kind::Pvi)) else { continue };
        let Some(source) = data_value(e, "bron").and_then(|source| api::parse_handle(&source).ok()).filter(|source| doc.get_entity(*source).is_none()) else { continue };
        left.entry(key(kind, &hex(source), "")).or_default().push(e);
    }
    let only_marks = |labels: &[&EntityType]| labels.iter().all(|e| words(e).is_none() && value(e, PART).is_none());
    left.into_iter().filter(|(_, labels)| only_marks(labels)).map(|(key, labels)| (key, labels.iter().map(|e| e.common().handle).collect())).collect()
}

fn write(label: &str, groups: Vec<Group>) -> Result<Vec<(String, Vec<Handle>)>, String> {
    let mut made: HashSet<String> = HashSet::new();
    let mut flat = Vec::new();
    let mut owner = Vec::new();
    let keys: Vec<String> = groups.iter().map(|g| g.key.clone()).collect();
    for (gi, g) in groups.into_iter().enumerate() {
        for (spec, e) in g.ents {
            if made.insert(spec.name.clone()) {
                bridge::ensure_nlcs_layer(&spec);
            }
            flat.push(e);
            owner.push(gi);
        }
    }
    let handles = bridge::add_entities_handles(label, flat)?;
    let mut per: Vec<Vec<Handle>> = vec![Vec::new(); keys.len()];
    for (h, gi) in handles.iter().zip(owner) {
        if !h.is_null() {
            per[gi].push(*h);
        }
    }
    Ok(keys.into_iter().zip(per).collect())
}

#[derive(Clone, Debug, Default)]
pub struct Request {
    pub kinds: Vec<Kind>,
    pub axis: Option<Handle>,
    pub points: Vec<XY>,
    pub grid: Option<f64>,
    pub surface: char,
}

pub fn create(opt: &CivielOptions, req: Request, progress: &dyn Fn(String)) -> Result<String, String> {
    let style = style()?;
    let ctx = Ctx::new(opt)?;
    let painter = Painter { ctx: &ctx, style: &style };
    let doc = super::document(&["as", "lengteprofiel", "ontwerpprofiel", "tin", "punten"], &req.axis.into_iter().collect::<Vec<_>>())?;
    let sel: HashSet<Handle> = bridge::selection()?.into_iter().collect();
    let selected: Vec<&EntityType> = doc.model_space_entities().filter(|e| sel.contains(&e.common().handle)).collect();
    let axis: Option<Handle> = match req.axis {
        Some(h) => Some(super::as_profiel::axis(&doc, Some(h))?.1),
        None => selected.iter().filter(|e| data_value(e, "ontwerpprofiel").is_none()).find_map(|e| super::as_profiel::axis_meant(&doc, e).ok().flatten()).map(|(_, h, _)| h),
    };
    let axis: Option<&EntityType> = axis.and_then(|h| doc.get_entity(h));
    let axis_name = axis.and_then(|e| data_value(e, "as")).unwrap_or_default();
    let design: Option<&EntityType> = selected.iter().copied().find(|e| data_value(e, "ontwerpprofiel").is_some()).or_else(|| axis.and_then(|a| super::as_profiel::design_line(&doc, a.common().handle, &axis_name)));
    let points: Vec<&EntityType> = {
        let all: Vec<&EntityType> = doc.model_space_entities().filter(|e| crate::object_data::DrawingPoint::is_survey(e)).collect();
        let picked: Vec<&EntityType> = all.iter().copied().filter(|e| sel.contains(&e.common().handle)).collect();
        if picked.is_empty() { all } else { picked }
    };
    let mut kinds = req.kinds.clone();
    let mut without_heights = String::new();
    if kinds.is_empty() {
        if axis.is_some() {
            kinds.extend([Kind::Stationering, Kind::Bogen]);
        }
        match design.map(|design| profile_map(&doc, design)) {
            Some(Err(why)) if axis.is_some() => {
                without_heights = crate::lang::tr_format!(" Zonder labels voor PVI's en hellingen: {why}.", " Without labels for PVIs and grades: {why}.");
            }
            Some(_) => kinds.extend([Kind::Pvi, Kind::Hellingen]),
            None => {}
        }
        if kinds.is_empty() && selected.iter().any(|e| matches!(e, EntityType::Point(_))) {
            kinds.push(Kind::Punten);
        }
        if kinds.is_empty() {
            let all = Kind::ALL.map(Kind::code).join(";");
            return Err(crate::lang::tr_format!("selecteer een as, ontwerpprofiel of meetpunten, of geef SOORT={all}", "select an alignment, design profile or survey points, or give SOORT={all}"));
        }
    }
    let status = if req.surface == 'N' { 'N' } else { 'B' };
    let tin_for = |spots: &[XY]| -> Result<super::terrein::Tin, String> {
        surface_of(&doc, status, spots)?.ok_or_else(|| crate::lang::tr_format!("geen terrein (TIN) met status {status} in de tekening: maak er eerst een (CIV_TIN)", "no terrain (TIN) with status {status} in the drawing: make one first (CIV_TIN)"))
    };
    let tin = if kinds.iter().any(|k| matches!(k, Kind::Afschot) || (matches!(k, Kind::Hoogtes) && req.points.is_empty())) {
        Some(tin_for(&[])?)
    } else {
        None
    };
    let mut groups = Vec::new();
    for kind in &kinds {
        progress(format!("Labels: {} …", kind.code()));
        match kind {
            Kind::Stationering | Kind::Bogen => {
                let e = axis.ok_or(tr("selecteer een as of geef AS=<handle>", "select an alignment or give AS=<handle>"))?;
                groups.push(entity_group(&painter, &doc, *kind, e)?);
            }
            Kind::Pvi | Kind::Hellingen => {
                let e = design.ok_or(tr("geen ontwerpprofiel: maak het eerst (CIV_DESIGN_PROFILE) en geef AS= van zijn as", "no design profile: make it first (CIV_DESIGN_PROFILE) and give AS= of its alignment"))?;
                groups.push(entity_group(&painter, &doc, *kind, e)?);
            }
            Kind::Punten => {
                if points.is_empty() {
                    return Err(tr("geen meetpunten in de tekening (Punten → Punten importeren of Punt plaatsen)", "no survey points in the drawing (Points → Import points or Place point)").into());
                }
                for e in &points {
                    groups.push(entity_group(&painter, &doc, *kind, e)?);
                }
            }
            Kind::Hoogtes | Kind::Afschot => {
                let (params, variant) = if *kind == Kind::Hoogtes && !req.points.is_empty() {
                    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
                    (TinParams { spots: req.points.clone(), raster: None }, format!("p{stamp:x}"))
                } else {
                    let r = req.grid.unwrap_or(if *kind == Kind::Hoogtes { style.hoogtes.raster_m } else { style.afschot.raster_m }).max(0.1);
                    (TinParams { spots: Vec::new(), raster: Some(r) }, "raster".to_string())
                };
                let at_spots;
                let tin = match &tin {
                    Some(t) if params.spots.is_empty() => t,
                    _ => {
                        at_spots = tin_for(&params.spots)?;
                        &at_spots
                    }
                };
                groups.push(tin_groups(&painter, *kind, status, tin, &params, &variant)?);
            }
        }
    }
    let wanted: HashSet<&str> = groups.iter().map(|g| g.key.as_str()).collect();
    let old: Vec<Handle> = bridge::index_read().into_iter().filter(|(k, key, _)| k == "labels" && wanted.contains(key.as_str())).flat_map(|(_, _, h)| h).collect();
    let old = on_layers(&bridge::entities_together(&old)?.into_iter().flatten().collect::<Vec<_>>());
    let locked = bridge::locked_by_hand(tr("Labels vervangen", "Replace labels"), &old.iter().map(|(_, layer)| layer.clone()).collect::<Vec<_>>())?;
    if !locked.is_empty() {
        return Err(bridge::unlock_and_repeat(&locked.join(", ")));
    }
    let n_groups = groups.len();
    let written = bridge::with_import_undo(tr("Labels", "Labels"), || {
        let written = write(tr("Labels", "Labels"), groups)?;
        bridge::remove_drawn(tr("Labels vervangen", "Replace labels"), &old)?;
        bridge::index_set_many("labels", &written);
        Ok(written)
    })?;
    let total: usize = written.iter().map(|(_, h)| h.len()).sum();
    let mut per_kind: HashMap<&str, usize> = HashMap::new();
    for (key, hs) in &written {
        if let Some((kind, _, _)) = parse_key(key) {
            *per_kind.entry(kind.code()).or_default() += hs.len();
        }
    }
    let mut summary: Vec<String> = kinds.iter().map(|k| format!("{} {}", k.code(), per_kind.get(k.code()).copied().unwrap_or(0))).collect();
    summary.dedup();
    api::note("labels", total);
    api::note("groepen", n_groups);
    api::note("soorten", serde_json::json!(per_kind));
    api::note("stijl", style_path().display().to_string());
    let (list, path) = (summary.join(", "), style_path().display().to_string());
    Ok(crate::lang::tr_format!("Labels: {total} elementen ({list}), stijl {path}.{without_heights}", "Labels: {total} entities ({list}), style {path}.{without_heights}"))
}

fn on_layers(labels: &[EntityType]) -> Vec<(Handle, String)> {
    labels.iter().map(|e| (e.common().handle, e.common().layer.clone())).collect()
}

pub(super) fn follow(opt: &CivielOptions, replaced: &[Handle], by: Handle) -> Result<(), String> {
    let moved: Vec<(String, String, Vec<Handle>)> = bridge::index_read()
        .into_iter()
        .filter(|(k, _, _)| k == "labels")
        .filter_map(|(_, old, handles)| {
            let (kind, source, variant) = parse_key(&old)?;
            let follows = api::parse_handle(&source).is_ok_and(|source| replaced.contains(&source));
            follows.then(|| (key(kind, &hex(by), &variant), old, handles))
        })
        .collect();
    if moved.is_empty() {
        return Ok(());
    }
    let (new_keys, old_keys): (Vec<_>, Vec<_>) = moved.into_iter().map(|(new, old, handles)| ((new, handles), (old, Vec::new()))).unzip();
    bridge::index_set_many("labels", &old_keys.into_iter().chain(new_keys.iter().cloned()).collect::<Vec<_>>());
    let Redrawn { attention, .. } = redraw_changed(opt, new_keys, &|_| {})?;
    if !attention.is_empty() {
        bridge::push_info(attention.trim());
        api::note("labels_vragen_aandacht", attention.trim());
    }
    Ok(())
}

pub fn update(opt: &CivielOptions, progress: &dyn Fn(String)) -> Result<String, String> {
    let mut groups: Vec<(String, Vec<Handle>)> = bridge::index_read().into_iter().filter(|(k, _, _)| k == "labels").map(|(_, key, h)| (key, h)).collect();
    for (key, left) in marks_left_at_replaced_profiles(&groups) {
        match groups.iter_mut().find(|(known, _)| *known == key) {
            Some((_, handles)) => handles.extend(left),
            None => groups.push((key, left)),
        }
    }
    if groups.is_empty() {
        api::note("bijgewerkt", 0);
        api::note("verwijderd", 0);
        api::note("ongewijzigd", 0);
        return Ok(tr("Geen labels om bij te werken (CIV_LABELS).", "No labels to update (CIV_LABELS).").into());
    }
    let Redrawn { updated, gone, same, kept, attention, unusable } = redraw_changed(opt, groups, progress)?;
    api::note("bijgewerkt", updated);
    api::note("verwijderd", gone);
    api::note("ongewijzigd", same);
    let kept = if kept == 0 { String::new() } else { crate::lang::tr_format!(" {kept} met de hand verplaatste tekst(en) bijgewerkt op hun plaats.", " {kept} text(s) moved by hand updated where they stand.") };
    Ok(crate::lang::tr_format!("Labels bijgewerkt: {updated} bron(nen) opnieuw gelabeld, {gone} verwijderd (bron weg), {same} ongewijzigd.{kept}{attention}{unusable}", "Labels updated: {updated} source(s) labelled again, {gone} removed (source gone), {same} unchanged.{kept}{attention}{unusable}"))
}

struct Redrawn {
    updated: usize,
    gone: usize,
    same: usize,
    kept: usize,
    attention: String,
    unusable: String,
}

struct Renewed {
    key: String,
    old: Vec<(Handle, String)>,
    new: Option<Group>,
    kept: Kept,
    not_told: usize,
}

impl Renewed {
    fn layers(&self) -> impl Iterator<Item = &str> {
        self.old.iter().map(|(_, layer)| layer.as_str()).chain(self.new.iter().flat_map(|group| group.ents.iter().map(|(layer, _)| layer.name.as_str())))
    }
}

fn redraw_changed(opt: &CivielOptions, groups: Vec<(String, Vec<Handle>)>, progress: &dyn Fn(String)) -> Result<Redrawn, String> {
    let style = style()?;
    let ctx = Ctx::new(opt)?;
    let painter = Painter { ctx: &ctx, style: &style };
    let sources: Vec<Handle> = groups.iter().filter_map(|(k, _)| parse_key(k)).filter(|(_, b, _)| !b.starts_with("tin:")).filter_map(|(_, b, _)| api::parse_handle(&b).ok()).collect();
    let tins = groups.iter().any(|(k, _)| k.contains(" tin:"));
    let needs: &[&str] = if tins { &["as", "lengteprofiel", "ontwerpprofiel", "tin"] } else { &["as", "lengteprofiel", "ontwerpprofiel"] };
    progress(tr("Labels: bronnen lezen …", "Labels: reading the sources …").into());
    let doc = super::document(needs, &sources)?;
    let mut tin_cache = HashMap::new();
    let (mut renewed, mut changes, mut same) = (Vec::new(), Vec::new(), 0usize);
    let groups: Vec<_> = groups.into_iter().filter_map(|(key, handles)| parse_key(&key).map(|parts| (key, parts, handles))).collect();
    let listed: Vec<Handle> = groups.iter().flat_map(|(_, _, handles)| handles).copied().collect();
    let mut drawn = bridge::entities_together(&listed)?.into_iter();
    let groups: Vec<_> = groups.into_iter().map(|(key, parts, handles)| (key, parts, drawn.by_ref().take(handles.len()).flatten().collect::<Vec<EntityType>>())).collect();
    let standing: HashMap<&str, &[EntityType]> = groups.iter().filter(|(_, _, labels)| !labels.is_empty()).map(|(key, _, labels)| (key.as_str(), labels.as_slice())).collect();
    let mut labelled: HashSet<String> = HashSet::new();
    let mut of_source: HashMap<&str, Vec<&EntityType>> = HashMap::new();
    for (_, (kind, source, _), labels) in &groups {
        if matches!(kind, Kind::Pvi | Kind::Hellingen) {
            of_source.entry(source).or_default().extend(labels);
        }
    }
    let (mut of_which, mut failed) = (0, Vec::new());
    for (key, (kind, bron, variant), labels) in &groups {
        let (key, kind) = (key.clone(), *kind);
        if labels.is_empty() {
            changes.push((key, Vec::new()));
            continue;
        }
        let live: Vec<Handle> = labels.iter().map(|e| e.common().handle).collect();
        let stored = labels.iter().find_map(|e| data_value(e, "vingerafdruk")).unwrap_or_default();
        if let Some(status) = bron.strip_prefix("tin:").and_then(|s| s.chars().next()) {
            let raster = labels.iter().find_map(|e| data_value(e, "raster")).and_then(|v| v.parse::<f64>().ok());
            let mut spots: Vec<XY> = labels
                .iter()
                .filter_map(|e| data_value(e, "plek"))
                .filter_map(|v| {
                    let (x, y) = v.split_once(',')?;
                    Some([x.parse().ok()?, y.parse().ok()?])
                })
                .collect();
            spots.sort_by(|a, b| a[0].total_cmp(&b[0]).then(a[1].total_cmp(&b[1])));
            spots.dedup();
            let scope: Vec<XY> = if raster.is_some() { Vec::new() } else { spots.clone() };
            let cache_key = (status, scope.iter().map(|p| format!("{:?}", p)).collect::<Vec<_>>().join(";"));
            let tin = tin_cache.entry(cache_key).or_insert_with(|| surface_of(&doc, status, &scope));
            let tin = tin.as_ref().map_err(Clone::clone)?;
            let Some(tin) = tin.as_ref() else {
                renewed.push(Renewed { key, old: on_layers(labels), new: None, kept: Kept::default(), not_told: 0 });
                continue;
            };
            if tin_fingerprint(tin) == stored {
                same += 1;
                changes.push((key, live));
                continue;
            }
            let new = tin_groups(&painter, kind, status, tin, &TinParams { spots, raster }, variant)?;
            renewed.push(Renewed { key, old: on_layers(labels), new: Some(new), kept: Kept::default(), not_told: 0 });
            continue;
        }
        let own = api::parse_handle(bron).ok().and_then(|h| doc.get_entity(h));
        let of_a_profile = matches!(kind, Kind::Pvi | Kind::Hellingen);
        let under = if own.is_none() && of_a_profile { design_under(&painter, &doc, &of_source[bron.as_str()]) } else { Under::Gone };
        let taken_over = match under {
            Under::NotTold => {
                of_which += labels.len();
                continue;
            }
            Under::Profile(design) => {
                let its_labels = self::key(kind, &hex(design.common().handle), "");
                (!standing.contains_key(its_labels.as_str()) && labelled.insert(its_labels)).then_some(design)
            }
            Under::Gone => None,
        };
        let Some(src) = own.or(taken_over) else {
            renewed.push(Renewed { key, old: on_layers(labels), new: None, kept: Kept::default(), not_told: 0 });
            continue;
        };
        if own.is_some() && source_fingerprint(&doc, kind, src) == stored {
            same += 1;
            changes.push((key, live));
            continue;
        }
        let drawn_again = entity_group(&painter, &doc, kind, src).and_then(|mut group| {
            let (mut kept, mut not_told) = (Kept::default(), 0);
            if of_a_profile {
                let map = profile_map(&doc, src)?;
                let at_points = standing.get(self::key(Kind::Pvi, bron, "").as_str()).copied().unwrap_or_default();
                let earlier = earlier(&painter, &map, kind, labels, at_points)?;
                not_told = earlier.not_told;
                kept = keep_texts_moved_by_hand(&painter, &map, &earlier, &mut group);
            }
            Ok((group, kept, not_told))
        });
        match drawn_again {
            Ok((new, kept, not_told)) => renewed.push(Renewed { key, old: on_layers(labels), new: Some(new), kept, not_told }),
            Err(why) => failed.push(why),
        }
    }
    let label = tr("Labels bijwerken", "Update labels");
    let layers: Vec<String> = renewed.iter().flat_map(Renewed::layers).map(str::to_owned).collect();
    let locked_layers = bridge::locked_by_hand(label, &layers)?;
    let (waiting, renewed): (Vec<Renewed>, Vec<Renewed>) = renewed.into_iter().partition(|group| group.layers().any(|layer| locked_layers.iter().any(|locked| locked == layer)));
    let mut attention = if waiting.is_empty() {
        String::new()
    } else {
        crate::lang::tr_format!(
            " Laag {} is vergrendeld: de labels van {} bron(nen) staan er nog zoals ze waren. Ontgrendel hem en geef CIV_LABELS_UPDATE.",
            " Layer {} is locked: the labels of {} source(s) there still stand as they were. Unlock it and give CIV_LABELS_UPDATE.",
            locked_layers.join(", "),
            waiting.len()
        )
    };
    if !failed.is_empty() {
        let sources = failed.len();
        failed.sort();
        failed.dedup();
        attention += &crate::lang::tr_format!(
            " De labels van {sources} bron(nen) staan er nog zoals ze waren, want ze zijn niet opnieuw te tekenen: {}. Herstel dat en geef CIV_LABELS_UPDATE.",
            " The labels of {sources} source(s) still stand as they were, because they could not be drawn again: {}. Put that right and give CIV_LABELS_UPDATE.",
            failed.join("; ")
        );
    }
    if of_which > 0 {
        attention += &crate::lang::tr_format!(
            " {of_which} labelelement(en) staan er nog zoals ze waren: de tekening zegt niet bij welk ontwerpprofiel ze horen. Wis ze en label het goede profiel met CIV_LABELS AS=<as>.",
            " {of_which} label element(s) still stand as they were: the drawing does not say to which design profile they belong. Erase them and label the right profile with CIV_LABELS AS=<alignment>."
        );
    }
    let not_told: usize = renewed.iter().map(|group| group.not_told).sum();
    if not_told > 0 {
        attention += &crate::lang::tr_format!(
            " {not_told} tekst(en) uit een oudere versie staan op hun standaardplaats: of je ze had verplaatst is niet te zeggen.",
            " {not_told} text(s) from an older version stand in their standard place: whether you had moved them cannot be told."
        );
    }
    let in_doubt: usize = renewed.iter().map(|group| group.kept.in_doubt).sum();
    if in_doubt > 0 {
        attention += &crate::lang::tr_format!(
            " {in_doubt} met de hand verplaatste tekst(en) staan nog op hun plek: of ze met het lengteprofiel mee verplaatst zijn is niet te zeggen. Controleer hun plaats.",
            " {in_doubt} text(s) moved by hand still stand where they were: whether they moved along with the long section cannot be told. Check their place."
        );
    }
    changes.extend(waiting.into_iter().map(|group| (group.key, group.old.into_iter().map(|(h, _)| h).collect())));
    let updated = renewed.iter().filter(|group| group.new.is_some()).count();
    let (gone, kept) = (renewed.len() - updated, renewed.iter().map(|group| group.kept.in_place).sum());
    bridge::with_import_undo(label, || {
        let (mut old, mut new) = (Vec::new(), Vec::new());
        for group in renewed {
            changes.push((group.key, Vec::new()));
            old.extend(group.old);
            new.extend(group.new);
        }
        if !new.is_empty() {
            changes.extend(write(label, new)?);
        }
        bridge::remove_drawn(label, &old)?;
        bridge::index_set_many("labels", &changes);
        Ok(())
    })?;
    let unusable = super::as_profiel::unusable_designs(sources.iter().filter_map(|h| doc.get_entity(*h)));
    Ok(Redrawn { updated, gone, same, kept, attention, unusable })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn styles_round_trip_with_defaults() {
        let s: Style = serde_json::from_str(r#"{"tekst_mm": 2.5, "stationering": {"groot_m": 50}}"#).unwrap();
        assert_eq!(s.tekst_mm, 2.5);
        assert_eq!(s.stationering.groot_m, 50.0);
        assert_eq!(s.stationering.klein_m, 20.0);
        assert_eq!(s.hoogtes.laag, "ZZ HOOGTELABEL");
        let back: Style = serde_json::from_str(&serde_json::to_string(&Style::default()).unwrap()).unwrap();
        assert_eq!(back, Style::default());
    }

    #[test]
    fn texts_follow_the_language() {
        let st = StationStyle::default();
        assert_eq!(station_text(1200.0, &st, 2), "1+200");
        assert_eq!(station_text(123.456, &st, 2), tr("0+123,46", "0+123.46"));
        let hm = StationStyle { formaat: "hectometer".into(), voorvoegsel: "km ".into(), ..st };
        assert_eq!(station_text(12_300.0, &hm, 0), tr("km 12,3", "km 12.3"));
        assert_eq!(height(2.4321, 2), tr("+2,43", "+2.43"));
        assert_eq!(height(-0.5, 1), tr("-0,5", "-0.5"));
        assert_eq!(num(8000.4, 0), "8000");
    }

    #[test]
    fn kinds_and_keys() {
        assert_eq!(Kind::list("stationering;bogen").unwrap(), vec![Kind::Stationering, Kind::Bogen]);
        assert_eq!(Kind::list("alles").unwrap().len(), 7);
        assert!(Kind::list("foo").is_err());
        let k = key(Kind::Hoogtes, "tin:B", "raster");
        assert_eq!(parse_key(&k), Some((Kind::Hoogtes, "tin:B".into(), "raster".into())));
        assert_eq!(parse_key("pvi 1A3"), Some((Kind::Pvi, "1A3".into(), String::new())));
    }

    #[test]
    fn fingerprints_see_moves_and_edits() {
        use ocs_plugin_api::host::codec::{LwPolyline, Vector2};
        let mut lw = LwPolyline::new();
        lw.add_point_with_bulge(Vector2::new(0.0, 0.0), 0.0);
        lw.add_point_with_bulge(Vector2::new(100.0, 0.0), 0.0);
        let a = EntityType::LwPolyline(lw.clone());
        let mut moved = lw.clone();
        moved.vertices[1].location.x = 100.5;
        let b = EntityType::LwPolyline(moved);
        assert_eq!(entity_fingerprint(&a), entity_fingerprint(&EntityType::LwPolyline(lw)));
        assert_ne!(entity_fingerprint(&a), entity_fingerprint(&b));
        let mut c = a.clone();
        c.common_mut().extended_data.add_record(record(&[("beginstation", "100".into())]));
        assert_ne!(entity_fingerprint(&a), entity_fingerprint(&c));
        assert_eq!(fingerprint(&[1.0, 2.0], &[]), fingerprint(&[1.0000001, 2.0], &[]));
    }

    #[test]
    fn a_grid_and_the_slope_of_a_plane() {
        let pts = vec![[0.0, 0.0, 2.0], [100.0, 0.0, 0.0], [100.0, 100.0, 0.0], [0.0, 100.0, 2.0]];
        let tin = super::super::terrein::Tin::build(&pts, 1000.0, 1.0).unwrap();
        let g = grid(&tin, 25.0);
        assert_eq!(g.len(), 25);
        let (gx, gy) = gradient(&tin, [50.0, 50.0], 1.0).unwrap();
        assert!((gx + 0.02).abs() < 1e-9 && gy.abs() < 1e-9);
        assert!(gradient(&tin, [150.0, 50.0], 1.0).is_none());
    }
}
