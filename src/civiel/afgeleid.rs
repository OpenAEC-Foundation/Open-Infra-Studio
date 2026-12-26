use std::collections::{HashMap, HashSet};

use ocs_plugin_api::host::codec::{CadDocument, EntityType, Handle};
use serde::{Deserialize, Serialize};

use super::as_profiel::{self, Alignment, Pvi};
use super::corridor::{self, trf, Assembly};
use super::graaf::{self, UNREADABLE};
use super::terrein::{self, Tin};
use super::{api, data_value, labels, profieltype, riool, Ctx};
use crate::bridge;
use crate::gis::crs::XY;
use crate::lang::tr;

const RECORD: &str = "AFGELEID";
pub const CORRIDOR: &str = "corridor";
pub const JUNCTION: &str = "kruispunt";
pub const ROUNDABOUT: &str = "rotonde";
pub const MASS_HAUL: &str = "grondbalans";
pub const EARTHWORK: &str = "grondverzet";
pub const SHEETS: &str = "bladen";
const GROUND_STEP_M: f64 = 5.0;
const GROUND_ACROSS_M: f64 = 2.0;
const SAME_M: f64 = 0.0055;

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Drawn {
    soort: String,
    naam: String,
    eerste: String,
    vlakken: Vec<String>,
    bronnen: Vec<(String, String)>,
}

pub enum Source<'a> {
    Axis(Handle),
    Target(Handle),
    Profile(Handle),
    Assembly(&'a Assembly),
    Ground { axis: Handle, span: (f64, f64), reach: f64 },
    Surfaces(&'a [Handle]),
    AllSurfaces(char),
    Sections(Handle),
    Sewers { axis: Handle, reach: f64 },
}

impl Source<'_> {
    fn key(&self) -> Option<String> {
        let hex = |h: &Handle| api::handle_text(*h);
        Some(match self {
            Source::Axis(h) => format!("as:{}", hex(h)),
            Source::Target(h) => format!("doel:{}", hex(h)),
            Source::Profile(h) => format!("profiel:{}", hex(h)),
            Source::Assembly(a) => {
                profieltype::find(&a.name).ok().filter(|known| known == *a)?;
                format!("profieltype:{}", a.name)
            }
            Source::Ground { axis, span, reach } => format!("maaiveld:{}:{:.3}:{:.3}:{:.1}", hex(axis), span.0, span.1, reach),
            Source::Surfaces(hs) => format!("vlakken:{}", hs.iter().map(hex).collect::<Vec<_>>().join(",")),
            Source::AllSurfaces(status) => format!("status:{status}"),
            Source::Sections(h) => format!("secties:{}", hex(h)),
            Source::Sewers { axis, reach } => format!("riolen:{}:{:.1}", hex(axis), reach),
        })
    }
}

fn reason(key: &str) -> &'static str {
    match key.split(':').next().unwrap_or_default() {
        "as" => tr("as gewijzigd", "axis changed"),
        "doel" => tr("doellijn gewijzigd", "target line changed"),
        "profiel" => tr("ontwerpprofiel gewijzigd", "design profile changed"),
        "profieltype" => tr("profieltype gewijzigd", "assembly changed"),
        "maaiveld" => tr("maaiveld gewijzigd", "ground changed"),
        "secties" => tr("corridor gewijzigd", "corridor changed"),
        "riolen" => tr("riool gewijzigd", "sewer changed"),
        "status" if key.ends_with('B') => tr("maaiveld gewijzigd", "ground changed"),
        "status" => tr("ontwerpoppervlak gewijzigd", "design surface changed"),
        _ => tr("gebruikt oppervlak gewijzigd", "surface used is changed"),
    }
}

struct Reader<'a> {
    doc: &'a CadDocument,
    ground: graaf::Ground,
    f: f64,
    known: HashMap<String, Option<String>>,
}

impl<'a> Reader<'a> {
    fn new(doc: &'a CadDocument) -> Reader<'a> {
        Reader { doc, ground: graaf::Ground::read(doc), f: bridge::target().map_or(1.0, |t| t.unit_factor), known: HashMap::new() }
    }

    fn value(&mut self, key: &str) -> Option<String> {
        if let Some(v) = self.known.get(key) {
            return v.clone();
        }
        let v = self.read(key);
        self.known.insert(key.into(), v.clone());
        v
    }

    fn read(&mut self, key: &str) -> Option<String> {
        let doc = self.doc;
        let (kind, rest) = key.split_once(':')?;
        let entity = |hex: &str| api::parse_handle(hex).ok().and_then(|h| doc.get_entity(h));
        match kind {
            "as" => entity(rest).map(labels::entity_fingerprint),
            "doel" => entity(rest).map(line_fingerprint),
            "profiel" => {
                let axis = Alignment::from_entity(entity(rest)?)?;
                let pvis = corridor::profile_of(doc, api::parse_handle(rest).ok()?, &axis.name);
                Some(pvis.map_or_else(|| "geen".into(), |p| profile_fingerprint(&p)))
            }
            "profieltype" => {
                let a = profieltype::find(rest).ok()?;
                Some(labels::fingerprint(&[a.fill, a.cut, a.reach, a.superelevation, a.runoff], &[format!("{:?}", a.sides)]))
            }
            "maaiveld" => {
                let parts: Vec<&str> = rest.split(':').collect();
                let [axis, lo, hi, reach] = parts.as_slice() else { return None };
                let axis = Alignment::from_entity(entity(axis)?)?;
                let points = strip(&axis, (lo.parse().ok()?, hi.parse().ok()?), reach.parse().ok()?, self.f);
                Some(self.ground.fingerprint(&points))
            }
            "vlakken" => rest.split(',').map(|h| entity(h).map(surface_fingerprint)).collect::<Option<Vec<_>>>().map(joined),
            "status" => Some(joined(doc.model_space_entities().filter(|e| terrein::terrain_status(e) == rest.chars().next()).map(surface_fingerprint).collect())),
            "secties" => match corridor::sections_of(api::parse_handle(rest).ok()?) {
                Ok(found) => found.map(|c| labels::fingerprint(&c.rows.concat(), &[])),
                Err(e) => Some(format!("{UNREADABLE}{e}")),
            },
            "riolen" => {
                let (axis, reach) = rest.split_once(':')?;
                let axis = Alignment::from_entity(entity(axis)?)?;
                let ctx = super::Ctx::new(&super::settings()).ok()?;
                Some(sewers_fingerprint(doc, &ctx, &axis, reach.parse().ok()?))
            }
            _ => None,
        }
    }

    fn reasons(&mut self, d: &Drawn) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for (key, then) in &d.bronnen {
            let why = match self.value(key) {
                None if key.starts_with("profieltype:") => continue,
                None if key.starts_with("as:") => tr("as verwijderd", "axis removed").to_string(),
                None if key.starts_with("vlakken:") => tr("gebruikt oppervlak verwijderd", "surface used is removed").to_string(),
                Some(now) if now == *then => continue,
                Some(now) if now.starts_with(UNREADABLE) => now[UNREADABLE.len()..].to_string(),
                _ => reason(key).to_string(),
            };
            if !out.contains(&why) {
                out.push(why);
            }
        }
        out
    }
}

fn strip(axis: &Alignment, (lo, hi): (f64, f64), reach: f64, f: f64) -> Vec<XY> {
    let along = ((hi - lo) / GROUND_STEP_M).ceil().max(1.0) as usize;
    let across = (reach / GROUND_ACROSS_M).ceil() as i64;
    (0..=along)
        .flat_map(|i| {
            let (p, dir) = axis.at((lo + (hi - lo) * i as f64 / along as f64) * f);
            (-across..=across).map(move |j| {
                let o = if across == 0 { 0.0 } else { reach * j as f64 / across as f64 } * f;
                [p[0] + dir.sin() * o, p[1] - dir.cos() * o]
            })
        })
        .collect()
}

fn sewers_fingerprint(doc: &CadDocument, ctx: &super::Ctx, axis: &Alignment, reach: f64) -> String {
    let sewers = riool::lees(doc, ctx);
    let steps = (axis.length() / (GROUND_STEP_M * ctx.f)).ceil().max(1.0) as usize;
    let pipes = (0..=steps).flat_map(|i| {
        let (p, dir) = axis.at(axis.length() * i as f64 / steps as f64);
        let at = |o: f64| [p[0] + dir.sin() * o * ctx.f, p[1] - dir.cos() * o * ctx.f];
        riool::crossing(&sewers, ctx, at(-reach), at(reach), -reach).into_iter().map(move |pipe| format!("{i} {:.2} {:.3} {}", pipe.at, pipe.invert, pipe.label[0]))
    });
    joined(pipes.collect())
}

fn profile_fingerprint(pvis: &[Pvi]) -> String {
    labels::fingerprint(&pvis.iter().flat_map(|p| [p.s, p.z, p.l]).collect::<Vec<_>>(), &[])
}

fn line_fingerprint(e: &EntityType) -> String {
    match e {
        EntityType::Polyline3D(p) => labels::fingerprint(&p.vertices.iter().flat_map(|v| [v.position.x, v.position.y, v.position.z]).collect::<Vec<_>>(), &[]),
        EntityType::LwPolyline(p) => format!("{} {:.3}", labels::entity_fingerprint(e), p.elevation),
        _ => labels::entity_fingerprint(e),
    }
}

fn surface_fingerprint(e: &EntityType) -> String {
    labels::fingerprint(terrein::triangles_of(e).as_flattened().as_flattened(), &[])
}

fn joined(mut prints: Vec<String>) -> String {
    prints.sort();
    labels::fingerprint(&[], &prints)
}

fn read() -> Vec<Drawn> {
    bridge::json_record_read(RECORD).and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
}

fn standing(all: Vec<Drawn>) -> Result<Vec<Drawn>, String> {
    let firsts: Vec<Handle> = all.iter().filter_map(|d| api::parse_handle(&d.eerste).ok()).collect();
    let present: HashSet<Handle> = if firsts.is_empty() { HashSet::new() } else { bridge::entities(&firsts)?.into_iter().flatten().map(|e| e.common().handle).collect() };
    Ok(all.into_iter().filter(|d| api::parse_handle(&d.eerste).is_ok_and(|h| present.contains(&h))).collect())
}

pub fn sources(doc: &CadDocument, sources: &[Source]) -> Vec<(String, String)> {
    let mut reader = Reader::new(doc);
    sources.iter().filter_map(Source::key).filter_map(|k| reader.value(&k).filter(|v| !v.starts_with(UNREADABLE)).map(|v| (k, v))).collect()
}

pub fn register(soort: &str, naam: &str, first: Option<&Handle>, surfaces: &[Handle], bronnen: Vec<(String, String)>) -> Result<(), String> {
    let Some(first) = first else { return Ok(()) };
    let mut all = standing(read())?;
    let eerste = api::handle_text(*first);
    all.retain(|d| d.eerste != eerste);
    all.push(Drawn { soort: soort.into(), naam: naam.into(), eerste, vlakken: surfaces.iter().map(|h| api::handle_text(*h)).collect(), bronnen });
    bridge::json_record_write(RECORD, &serde_json::to_string(&all).map_err(|e| e.to_string())?)
}

pub fn axis_of(soort: &str, drawn: &[Handle]) -> Option<Handle> {
    let of_these = |d: &Drawn| d.soort == soort && api::parse_handle(&d.eerste).is_ok_and(|first| drawn.contains(&first));
    let keys = read().into_iter().filter(of_these).flat_map(|d| d.bronnen);
    keys.filter_map(|(key, _)| api::parse_handle(key.strip_prefix("as:")?).ok()).last()
}

fn objects_of(key: &str) -> Vec<Handle> {
    let handles = match key.split_once(':') {
        Some(("as" | "doel" | "profiel" | "vlakken", handles)) => handles,
        Some(("maaiveld", strip)) => strip.split(':').next().unwrap_or_default(),
        _ => return Vec::new(),
    };
    handles.split(',').filter_map(|h| api::parse_handle(h).ok()).collect()
}

pub fn objects_drawn_from() -> Vec<Handle> {
    let recorded = read().into_iter().flat_map(|d| d.bronnen).flat_map(|(key, _)| objects_of(&key));
    recorded.chain(corridor::standing_axes()).collect()
}

#[derive(Default)]
pub struct State {
    pub total: usize,
    pub stale: Vec<(String, String)>,
    pub unrecorded: Vec<String>,
}

impl State {
    pub fn stale_list(&self) -> Vec<String> {
        self.stale.iter().map(|(name, why)| format!("{name} ({why})")).collect()
    }
}

struct Older {
    name: String,
    first: Handle,
    corridor_on: Option<Handle>,
    off: Option<&'static str>,
}

impl Older {
    fn drawn(&self) -> Drawn {
        Drawn {
            soort: if self.corridor_on.is_some() { CORRIDOR } else { JUNCTION }.into(),
            naam: self.name.clone(),
            eerste: api::handle_text(self.first),
            vlakken: vec![api::handle_text(self.first)],
            bronnen: self.corridor_on.iter().map(|h| (format!("as:{}", api::handle_text(*h)), String::new())).collect(),
        }
    }
}

fn off_profile(points: impl Iterator<Item = [f64; 3]>, axis: &Alignment, pvis: Option<&[Pvi]>, f: f64, strictly_on: bool) -> Option<&'static str> {
    let pvis = pvis?;
    let mut off = None;
    for p in points {
        let (s, o) = axis.station_offset([p[0], p[1]]);
        if o.abs() > SAME_M * f {
            if strictly_on {
                return Some(tr("ligt niet op de as", "does not lie on the axis"));
            }
        } else if (as_profiel::design_z(pvis, s / f) - p[2] / f).abs() > SAME_M {
            off = Some(tr("ligt niet op het ontwerpprofiel", "does not lie on the design profile"));
        }
    }
    off
}

fn older(doc: &CadDocument, recorded: &HashSet<Handle>, f: f64) -> Result<Vec<Older>, String> {
    let mut out = Vec::new();
    for c in corridor::standing_corridors(doc)?.into_iter().filter(|c| !recorded.contains(&c.first)) {
        let off = match c.axis.and_then(|h| Some((h, Alignment::from_entity(doc.get_entity(h)?)?))) {
            None => Some(tr("as verwijderd", "axis removed")),
            Some((axis, al)) => {
                let pvis = corridor::profile_of(doc, axis, &al.name);
                let lines = c.drawn.iter().filter_map(|h| doc.get_entity(*h)).filter_map(|e| match e {
                    EntityType::Polyline3D(p) if data_value(e, "corridor").is_some() => Some(p),
                    _ => None,
                });
                off_profile(lines.flat_map(|p| p.vertices.iter().map(|v| [v.position.x, v.position.y, v.position.z])), &al, pvis.as_deref(), f, true)
            }
        };
        out.push(Older { name: c.name, first: c.first, corridor_on: c.axis, off });
    }
    for (kind, key, handles) in bridge::index_read() {
        let one_each = kind == MASS_HAUL;
        if !one_each && ![JUNCTION, ROUNDABOUT, SHEETS].contains(&kind.as_str()) {
            continue;
        }
        if !one_each && handles.iter().any(|h| recorded.contains(h)) {
            continue;
        }
        let present: Vec<EntityType> = bridge::entities(&handles)?.into_iter().flatten().collect();
        for e in present.iter().filter(|e| !recorded.contains(&e.common().handle)).take(if one_each { usize::MAX } else { 1 }) {
            let off = (kind == JUNCTION)
                .then(|| {
                    let axes = as_profiel::axes_named(doc, &data_value(e, "hoofdweg")?);
                    let [(axis, _, al)] = axes.as_slice() else { return None };
                    let pvis = corridor::profile_of(doc, *axis, &al.name);
                    off_profile(terrein::triangles_of(e).into_iter().flatten(), al, pvis.as_deref(), f, false)
                })
                .flatten();
            let name = match kind.as_str() {
                MASS_HAUL => format!("{} {key}", tr("Grondbalans", "Mass haul")),
                SHEETS => format!("{} {key}", tr("Bladen", "Sheets")),
                _ => key.clone(),
            };
            out.push(Older { name, first: e.common().handle, corridor_on: None, off });
        }
    }
    for (_, handles) in super::rerun::runs(super::grading::VOLUME_TOOL) {
        if handles.iter().any(|h| recorded.contains(h)) {
            continue;
        }
        if let Some(e) = bridge::entities(&handles)?.into_iter().flatten().next() {
            out.push(Older { name: tr("Grondverzet TIN-TIN", "Earthwork TIN to TIN").into(), first: e.common().handle, corridor_on: None, off: None });
        }
    }
    Ok(out)
}

fn follows(d: &Drawn, stale: &[Drawn]) -> Vec<String> {
    let surfaces: HashSet<&str> = d.bronnen.iter().filter_map(|(k, _)| k.strip_prefix("vlakken:")).flat_map(|hs| hs.split(',')).collect();
    let every = d.bronnen.iter().any(|(k, _)| k == "status:N");
    let sections: Option<String> = d.bronnen.iter().find_map(|(k, _)| k.strip_prefix("secties:")).map(|h| format!("as:{h}"));
    stale
        .iter()
        .filter(|s| {
            (every && !s.vlakken.is_empty())
                || s.vlakken.iter().any(|h| surfaces.contains(h.as_str()))
                || (s.soort == CORRIDOR && sections.as_ref().is_some_and(|axis| s.bronnen.iter().any(|(k, _)| k == axis)))
        })
        .map(|s| trf!("{} is verouderd", "{} is out of date", s.naam))
        .collect()
}

pub fn state(doc: &CadDocument, opt: &super::CivielOptions) -> Result<State, String> {
    let ctx = Ctx::new(opt)?;
    let recorded = standing(read())?;
    let known: HashSet<Handle> = recorded.iter().filter_map(|d| api::parse_handle(&d.eerste).ok()).collect();
    let mut reader = Reader::new(doc);
    let judged: Vec<(Drawn, Vec<String>)> = recorded
        .into_iter()
        .map(|d| {
            let why = reader.reasons(&d);
            (d, why)
        })
        .collect();
    let mut stale_designs: Vec<Drawn> = judged.iter().filter(|(d, why)| !why.is_empty() && !d.vlakken.is_empty()).map(|(d, _)| d.clone()).collect();
    let mut out = State::default();
    for o in older(doc, &known, ctx.f)? {
        out.total += 1;
        match o.off {
            Some(why) => {
                stale_designs.push(o.drawn());
                out.stale.push((o.name, why.into()));
            }
            None => out.unrecorded.push(o.name),
        }
    }
    for (d, mut why) in judged {
        out.total += 1;
        if d.vlakken.is_empty() {
            why.extend(follows(&d, &stale_designs));
        }
        if !why.is_empty() {
            out.stale.push((d.naam, why.join(", ")));
        }
    }
    let outdated: Vec<(String, Vec<Tin>)> = stale_designs
        .iter()
        .map(|d| (d.naam.clone(), d.vlakken.iter().filter_map(|h| api::parse_handle(h).ok()).filter_map(|h| doc.get_entity(h)).filter_map(|e| match e {
            EntityType::Mesh(m) => Some(Tin::of_mesh(m)),
            _ => None,
        }).collect()))
        .collect();
    for (name, why) in riool::outdated(&ctx, doc, &outdated) {
        out.total += 1;
        if !why.is_empty() {
            out.stale.push((name, why.join(", ")));
        }
    }
    Ok(out)
}
