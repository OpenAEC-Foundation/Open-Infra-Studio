use std::collections::BTreeMap;

use ocs_plugin_api::host::codec::{EntityType, Handle};
use serde::{Deserialize, Serialize};

use super::api;
use super::as_profiel::Alignment;
use super::corridor::{num, trf};
use crate::bridge;
use crate::gis::crs::XY;
use crate::lang::tr;
use crate::object_data::value;

const RECORD: &str = "NAAST_BAND";
const AGAINST_M: f64 = 0.5;
const SEARCH_M: f64 = 10.0;
const ROAD_M: f64 = 30.0;
const SAME_M: f64 = 0.02;
const NAMED: usize = 10;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Kind {
    Kolk,
    Parkeervak,
}

impl Kind {
    fn of(e: &EntityType) -> Option<Kind> {
        let layer = e.common().layer.to_uppercase();
        if layer.starts_with("V-") {
            return None;
        }
        let gully = layer.contains("KOLK") && !layer.contains("KOLKAANSLUIT");
        if gully || value(e, "infra_item") == Some("slokop") && value(e, "infra_primary") == Some("1") {
            return Some(Kind::Kolk);
        }
        let bay = layer.starts_with("OI-PARK") && value(e, "vak").is_some() && value(e, "klasse").is_some();
        bay.then_some(Kind::Parkeervak)
    }

    fn counted(self, n: usize) -> String {
        let words = match self {
            Kind::Kolk => [tr("kolk", "gully"), tr("kolken", "gullies")],
            Kind::Parkeervak => [tr("parkeervak", "parking bay"), tr("parkeervakken", "parking bays")],
        };
        format!("{n} {}", words[usize::from(n != 1)])
    }
}

#[derive(Clone, Debug)]
struct Shape {
    points: Vec<XY>,
    radius: f64,
}

fn distance(a: XY, b: XY) -> f64 {
    (a[0] - b[0]).hypot(a[1] - b[1])
}

impl Shape {
    fn of(e: &EntityType) -> Option<Shape> {
        let points = match e {
            EntityType::LwPolyline(p) => p.vertices.iter().map(|v| [v.location.x, v.location.y]).collect(),
            EntityType::Insert(i) => vec![[i.insert_point.x, i.insert_point.y]],
            EntityType::Point(p) => vec![[p.location.x, p.location.y]],
            EntityType::Circle(c) => return Some(Shape { points: vec![[c.center.x, c.center.y]], radius: c.radius }),
            _ => return None,
        };
        (!points.is_empty()).then_some(Shape { points, radius: 0.0 })
    }

    fn centre(&self) -> XY {
        let n = self.points.len() as f64;
        [0, 1].map(|i| self.points.iter().map(|p| p[i]).sum::<f64>() / n)
    }

    fn size(&self) -> f64 {
        let centre = self.centre();
        2.0 * self.points.iter().map(|p| distance(*p, centre)).fold(self.radius, f64::max)
    }

    fn gap(&self, line: &Alignment) -> f64 {
        let nearest = self.points.iter().map(|p| distance(*p, foot(line, *p))).fold(f64::MAX, f64::min);
        let sides = self.points.iter().map(|p| line.station_offset(*p).1).fold((f64::MAX, f64::MIN), |a, o| (a.0.min(o), a.1.max(o)));
        if nearest < self.size() && sides.0 < 0.0 && sides.1 > 0.0 {
            return 0.0;
        }
        (nearest - self.radius).max(0.0)
    }
}

fn foot(line: &Alignment, p: XY) -> XY {
    line.at(line.station_offset(p).0).0
}

fn nearest(lines: &[Alignment], p: XY) -> Option<(XY, f64)> {
    lines.iter().map(|l| foot(l, p)).map(|q| (q, distance(p, q))).min_by(|a, b| a.1.total_cmp(&b.1))
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Beside {
    handle: String,
    soort: Kind,
    plek: XY,
    band: XY,
    afstand: f64,
}

impl Beside {
    fn standing(e: &EntityType, kerbs: &[Alignment], f: f64) -> Option<Beside> {
        let soort = Kind::of(e)?;
        let shape = Shape::of(e)?;
        if !kerbs.iter().any(|k| shape.gap(k) <= AGAINST_M * f) {
            return None;
        }
        let plek = shape.centre();
        let (band, afstand) = nearest(kerbs, plek)?;
        Some(Beside { handle: api::handle_text(e.common().handle), soort, plek, band, afstand })
    }

    fn unmoved(&self, e: &EntityType, f: f64) -> bool {
        Shape::of(e).is_some_and(|s| distance(s.centre(), self.plek) < 0.001 * f)
    }

    fn left_behind(&self, kerbs: &[Alignment], f: f64) -> bool {
        let same = |a: f64| a <= SAME_M * f;
        let still = nearest(kerbs, self.band).is_some_and(|(_, moved)| same(moved)) && nearest(kerbs, self.plek).is_some_and(|(_, now)| same((now - self.afstand).abs()));
        !still
    }
}

fn is_design_kerb(e: &EntityType) -> bool {
    let layer = e.common().layer.to_uppercase();
    layer.starts_with("N-") && layer.contains("-VH-KANTOPSLUITING") && matches!(e, EntityType::LwPolyline(_) | EntityType::Polyline2D(_) | EntityType::Polyline3D(_))
}

fn around(points: impl Iterator<Item = XY>, margin: f64) -> [f64; 4] {
    let b = points.fold([f64::MAX, f64::MAX, f64::MIN, f64::MIN], |b, p| [b[0].min(p[0]), b[1].min(p[1]), b[2].max(p[0]), b[3].max(p[1])]);
    [b[0] - margin, b[1] - margin, b[2] + margin, b[3] + margin]
}

pub fn corners(b: [f64; 4]) -> [XY; 2] {
    [[b[0], b[1]], [b[2], b[3]]]
}

fn within(area: [f64; 4], p: XY) -> bool {
    p[0] >= area[0] && p[0] <= area[2] && p[1] >= area[1] && p[1] <= area[3]
}

fn kerbs_in(area: [f64; 4]) -> Result<Vec<Alignment>, String> {
    let mut found = Vec::new();
    for kind in ["LWPOLYLINE", "POLYLINE2D", "POLYLINE3D"] {
        let there = bridge::query(serde_json::json!({"type": kind, "layer": "N-*-VH-KANTOPSLUITING*", "bounds": area}))?;
        found.extend(there.iter().filter(|e| is_design_kerb(e)).filter_map(Alignment::from_entity));
    }
    Ok(found)
}

fn objects_in(area: [f64; 4]) -> Result<Vec<EntityType>, String> {
    let mut found: BTreeMap<u64, EntityType> = BTreeMap::new();
    for (layer, kinds) in [("*KOLK*", ["LWPOLYLINE", "CIRCLE", "INSERT", "POINT"].as_slice()), ("*RIOOLPUT*", &["LWPOLYLINE"]), ("OI-PARK*", &["LWPOLYLINE"])] {
        for kind in kinds {
            let there = bridge::query(serde_json::json!({"type": kind, "layer": layer, "bounds": area}))?;
            found.extend(there.into_iter().filter(|e| Kind::of(e).is_some()).map(|e| (u64::from(e.common().handle), e)));
        }
    }
    Ok(found.into_values().collect())
}

fn read() -> Vec<Beside> {
    bridge::json_record_read(RECORD).and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
}

fn unmoved(all: Vec<Beside>, f: f64) -> Result<Vec<(Beside, EntityType)>, String> {
    let handles: Vec<Handle> = all.iter().filter_map(|b| api::parse_handle(&b.handle).ok()).collect();
    let there: BTreeMap<String, EntityType> = bridge::entities(&handles)?.into_iter().flatten().map(|e| (api::handle_text(e.common().handle), e)).collect();
    Ok(all.into_iter().filter_map(|b| there.get(&b.handle).filter(|e| b.unmoved(e, f)).cloned().map(|e| (b, e))).collect())
}

fn unit() -> f64 {
    bridge::target().map_or(1.0, |t| t.unit_factor)
}

pub fn replaced(gone: &[&EntityType]) -> Result<(), String> {
    let gone: Vec<Alignment> = gone.iter().filter(|e| is_design_kerb(e)).filter_map(|e| Alignment::from_entity(e)).collect();
    if gone.is_empty() {
        return Ok(());
    }
    let f = unit();
    let known = read();
    let mut beside: Vec<Beside> = unmoved(known.clone(), f)?.into_iter().map(|(b, _)| b).collect();
    for b in objects_in(around(gone.iter().map(Alignment::bbox).flat_map(corners), AGAINST_M * f))?.iter().filter_map(|e| Beside::standing(e, &gone, f)) {
        if beside.iter().all(|k| k.handle != b.handle) {
            beside.push(b);
        }
    }
    if beside.is_empty() && known.is_empty() {
        return Ok(());
    }
    let kerbs = kerbs_in(around(beside.iter().map(|b| b.plek), SEARCH_M * f))?;
    beside.retain(|b| b.left_behind(&kerbs, f));
    if beside == known {
        return Ok(());
    }
    bridge::json_record_write(RECORD, &serde_json::to_string(&beside).map_err(|e| e.to_string())?)
}

fn left_behind(area: Option<[f64; 4]>) -> Result<Option<String>, String> {
    let f = unit();
    let beside = unmoved(read().into_iter().filter(|b| area.is_none_or(|a| within(a, b.plek))).collect(), f)?;
    if beside.is_empty() {
        return Ok(None);
    }
    let kerbs = kerbs_in(around(beside.iter().map(|(b, _)| b.plek), SEARCH_M * f))?;
    let off: Vec<(Beside, Option<f64>)> = beside
        .into_iter()
        .filter(|(b, _)| b.left_behind(&kerbs, f))
        .map(|(b, e)| {
            let gap = Shape::of(&e).and_then(|s| kerbs.iter().map(|k| s.gap(k) / f).min_by(f64::total_cmp)).filter(|m| *m <= SEARCH_M);
            (b, gap)
        })
        .collect();
    if off.is_empty() {
        return Ok(None);
    }
    api::note("naast_band", off.iter().map(|(b, gap)| serde_json::json!({"handle": b.handle, "soort": b.soort, "afstand_m": gap})).collect::<Vec<_>>());
    Ok(Some(said(&off)))
}

pub fn said_around(place: &[XY], f: f64) -> String {
    said_in(Some(around(place.iter().copied(), ROAD_M * f)))
}

pub fn said_in(area: Option<[f64; 4]>) -> String {
    left_behind(area).unwrap_or_else(|why| Some(format!(" {}", not_checked(&why)))).unwrap_or_default()
}

pub fn not_checked(why: &str) -> String {
    trf!("Wat tegen de band stond, is niet na te gaan ({}).", "What stood against the kerb could not be checked ({}).", why)
}

fn said(off: &[(Beside, Option<f64>)]) -> String {
    let mut kinds: BTreeMap<Kind, usize> = BTreeMap::new();
    off.iter().for_each(|(b, _)| *kinds.entry(b.soort).or_default() += 1);
    let counted: Vec<String> = kinds.into_iter().map(|(kind, n)| kind.counted(n)).collect();
    let mut named: Vec<String> = off.iter().take(NAMED).map(|(b, _)| b.handle.clone()).collect();
    if off.len() > NAMED {
        named.push(trf!("en nog {}", "and {} more", off.len() - NAMED));
    }
    let mut text = trf!(
        " Niet met de band meegegaan: {} ({}). Verplaats zelf wat tegen de band hoort.",
        " Did not move with the kerb: {} ({}). Move what belongs against the kerb yourself.",
        counted.join(tr(" en ", " and ")),
        named.join(", ")
    );
    let beside: Vec<f64> = off.iter().filter_map(|(_, gap)| *gap).filter(|gap| *gap >= 0.005).collect();
    if !beside.is_empty() {
        let (near, far) = beside.iter().fold((f64::MAX, f64::MIN), |a, g| (a.0.min(*g), a.1.max(*g)));
        let range = if far - near < 0.01 { num(far, 2) } else { format!("{} {} {}", num(near, 2), tr("tot", "to"), num(far, 2)) };
        text.push_str(&trf!(" Afstand tot de band is nu {} m.", " The distance to the kerb is now {} m.", range));
    }
    let across = off.iter().filter(|(_, gap)| gap.is_some_and(|g| g < 0.005)).count();
    if across > 0 {
        text.push_str(&trf!(" Bij {} loopt de band er nu tegenaan of overheen.", " At {} the kerb now touches it or runs across it.", across));
    }
    let without = off.iter().filter(|(_, gap)| gap.is_none()).count();
    if without > 0 {
        text.push_str(&trf!(" Bij {} ligt geen band meer.", " At {} there is no kerb any more.", without));
    }
    text
}
