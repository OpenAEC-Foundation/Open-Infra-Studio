use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::time::Instant;

use ocs_plugin_api::host::codec::{CadDocument, EntityType, Handle};
use ocs_plugin_api::host::{XRecordEntry, XRecordValue};
use serde_json::{json, Value as Json};
use uuid::Uuid;

use super::journal::{self, Cause, Change, Named};
use super::ground::Ground;
use super::kinds::{Kind, Kinds};
use super::record::{self, Layer, Origin, Read, Record, Status, Target, Value};
use super::shape::{self, Geometry, Ring};
use super::views::plan::{self, Placed};
use super::views::{Look, Looks, View};
use super::{copies, levels, originals, reconcile};
use crate::bridge;
use crate::gis::crs::{Placement, Transformer};
use crate::gis::vector::{self, Rect};
use crate::gis::site::Site;
use crate::lang::tr;
use crate::nlcs::LayerSpec;
use crate::sources::fetch::{self, Area};
use crate::sources::form::Form;
use crate::sources::meaning::{self, Part, Thing};

pub const VIEW_PATH: &[&str] = &["OPENINFRA", "VIEW"];
pub const DELIVERY_PATH: &[&str] = &["OPENINFRA", "DELIVERY"];

pub struct Request {
    pub form: Form,
    pub kinds: Kinds,
    pub layers: Vec<String>,
    pub area: Area,
    pub key: Option<String>,
    pub incomplete: bool,
    pub again: bool,
}

pub struct Setting {
    pub site: Site,
    pub unit_factor: f64,
    pub looks: Looks,
    pub datum: Option<u32>,
    pub plan_view: (Uuid, bool),
}

struct Ready {
    id: Uuid,
    stable: bool,
    kind: String,
    record: Record,
    shapes: Vec<EntityType>,
    views: Vec<EntityType>,
    original: String,
}

struct Delivered {
    delivery: Uuid,
    header: originals::Header,
    things: Vec<Ready>,
    report: Json,
}

pub struct Prepared {
    form: Form,
    kinds: Vec<Kind>,
    layers: Vec<LayerSpec>,
    deliveries: Vec<Delivered>,
    plan_view: (Uuid, bool),
    looks: Looks,
    again: bool,
    timings: BTreeMap<&'static str, u64>,
}

fn path(parts: &[&str]) -> Vec<String> {
    parts.iter().map(|s| s.to_string()).collect()
}

pub fn project_datum(site: &Site) -> Option<u32> {
    crate::gis::crs::in_netherlands(site.lon, site.lat).then_some(5709)
}

pub fn plan_view() -> Result<(Uuid, bool), String> {
    for (name, entries) in bridge::xrecords_list(&path(VIEW_PATH))? {
        if entries.first().and_then(|e| e.value.as_string()) == Some("plan") {
            let frozen = entries.get(1).and_then(|e| e.value.as_bool()).unwrap_or(false);
            if let Ok(id) = Uuid::parse_str(&name) {
                return Ok((id, frozen));
            }
        }
    }
    Ok((Uuid::new_v4(), false))
}

fn view_record(id: Uuid, looks: &Looks) -> Named {
    let standard = serde_json::to_value(looks.standard).ok().and_then(|v| v.as_str().map(str::to_string)).unwrap_or_default();
    (
        id.simple().to_string().to_uppercase(),
        vec![
            XRecordEntry::string(1, "plan".to_string()),
            XRecordEntry::new(290, XRecordValue::Bool(false)),
            XRecordEntry::string(1, standard),
            XRecordEntry::string(1, looks.language.to_string()),
            XRecordEntry::new(40, XRecordValue::Double(looks.scale)),
        ],
    )
}

fn reach_of<'a>(mut points: impl Iterator<Item = &'a [f64; 2]>, area: Option<Rect>, cut: bool) -> Reach {
    match area {
        Some(r) if points.any(|p| !vector::inside(*p, r)) => if cut { Reach::Cut } else { Reach::Outside },
        _ => Reach::Inside,
    }
}

fn geometry(parts: &[Part], to: &dyn Fn(f64, f64) -> Result<[f64; 2], String>, area: Option<Rect>, cut: bool) -> Result<(Geometry, Placed, Reach), String> {
    use meaning::Geometry as G;
    let placed = match parts.first().map(|p| &p.geometry) {
        Some(G::Point(v)) => Placed::Point { at: to(v.x, v.y)?, radius: 0.0 },
        Some(G::Line(_)) => {
            let mut lines = Vec::new();
            for part in parts {
                if let G::Line(vs) = &part.geometry {
                    lines.push(vs.iter().map(|v| to(v.x, v.y)).collect::<Result<Vec<_>, _>>()?);
                }
            }
            Placed::Lines(lines)
        }
        Some(G::Ring(_)) => {
            let mut polygons: Vec<Vec<Vec<[f64; 2]>>> = Vec::new();
            let mut at: HashMap<usize, usize> = HashMap::new();
            for (i, part) in parts.iter().enumerate() {
                let G::Ring(vs) = &part.geometry else { continue };
                let ring = vs.iter().map(|v| to(v.x, v.y)).collect::<Result<Vec<_>, _>>()?;
                match part.hole_of.and_then(|o| at.get(&o)) {
                    Some(&p) => polygons[p].push(ring),
                    None => {
                        at.insert(i, polygons.len());
                        polygons.push(vec![ring]);
                    }
                }
            }
            Placed::Areas(polygons)
        }
        None => return Err(tr("geen geometrie", "no geometry").into()),
    };
    fitted(placed, area, cut)
}

pub(crate) fn fitted(placed: Placed, area: Option<Rect>, cut: bool) -> Result<(Geometry, Placed, Reach), String> {
    let outside = || -> String { tr("ligt buiten het projectgebied", "lies outside the project area").into() };
    match placed {
        Placed::Point { at, radius } => Ok((Geometry::Point([at[0], at[1], 0.0]), Placed::Point { at, radius }, reach_of(std::iter::once(&at), area, cut))),
        Placed::Lines(mut lines) => {
            let reach = reach_of(lines.iter().flatten(), area, cut);
            if let (Reach::Cut, Some(r)) = (reach, area) {
                lines = lines.iter().flat_map(|l| vector::clip_line(l, r)).filter(|l| l.len() > 1).collect();
                if lines.is_empty() {
                    return Err(outside());
                }
            }
            Ok((Geometry::Lines(lines.iter().map(|l| l.iter().map(|p| [p[0], p[1], 0.0]).collect()).collect()), Placed::Lines(lines), reach))
        }
        Placed::Areas(mut polygons) => {
            let reach = reach_of(polygons.iter().flatten().flatten(), area, cut);
            if let (Reach::Cut, Some(r)) = (reach, area) {
                polygons = polygons.iter().map(|rings| vector::clip_area(rings, r)).filter(|rings| !rings.is_empty()).collect();
                if polygons.is_empty() {
                    return Err(outside());
                }
            }
            Ok((Geometry::Areas(polygons.clone()), Placed::Areas(polygons), reach))
        }
    }
}

fn source_of(thing: &Thing, feature: &Json) -> Option<String> {
    thing.identifier.clone().or_else(|| meaning::text(&feature["id"]))
}

fn content(text: &str) -> u64 {
    text.bytes().fold(0xcbf2_9ce4_8422_2325, |h, b| (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3))
}

#[derive(Default)]
struct Here {
    ids: HashMap<(String, String, String), Uuid>,
    contents: HashMap<(String, String, u64), Uuid>,
}

fn kind_name(kind: &str) -> String {
    kind.split('@').next().unwrap_or(kind).to_string()
}

impl Here {
    fn delivered(&self, t: &Ready) -> Option<Uuid> {
        let o = t.record.origin.as_ref()?;
        let kind = kind_name(&t.kind);
        match (&o.source, t.stable) {
            (Some(source), true) => self.ids.get(&(kind, o.layer.clone(), source.clone())).copied(),
            _ => self.contents.get(&(kind, o.layer.clone(), o.content)).copied(),
        }
    }
}

fn supplier(address: &str) -> String {
    address.trim_end_matches('/').to_ascii_lowercase()
}

pub(crate) fn datum_of(thing: &Thing) -> (Option<u32>, bool) {
    let mut count: BTreeMap<u32, usize> = BTreeMap::new();
    let mut missing = false;
    for v in thing.properties.values() {
        if let Value::Elevation(e) = v {
            match e.datum() {
                Some(d) => *count.entry(d).or_default() += 1,
                None => missing = true,
            }
        }
    }
    (count.into_iter().max_by_key(|(_, n)| *n).map(|(d, _)| d), missing)
}

pub(crate) fn record_of(kind: &Kind, thing: &Thing, origin: Origin) -> Record {
    let mut r = Record::new(&kind.id());
    r.status.push((Layer::Supplied, thing.status));
    r.datum = datum_of(thing).0;
    r.origin = Some(origin);
    for (name, v) in &thing.properties {
        r.set(name, Layer::Supplied, v.clone());
    }
    for (role, target) in &thing.relations {
        r.relations.push((role.clone(), Target::Source(target.trim_start_matches("src:").to_string())));
    }
    r.measured = thing.measured.clone();
    r
}

pub(crate) struct Built {
    pub shapes: Vec<(u32, Option<Ring>, EntityType)>,
    pub placed: Placed,
    pub layer: LayerSpec,
}

pub(crate) fn shape_look(kind: &Kind, r: &Record, looks: &Looks) -> Look {
    let term = |p: &str| match r.effective(p) {
        Some(Value::Term(t)) => Some(t.clone()),
        _ => None,
    };
    looks.look(&kind.kind, View::Shape, status_of(r), &term)
}

pub(crate) fn wear(e: &mut EntityType, look: &Look) {
    let c = e.common_mut();
    c.layer = look.layer.name.clone();
    match &look.linetype {
        Some(linetype) => c.linetype = linetype.clone(),
        None if c.linetype.eq_ignore_ascii_case(super::views::DISUSED) => c.linetype = String::new(),
        None => {}
    }
}

pub(crate) fn build(kind: &Kind, id: Uuid, r: &mut Record, geometry: Geometry, mut placed: Placed, looks: &Looks, unit_factor: f64) -> Result<Built, String> {
    let look = shape_look(kind, r, looks);
    let radius = match (&kind.bind, &geometry) {
        (Some(bind), Geometry::Point(_)) => Some(match r.value(kind, &bind.radius.half_of) {
            Value::Number(d) if d > 0.0 => d / 2.0 * unit_factor,
            _ => bind.radius.placeholder * unit_factor,
        }),
        (None, Geometry::Point(_)) => Some(looks.paper(1.0)),
        _ => None,
    };
    if let (Placed::Point { radius: at, .. }, Some(radius)) = (&mut placed, radius) {
        *at = radius;
    }
    let parts = shape::parts(&geometry, &look.layer.name, radius);
    r.fp = shape::fingerprint(parts.iter().map(|p| &p.entity));
    let data = r.encode()?;
    let ltscale = looks.paper(1.0);
    let shapes = parts
        .into_iter()
        .map(|p| {
            let mut e = p.entity;
            wear(&mut e, &look);
            let c = e.common_mut();
            c.linetype_scale = ltscale;
            c.extended_data.add_record(crate::identity::thing_part(id, p.part, p.ring, p.path));
            c.extended_data.add_record(data.clone());
            (p.part, p.ring, e)
        })
        .collect();
    Ok(Built { shapes, placed, layer: look.layer })
}

fn ready(kind: &Kind, thing: &Thing, origin: Origin, stable: bool, setting: &Setting, transform: &Transformer, area: Option<Rect>, layers: &mut BTreeMap<String, LayerSpec>) -> Result<(Ready, Reach), String> {
    let to = |x: f64, y: f64| -> Result<[f64; 2], String> { Ok(setting.site.to_drawing(transform.apply([x, y])?, setting.unit_factor)) };
    let (geometry, placed, reach) = geometry(&thing.parts, &to, area, kind.cut_at_area)?;
    let id = Uuid::new_v4();
    let mut r = record_of(kind, thing, origin);
    let built = build(kind, id, &mut r, geometry, placed, &setting.looks, setting.unit_factor)?;
    layers.entry(built.layer.name.clone()).or_insert(built.layer);
    let views = if setting.plan_view.1 {
        Vec::new()
    } else {
        plan::views(kind, &setting.looks, id, setting.plan_view.0, status_of(&r), &built.placed, &|n| r.value(kind, n))
            .into_iter()
            .map(|d| {
                layers.entry(d.layer.name.clone()).or_insert(d.layer);
                d.entity
            })
            .collect()
    };
    Ok((Ready { id, stable, kind: kind.id(), record: r, shapes: built.shapes.into_iter().map(|(_, _, e)| e).collect(), views, original: String::new() }, reach))
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Reach {
    Inside,
    Cut,
    Outside,
}

fn area_in_drawing(area: &Area, setting: &Setting, placement: &Placement) -> Option<Rect> {
    let transform = placement.transformer(&area.crs, &setting.site.crs).ok()?;
    let [x0, y0, x1, y1] = area.bbox;
    let corners: Vec<[f64; 2]> = [[x0, y0], [x1, y0], [x1, y1], [x0, y1]].into_iter().map(|c| transform.apply(c).map(|p| setting.site.to_drawing(p, setting.unit_factor))).collect::<Result<_, _>>().ok()?;
    let fold = |pick: fn(f64, f64) -> f64, i: usize, start: f64| corners.iter().map(|c| c[i]).fold(start, pick);
    Some([fold(f64::min, 0, f64::INFINITY), fold(f64::min, 1, f64::INFINITY), fold(f64::max, 0, f64::NEG_INFINITY), fold(f64::max, 1, f64::NEG_INFINITY)])
}

fn unknowns(things: &[Ready]) -> BTreeMap<String, BTreeMap<String, usize>> {
    let mut out: BTreeMap<String, BTreeMap<String, usize>> = BTreeMap::new();
    for t in things {
        for (name, values) in &t.record.properties {
            for (_, v) in values {
                if let Value::Unknown(reason) = v {
                    let reason = serde_json::to_value(reason).ok().and_then(|v| v.as_str().map(str::to_string)).unwrap_or_default();
                    *out.entry(name.clone()).or_default().entry(reason).or_default() += 1;
                }
            }
        }
    }
    out
}

pub fn prepare(request: Request, setting: Setting, cancelled: &dyn Fn() -> bool, progress: &dyn Fn(String)) -> Result<Prepared, String> {
    let mut timings = BTreeMap::new();
    let t0 = Instant::now();
    let form_id = format!("{}@{}", request.form.id, request.form.revision);
    let mut layers = BTreeMap::new();
    let mut used: BTreeMap<String, Kind> = BTreeMap::new();
    let mut deliveries = Vec::new();
    let language = if crate::lang::current() == crate::lang::Lang::Nl { "nl" } else { "en" };
    let called = request.form.name.get(language).or_else(|| request.form.name.get("en")).cloned().unwrap_or_else(|| request.form.id.clone());
    for layer in &request.layers {
        progress(format!("{called}: {}", tr("ophalen bij de leverancier…", "fetching from the supplier…")));
        let fetched = Instant::now();
        let delivery = fetch::fetch(fetch::Request { form: &request.form, layer, area: request.area.clone(), key: request.key.as_deref(), most: None, cancelled })?;
        *timings.entry("fetch_ms").or_default() += fetched.elapsed().as_millis() as u64;
        if cancelled() {
            return Err(cancelled_text());
        }
        let short: Vec<String> = delivery.short.iter().map(fetch::Short::says).collect();
        let mut report = json!({
            "layer": layer,
            "delivered": delivery.features.len(),
            "count": delivery.count,
            "all_fetched": delivery.complete,
            "supplier_complete": request.form.meaning(layer).map_or("unknown", |m| if m.proven_complete() { "yes" } else if m.complete == crate::sources::form::Complete::No && !m.unproven().contains("complete") { "no" } else { "unknown" }),
            "short": short,
            "notes": delivery.notes,
            "crs": delivery.crs,
        });
        let left_out: usize = delivery.notes.iter().map(|n| if let fetch::Note::FilteredHere { dropped, .. } = n { *dropped } else { 0 }).sum();
        if left_out > 0 {
            report["left_out"] = json!(left_out);
        }
        if delivery.notes.iter().any(|n| matches!(n, fetch::Note::FilteredThere { .. })) {
            report["left_out_at_supplier"] = json!(true);
        }
        if !delivery.complete && !request.incomplete {
            report["placed"] = json!(0);
            report["held_back"] = json!(tr("De levering is onvolledig en is niet geplaatst. Geef INCOMPLETE=ja om haar toch te plaatsen; ze blijft dan gemarkeerd.", "The delivery is incomplete and was not placed. Give INCOMPLETE=yes to place it anyway; it then stays marked."));
            deliveries.push(Delivered { delivery: Uuid::new_v4(), header: Default::default(), things: Vec::new(), report });
            continue;
        }
        progress(format!("{called}: {} {}", delivery.features.len(), tr("objecten ontvangen, omzetten naar de tekening…", "objects received, turning them into drawing objects…")));
        let read = Instant::now();
        let outcome = meaning::objects(&request.form, layer, &request.kinds, &delivery.features)?;
        *timings.entry("meaning_ms").or_default() += read.elapsed().as_millis() as u64;
        let placement = Placement::start();
        let transform = request.form.placing(layer, &placement, &delivery.crs, &setting.site.crs)?;
        transform.rounded_to(fetch::rounding(&delivery.features, &delivery.crs));
        let area = area_in_drawing(&request.area, &setting, &placement);
        let mut reached: BTreeMap<&str, usize> = BTreeMap::new();
        let stable = request.form.meaning(layer).is_some_and(|m| m.proven_stable());
        let mut seen = std::collections::BTreeMap::<&str, usize>::new();
        for identifier in outcome.things.iter().filter_map(|t| t.identifier.as_deref()) {
            *seen.entry(identifier).or_default() += 1;
        }
        let repeated: usize = seen.values().filter(|n| **n > 1).sum();
        if repeated > 0 {
            report["repeated_identifiers"] = json!(repeated);
            report["repeated_example"] = json!(seen.iter().filter(|(_, n)| **n > 1).map(|(id, n)| format!("{id} ×{n}")).take(3).collect::<Vec<_>>());
        }
        if outcome.copies > 0 {
            report["copies"] = json!(outcome.copies);
        }
        let id = Uuid::new_v4();
        let mut refused: Vec<Json> = outcome.refused.iter().map(|r| json!({"row": r.row, "reason": r.reason})).collect();
        let mut features = delivery.features;
        let mut things = Vec::with_capacity(outcome.things.len());
        let mut datums: BTreeMap<String, usize> = BTreeMap::new();
        let (mut missing, mut differs) = (0usize, 0usize);
        let built = Instant::now();
        for thing in &outcome.things {
            if cancelled() {
                return Err(cancelled_text());
            }
            let Some(kind) = request.kinds.get(&thing.kind) else { continue };
            let feature = std::mem::take(&mut features[thing.row]);
            let source = source_of(thing, &feature);
            let original = feature.to_string();
            let origin = Origin { form: form_id.clone(), layer: layer.clone(), delivery: id, row: things.len() as u32, content: content(&original), source: source.clone(), version: thing.version.clone(), quality: thing.quality.clone() };
            let made = ready(kind, thing, origin, stable && thing.identifier.is_some(), &setting, &transform, area, &mut layers);
            placement.end_object(made.is_ok());
            match made {
                Ok((mut r, reach)) => {
                    match reach {
                        Reach::Cut => *reached.entry("cut_at_area").or_default() += 1,
                        Reach::Outside => *reached.entry("reach_outside_area").or_default() += 1,
                        Reach::Inside => {}
                    }
                    let (datum, without) = datum_of(thing);
                    if let Some(d) = datum {
                        *datums.entry(format!("EPSG:{d}")).or_default() += 1;
                        if setting.datum.is_some_and(|p| p != d) {
                            differs += 1;
                        }
                    }
                    if without {
                        missing += 1;
                    }
                    r.original = original;
                    used.entry(kind.id()).or_insert_with(|| kind.clone());
                    things.push(r);
                }
                Err(reason) => refused.push(json!({"row": thing.row, "source": source, "reason": reason})),
            }
        }
        drop(features);
        *timings.entry("build_ms").or_default() += built.elapsed().as_millis() as u64;
        for (what, n) in reached {
            report[what] = json!(n);
        }
        report["refused"] = json!(refused.len());
        refused.truncate(50);
        report["refusals"] = Json::Array(refused);
        report["unknown"] = json!(unknowns(&things));
        report["absent_fields"] = json!(outcome.absent_fields);
        if let Some(note) = request.form.terms_note() {
            report["terms"] = json!(note);
        }
        if let Some(quality) = request.form.meaning(layer).and_then(|m| m.quality.as_ref()) {
            let mut words: BTreeMap<String, usize> = BTreeMap::new();
            for t in &things {
                if let Some(word) = t.record.origin.as_ref().and_then(|o| o.quality.clone()) {
                    *words.entry(word).or_default() += 1;
                }
            }
            report["quality"] = json!({"supplier_says": quality.statements(), "field": quality.from, "per_object": words});
        }
        if let Some(answered) = request.form.answered_for() {
            report["use_answered_by"] = json!(answered);
        }
        if request.form.meaning(layer).is_some_and(|m| m.status.is_none()) {
            report["status_unstated"] = json!(tr("Het formulier zegt niets over de status; alles staat er met status onbekend.", "The form says nothing about status; everything was placed with status unknown."));
        }
        let accuracy = transform.accuracy();
        let position = placement.note(&setting.site.crs).unwrap_or_else(|| if accuracy.metres() == 0.0 {
            tr("Geen omzetting nodig: de posities staan precies zoals de leverancier ze levert; hoe nauwkeurig ze zijn, zegt alleen de leverancier.", "No conversion needed: positions are exactly as the supplier delivers them; how accurate they are is the supplier's to say.").into()
        } else {
            accuracy.describe()
        });
        report["position"] = json!({
            "metres": accuracy.metres().is_finite().then(|| accuracy.metres()),
            "says": position,
        });
        report["datum"] = json!({
            "project": setting.datum.map(|d| format!("EPSG:{d}")),
            "things": datums,
            "differs": differs,
            "missing": missing,
        });
        let header = originals::Header {
            form: form_id.clone(),
            address: request.form.url.clone(),
            area: serde_json::to_string(&request.area).unwrap_or_default(),
            time: delivery.at.clone(),
            count: things.len() as u32,
            licence: request.form.licence_said(),
            attribution: request.form.attribution.clone(),
            complete: delivery.complete,
            fields: Vec::new(),
            crs: delivery.crs.clone(),
            quality: request.form.meaning(layer).and_then(|m| m.quality.as_ref()).map(|q| q.statements()).unwrap_or_default(),
            position,
            updated: delivery.updated.clone().unwrap_or_default(),
            said: originals::Said::of(request.form.meaning(layer)),
            layer: layer.to_string(),
        };
        deliveries.push(Delivered { delivery: id, header, things, report });
    }
    timings.insert("prepare_ms", t0.elapsed().as_millis() as u64);
    Ok(Prepared { form: request.form, kinds: used.into_values().collect(), layers: layers.into_values().collect(), deliveries, plan_view: setting.plan_view, looks: setting.looks, again: request.again, timings })
}

impl Prepared {
    pub fn incomplete(&self) -> Vec<String> {
        self.deliveries.iter().filter(|d| !d.header.complete && !d.things.is_empty()).flat_map(|d| d.report["short"].as_array().cloned().unwrap_or_default()).filter_map(|s| s.as_str().map(str::to_owned)).collect()
    }
}

pub fn cancelled_text() -> String {
    tr("Afgebroken; de tekening is niet veranderd.", "Cancelled; the drawing is unchanged.").into()
}

fn unavailable() -> String {
    tr("de gedeelde weergave van de tekening is niet beschikbaar", "the shared view of the drawing is unavailable").into()
}

fn earlier_deliveries() -> Result<HashMap<Uuid, originals::Header>, String> {
    let mut out = HashMap::new();
    for d in super::present::delivery_list()? {
        if let Some(header) = bridge::xrecords_read(&originals::path(&d), &["HEADER"])?.into_iter().next().and_then(|(_, e)| originals::read_header(&e)) {
            out.insert(d, header);
        }
    }
    Ok(out)
}

fn here(doc: &CadDocument, form: &Form, earlier: &HashMap<Uuid, originals::Header>) -> Here {
    let ours = supplier(&form.url);
    let same = |o: &Origin| o.form.split('@').next() == Some(form.id.as_str()) || earlier.get(&o.delivery).is_some_and(|h| supplier(&h.address) == ours);
    let mut found = Here::default();
    for e in doc.entities() {
        let Some(data) = e.common().extended_data.get_record(record::APP) else { continue };
        if let Read::Thing(r) = Record::decode(data) {
            let kind = kind_name(&r.kind);
            if let Some(o) = r.origin.filter(same) {
                found.contents.insert((kind.clone(), o.layer.clone(), o.content), o.delivery);
                if let Some(source) = o.source {
                    found.ids.insert((kind, o.layer, source), o.delivery);
                }
            }
        }
    }
    found
}

fn already_from(found: BTreeMap<Uuid, usize>, earlier: &HashMap<Uuid, originals::Header>) -> Json {
    Json::Array(
        found
            .into_iter()
            .map(|(d, count)| {
                let h = earlier.get(&d);
                json!({"delivery": d, "form": h.map(|h| h.form.clone()), "time": h.map(|h| h.time.clone()), "count": count})
            })
            .collect(),
    )
}

pub fn write(mut p: Prepared) -> Result<(Json, Vec<(Uuid, Vec<Handle>)>), String> {
    let t0 = Instant::now();
    let earlier = earlier_deliveries()?;
    let doc = bridge::view().ok_or_else(unavailable)?;
    let here = here(&doc, &p.form, &earlier);
    let layers_here: HashSet<String> = doc.layers.iter().map(|l| l.name.to_ascii_uppercase()).collect();
    drop(doc);
    let again = p.again;
    let mut found: BTreeMap<Uuid, usize> = BTreeMap::new();
    for d in &mut p.deliveries {
        let mut there = 0usize;
        d.things.retain(|t| match here.delivered(t) {
            Some(delivery) => {
                *found.entry(delivery).or_default() += 1;
                there += 1;
                again
            }
            None => true,
        });
        d.report["already"] = json!(there);
        d.report["placed"] = json!(d.things.len());
        let anonymous = d.things.iter().filter(|t| t.record.origin.as_ref().is_some_and(|o| o.source.is_none())).count();
        if anonymous > 0 {
            d.report["without_identifier"] = json!(anonymous);
        }
        d.header.count = d.things.len() as u32;
        for (row, t) in d.things.iter_mut().enumerate() {
            if let Some(o) = t.record.origin.as_mut() {
                if o.row != row as u32 {
                    o.row = row as u32;
                    let data = t.record.encode()?;
                    for e in &mut t.shapes {
                        e.common_mut().extended_data.upsert_record(data.clone());
                    }
                }
            }
        }
    }
    p.timings.insert("dedup_ms", t0.elapsed().as_millis() as u64);
    let placed: usize = p.deliveries.iter().map(|d| d.things.len()).sum();
    let already: usize = found.values().sum();
    let mut report = json!({
        "form": format!("{}@{}", p.form.id, p.form.revision),
        "placed": placed,
        "already": already,
        "already_from": already_from(found, &earlier),
        "again": again,
        "refused": p.deliveries.iter().map(|d| d.report["refused"].as_u64().unwrap_or(0)).sum::<u64>(),
        "standard": p.looks.standard,
        "layers": p.deliveries.iter().map(|d| d.report.clone()).collect::<Vec<_>>(),
    });
    if placed == 0 && p.deliveries.iter().any(|d| d.report["held_back"].is_string()) {
        return Err(says(&report));
    }
    if placed == 0 {
        report["timings"] = json!(p.timings);
        return Ok((report, Vec::new()));
    }
    let built = Instant::now();
    let mut burst = bridge::Burst { label: tr("Open Infra: bron plaatsen", "Open Infra: place source").into(), ..Default::default() };
    for spec in p.layers.iter().filter(|s| !layers_here.contains(&s.name.to_ascii_uppercase())) {
        let (linetype, config) = bridge::layer_to_add(spec);
        burst.linetypes.extend(linetype);
        burst.layers.push(config);
    }
    let linetypes: BTreeSet<String> = p.deliveries.iter().flat_map(|d| &d.things).flat_map(|t| &t.shapes).map(|e| e.common().linetype.clone()).filter(|l| !l.is_empty() && !l.eq_ignore_ascii_case("ByLayer")).collect();
    burst.linetypes.extend(linetypes.iter().filter_map(|l| bridge::linetype_create(l)));
    let mut ids = Vec::with_capacity(placed);
    let mut extent = None;
    for d in &mut p.deliveries {
        for t in &mut d.things {
            ids.push(t.id);
            t.shapes.iter().for_each(|e| super::present::grow(&mut extent, e));
            burst.entities.append(&mut t.shapes);
            burst.entities.append(&mut t.views);
        }
    }
    let count = burst.entities.len();
    let mut puts: Vec<bridge::Put> = Vec::new();
    let mut list: Vec<String> = bridge::xrecords_list(&path(DELIVERY_PATH))?
        .into_iter()
        .filter(|(n, _)| n.eq_ignore_ascii_case("LIST"))
        .flat_map(|(_, e)| e.into_iter().filter_map(|e| e.value.as_string().map(str::to_string)))
        .collect();
    let first = list.is_empty();
    for d in &mut p.deliveries {
        if d.things.is_empty() {
            continue;
        }
        let store = originals::path(&d.delivery);
        let (name, entries) = originals::header(&d.header);
        puts.push((store.clone(), name, entries));
        let mut objects = Vec::with_capacity(originals::ROWS);
        let last = d.things.len() - 1;
        for (n, t) in d.things.iter_mut().enumerate() {
            objects.push((t.record.origin.as_ref().and_then(|o| o.source.clone()), std::mem::take(&mut t.original)));
            if objects.len() == originals::ROWS || n == last {
                let (name, entries) = originals::row(originals::row_of(n as u32), &objects)?;
                puts.push((store.clone(), name, entries));
                objects.clear();
            }
        }
        let (name, entries) = originals::things(d.things.iter().map(|t| t.id));
        puts.push((store.clone(), name, entries));
        list.push(d.delivery.to_string());
    }
    puts.push((path(DELIVERY_PATH), "LIST".into(), list.into_iter().map(|d| XRecordEntry::string(1, d)).collect()));
    for kind in &p.kinds {
        let (name, entries) = copies::kind(kind)?;
        puts.push((path(copies::KIND_PATH), name, entries));
    }
    let (name, entries) = copies::form(&p.form)?;
    puts.push((path(copies::FORM_PATH), name, entries));
    if !p.plan_view.1 {
        let (name, entries) = view_record(p.plan_view.0, &p.looks);
        puts.push((path(VIEW_PATH), name, entries));
    }
    let mut j = journal::read(&bridge::xrecords_list(&path(journal::PATH))?)?;
    for d in &p.deliveries {
        for t in &d.things {
            j.checkpoint.set(t.id, 1, &t.kind);
        }
    }
    let (person, people) = super::who()?;
    puts.extend(people);
    let delivery = p.deliveries.iter().find(|d| !d.things.is_empty()).map(|d| d.delivery).unwrap_or_default();
    let change = Change { seq: j.next, time: chrono::Local::now().format("%Y-%m-%dT%H:%M:%S%z").to_string(), person, cause: Cause::Import(delivery), count: placed as u32, things: Vec::new() };
    let mut records = journal::buckets(&j.checkpoint, &ids);
    records.push(journal::kinds(&j.checkpoint));
    records.push(journal::change_record(&change)?);
    records.push(journal::head(change.seq + 1));
    puts.extend(records.into_iter().map(|(name, entries)| (path(journal::PATH), name, entries)));
    let before = bridge::xrecords_present(&puts.iter().map(|(p, n, _)| (p.clone(), n.clone())).collect::<Vec<_>>())?;
    let mut back = bridge::Burst { label: tr("Open Infra: bron teruggenomen", "Open Infra: source taken back").into(), ..Default::default() };
    for ((at, name, entries), old) in puts.into_iter().zip(before) {
        match old {
            Some(old) => {
                back.updates.push((at.clone(), name.clone(), old));
                burst.updates.push((at, name, entries));
            }
            None => {
                back.deletes.push((at.clone(), name.clone()));
                burst.creates.push((at, name, entries));
            }
        }
    }
    p.timings.insert("build_ms", built.elapsed().as_millis() as u64);
    let sent = Instant::now();
    let mut outcome = None;
    bridge::burst_checked(burst, || {
        p.timings.insert("post_ms", sent.elapsed().as_millis() as u64);
        let head = bridge::xrecords_read(&path(journal::PATH), &["HEAD"])?;
        p.timings.insert("burst_ms", sent.elapsed().as_millis() as u64);
        let checked = Instant::now();
        let doc = bridge::view().ok_or_else(unavailable)?;
        let index = reconcile::index(&doc);
        let touches_chambers = p.kinds.iter().any(|k| k.kind == levels::CHAMBER || k.relations.values().any(|to| to == levels::CHAMBER));
        let unit_factor = bridge::target().map_or(1.0, |t| t.unit_factor);
        let marked = if touches_chambers { levels::brought_by(&doc, &copies::kinds()?, unit_factor, &ids.iter().copied().collect()) } else { Vec::new() };
        let ground = if p.kinds.iter().any(levels::stands_on_ground) { Ground::read(&doc, unit_factor).ok().flatten() } else { None };
        let part = match ground {
            Some(g) => {
                let placed_ids: HashSet<Uuid> = ids.iter().copied().collect();
                let shown: Vec<_> = super::views::things(&doc).into_iter().filter(|s| placed_ids.contains(&s.id)).collect();
                levels::on_part_ground(&shown, &copies::kinds()?, &g)
            }
            None => BTreeMap::new(),
        };
        drop(doc);
        let drawn: Vec<(Uuid, Vec<Handle>)> = ids.iter().filter_map(|id| index.get(id).map(|h| (*id, h.clone()))).collect();
        let landed: usize = drawn.iter().map(|(_, h)| h.len()).sum();
        let journaled = head.first().and_then(|(_, e)| e.first()).and_then(|e| e.value.as_i32()) == Some(change.seq as i32 + 1);
        p.timings.insert("check_ms", checked.elapsed().as_millis() as u64);
        let whole = landed == count && journaled;
        if !whole {
            back.removes = drawn.iter().flat_map(|(_, h)| h.iter().copied()).collect();
        }
        outcome = Some((drawn, marked, part, landed, journaled));
        Ok((!whole).then_some(back))
    })?;
    let (drawn, marked, part, landed, journaled) = outcome.ok_or_else(unavailable)?;
    if landed != count || !journaled {
        return Err(format!(
            "{} ({landed} {} {count} {}{}). {}",
            tr("De bron kwam niet heel in de tekening en is teruggenomen", "The source did not land whole in the drawing and was taken back"),
            tr("van", "of"),
            tr("objecten", "entities"),
            if journaled { String::new() } else { format!("; {}", tr("het journaal is niet bijgewerkt", "the journal was not updated")) },
            tr(
                "Is een laag waarop de bron tekent vergrendeld, of werd er in de tekening gewerkt terwijl de bron werd geschreven, bijvoorbeeld iets ongedaan gemaakt? Los dat op en plaats de bron opnieuw.",
                "Is a layer the source draws on locked, or was the drawing changed while the source was being written, for instance by an undo? Then fix that and place the source again."
            ),
        ));
    }
    p.timings.insert("write_ms", t0.elapsed().as_millis() as u64);
    report["entities"] = json!(count);
    report["extent"] = json!(extent);
    report["first"] = json!(first);
    report["deliveries"] = json!(p.deliveries.iter().filter(|d| !d.things.is_empty()).map(|d| d.delivery).collect::<Vec<_>>());
    report["timings"] = json!(p.timings);
    if !marked.is_empty() {
        report["levels_conflict"] = json!({"count": marked.len(), "things": marked, "says": levels::says(&marked)});
    }
    if !part.is_empty() {
        report["ground_under_part"] = json!({"count": part.len(), "things": part.keys().collect::<Vec<_>>(), "says": levels::says_part_ground(&part)});
    }
    if placed <= 100 {
        report["things"] = json!(ids);
    }
    Ok((report, drawn))
}

pub fn says(report: &Json) -> String {
    let n = |k: &str| report[k].as_u64().unwrap_or(0);
    let mut parts = vec![format!("{}: {} {}", report["form"].as_str().unwrap_or(""), n("placed"), tr("geplaatst", "placed"))];
    if n("already") > 0 {
        let from: Vec<String> = report["already_from"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|d| format!("{} {} {} {}: {}", tr("levering", "delivery"), d["form"].as_str().unwrap_or("?"), tr("van", "of"), d["time"].as_str().unwrap_or("?"), d["count"]))
            .collect();
        let what = if report["again"] == true {
            tr("stonden er al en zijn op verzoek nog eens geplaatst", "were already there and were placed again as asked")
        } else {
            tr("stonden er al en zijn niet nog eens geplaatst; AGAIN=ja plaatst ze toch", "were already there and were not placed again; AGAIN=yes places them anyway")
        };
        parts.push(format!("{} {what} ({})", n("already"), from.join(", ")));
    }
    if n("refused") > 0 {
        parts.push(format!("{} {}", n("refused"), tr("geweigerd", "refused")));
    }
    if report["views_follow"].is_string() {
        parts.push(tr("de weergaven volgen zodra de tekening te lezen is", "the views follow as soon as the drawing can be read").to_string());
    }
    for layer in report["layers"].as_array().into_iter().flatten() {
        if let Some(held) = layer["held_back"].as_str() {
            parts.push(format!("{}: {held}", layer["layer"].as_str().unwrap_or("")));
        }
        if let Some(n) = layer["left_out"].as_u64() {
            parts.push(format!("{n} {}", tr("weggelaten door het filter van het formulier", "left out by the form's filter")));
        }
        if layer["left_out_at_supplier"] == true {
            parts.push(tr("het filter van het formulier liep bij de leverancier; hoeveel het uitsloot zegt hij niet", "the form's filter ran at the supplier, which does not say how many it excluded").to_string());
        }
        if let Some(n) = layer["copies"].as_u64() {
            parts.push(format!("{n} {}", tr("keer stuurde de leverancier een object dat er al was, gelijk in alles; één keer geplaatst", "times the supplier sent an object that was already there, equal in everything; placed once")));
        }
        if let Some(n) = layer["repeated_identifiers"].as_u64() {
            parts.push(format!("{n} {}", tr("objecten delen hun kenmerk met een ander; allemaal geplaatst, een update volgt ze niet op dat kenmerk", "objects share their identifier with another; all placed, an update does not follow them by it")));
        }
        if let Some(n) = layer["without_identifier"].as_u64() {
            parts.push(format!("{n} {}", tr("zonder kenmerk van de leverancier: een latere update kan ze niet volgen", "without an identifier from the supplier: a later update cannot follow them")));
        }
        if let Some(answered) = layer["use_answered_by"].as_str() {
            parts.push(answered.to_string());
        }
        if let Some(terms) = layer["terms"].as_str() {
            parts.push(terms.to_string());
        }
        if let Some(unstated) = layer["status_unstated"].as_str() {
            parts.push(unstated.to_string());
        }
        for s in layer["short"].as_array().into_iter().flatten().filter_map(Json::as_str) {
            parts.push(s.to_string());
        }
        if let Some(position) = layer["position"]["says"].as_str().filter(|_| layer["position"]["metres"] != 0.0) {
            parts.push(position.to_string());
        }
        let datum = &layer["datum"];
        if datum["differs"].as_u64().unwrap_or(0) + datum["missing"].as_u64().unwrap_or(0) > 0 {
            parts.push(format!("{} {} {}, {} {}", tr("hoogtes:", "elevations:"), datum["differs"], tr("in een ander peil dan het project", "in another datum than the project's"), datum["missing"], tr("zonder peil", "without datum")));
        }
    }
    parts.extend(report["levels_conflict"]["says"].as_str().map(str::to_string));
    parts.extend(report["ground_under_part"]["says"].as_str().map(str::to_string));
    parts.join("; ")
}

pub fn status_of(r: &Record) -> Status {
    r.status.iter().rev().map(|(_, s)| *s).next().unwrap_or(Status::Existing)
}
