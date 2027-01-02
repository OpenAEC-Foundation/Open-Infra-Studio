use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::time::{Duration, Instant};

use ocs_plugin_api::host::codec::{CadDocument, EntityType, Handle};
use serde::Serialize;
use serde_json::{json, Value as Json};
use uuid::Uuid;

use super::body::{self, Body};
use super::border::Borders;
use super::journal::{self, Cause, Journal, Patch};
use super::kinds::{another_kind, with_unit, without_revision, Kind, Kinds};
use super::reconcile::{self, Finding, Thing};
use super::record::{self, Layer, Origin, Record, Status, Value};
use super::shape::{self, Ring};
use super::views::plan::{self, Placed};
use super::views::spots;
use super::views::{self, Looks};
use super::{change, copies, originals, place};
use crate::bridge;
use crate::civiel::api::Args;
use crate::datum::Datum;
use crate::first_look::{content_of, FirstLook, FirstLooks};
use crate::gis::crs::{self, Placement, Transformer};
use crate::gis::site::Site;
use crate::lang::tr;
use crate::nlcs::LayerSpec;
use crate::sources::detail::StandsThere;
use crate::sources::fetch::{self, Area, Fault};
use crate::sources::form::{Form, Identity, Meaning, Part, PropertySource};
use crate::sources::rounded::Rounded;
use crate::sources::{city, meaning, own_file, people, series};
use crate::sources::update::{self as compare, Difference, Moved, Shape, Supplied};

fn path(parts: &[&str]) -> Vec<String> {
    parts.iter().map(|s| s.to_string()).collect()
}

fn language() -> &'static str {
    if crate::lang::current() == crate::lang::Lang::Nl { "nl" } else { "en" }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum What {
    Changed,
    New,
    Gone,
    LeftOut,
    Erased,
}

#[derive(Clone, Debug, Serialize)]
struct Conflict {
    property: String,
    now: Option<Value>,
    mine: Value,
    layer: Layer,
    needed: bool,
    other_meaning: bool,
}

#[derive(Clone, Debug, Serialize)]
struct Item {
    what: What,
    thing: Option<Uuid>,
    new: Option<usize>,
    kind_before: String,
    kind: String,
    source: Option<String>,
    difference: Difference,
    own: bool,
    conflicts: Vec<Conflict>,
    designed: Vec<(String, Value)>,
    shape_stays: bool,
    #[serde(skip)]
    stood: Option<Shape>,
    #[serde(skip)]
    body_erased: bool,
    relabelled: Option<(String, String)>,
    layers: Option<(String, String)>,
    renewed: bool,
    taken_out: BTreeMap<String, Vec<String>>,
    key: String,
}

impl Item {
    fn of(what: What, thing: Option<Uuid>, new: Option<usize>, kind: &str, source: Option<String>, own: bool) -> Item {
        Item { what, thing, new, kind_before: kind.to_owned(), kind: kind.to_owned(), source, difference: Difference::default(), own, conflicts: Vec::new(), designed: Vec::new(), shape_stays: false, stood: None, body_erased: false, relabelled: None, layers: None, renewed: false, taken_out: BTreeMap::new(), key: thing.map(|id| id.to_string()).unwrap_or_default() }
    }

    fn becomes_another_kind(&self) -> bool {
        another_kind(&self.kind_before, &self.kind)
    }

    fn without_what_tells_of_people(mut self, now: Option<&Meaning>, before: Option<&Meaning>) -> Item {
        let mut words = Vec::new();
        for (property, old, _) in &mut self.difference.properties {
            let Some(value) = old.as_ref().map(|old| json!(old)) else { continue };
            let meaning = [now, before].into_iter().flatten().find(|meaning| meaning.properties.contains_key(property.as_str()));
            let columns = meaning.map(|meaning| columns_behind(meaning, property)).unwrap_or_default();
            if people::is_left_out_of(meaning, &columns, &value) {
                words.extend(value["value"].as_str().map(str::to_owned));
                *old = Some(Value::Unknown(record::Reason::Placeholder));
                self.taken_out.insert(property.clone(), columns);
            }
        }
        for (column, old, _) in &mut self.difference.columns {
            if people::is_left_out_of(now, std::slice::from_ref(column), old) {
                *old = Json::Null;
                self.taken_out.insert(of_source_column(column), Vec::new());
            }
        }
        if let Some((old, _)) = self.difference.quality.as_mut().filter(|(old, _)| old.as_ref().is_some_and(|old| people::is_left_out_of(None, &[], &json!(old)))) {
            *old = None;
            self.taken_out.insert(QUALITY.into(), now.and_then(|meaning| meaning.quality.as_ref()?.from.clone()).into_iter().collect());
        }
        if let Some((old, _)) = self.relabelled.as_mut().filter(|(old, _)| words.iter().any(|word| old.contains(word.as_str()))) {
            *old = people::said_taken_out(&[]);
        }
        self
    }

    fn said_before(&self, what: &str, otherwise: impl FnOnce() -> String) -> String {
        self.taken_out.get(what).map_or_else(otherwise, |columns| people::said_taken_out(columns))
    }

    fn from_to(&self, before: Option<&Kind>, kind: Option<&Kind>, property: &str, old: Option<&Value>, new: Option<&Value>) -> String {
        format!("{} → {}", self.said_before(property, || said_in_its_reference(before, property, old, new)), said_in_its_reference(kind, property, new, old))
    }

    fn changes_the_reference(&self) -> impl Iterator<Item = &String> {
        self.difference.properties.iter().filter(|(_, old, new)| two_references(old.as_ref(), new.as_ref()).is_some()).map(|(property, ..)| property)
    }
}

const QUALITY: &str = "quality";

fn of_source_column(column: &str) -> String {
    format!("source:{column}")
}

pub(crate) fn columns_behind(meaning: &Meaning, property: &str) -> Vec<String> {
    meaning.properties.get(property).into_iter().flat_map(PropertySource::fields).collect()
}

struct Group {
    form: Form,
    file: Option<crate::gis::http::Place>,
    file_modified: Option<u128>,
    layer: String,
    crs: String,
    position: String,
    areas: Vec<Area>,
    at: String,
    updated: Option<String>,
    complete: bool,
    features: Vec<Json>,
    things: Vec<meaning::Thing>,
    shapes: Vec<Shape>,
    bounds: HashMap<Uuid, Vec<Area>>,
    bounds_of_new: HashMap<usize, Vec<Area>>,
    for_the_project: Vec<(Vec<Area>, String)>,
    items: Vec<Item>,
    to_another_reference: bool,
    left_out: Vec<String>,
}

impl Group {
    fn is_called(&self, name: &str) -> bool {
        self.form.id == name || self.form.key() == name
    }

    fn bounds_of(&self, thing: Uuid, j: usize) -> &[Area] {
        self.bounds.get(&thing).or_else(|| self.bounds_of_new.get(&j)).map_or(&self.areas, Vec::as_slice)
    }

    fn with_keys(mut self) -> Group {
        let mut times: HashMap<String, usize> = HashMap::new();
        for it in self.items.iter_mut().filter(|it| it.thing.is_none()) {
            let called = it.source.clone().or_else(|| it.new.map(|j| format!("#{j}"))).unwrap_or_default();
            let time = times.entry(called.clone()).and_modify(|n| *n += 1).or_insert(1);
            let again = if *time > 1 { format!("#{time}") } else { String::new() };
            it.key = in_a_key(&format!("new:{}:{}:{called}{again}", self.form.id, self.layer));
        }
        self
    }
}

fn in_a_key(text: &str) -> String {
    text.replace('%', "%25").replace(';', "%3B").replace(',', "%2C")
}

struct Now {
    omitted: Vec<String>,
    kept: Vec<Json>,
    left: Vec<Json>,
    outcome: meaning::Outcome,
    placement: Placement,
    transform: Transformer,
    rounded: Rounded,
    news: Vec<Supplied>,
}

struct Compared {
    now: Now,
    found: compare::Comparison,
}

struct Look {
    asked: Asked,
    file_bindings: Vec<(String, bool)>,
    frame: Frame,
    groups: Vec<Group>,
}

#[derive(PartialEq)]
struct Frame {
    crs: String,
    proj4: String,
    origin: [f64; 2],
    unit: [f64; 2],
}

impl Frame {
    fn of(site: &Site, unit_factor: f64) -> Frame {
        Frame { crs: crs::normalize(&site.crs), proj4: site.crs_proj4.clone(), origin: site.to_drawing([0.0, 0.0], unit_factor), unit: site.to_drawing([1.0, 1.0], unit_factor) }
    }
}

static LOOKED: FirstLooks<Option<Look>> = FirstLooks::new();

pub fn file_selected() {
    let Some(target) = bridge::target() else { return };
    if let Some(mut preview) = LOOKED.take(&target) {
        preview.shown = None;
        LOOKED.keep_again(preview);
    }
}

pub const TO_THE_SITE: &str = "TO_THE_SITE";
const KNOWN: [&str; 18] = ["FORM", "AREA", TO_THE_SITE, "TAKE", "OVERNEMEN", "CHOOSE", "KIES", "LET_GO", "LOSLATEN", "GONE", "WEG", "REFERENCE", "PEIL", "ESTIMATE", "SCHATTING", "LARGE", "KEY", "ID"];

struct Asked {
    form: Option<String>,
    area: Option<String>,
    to_the_site: bool,
    new_reference: bool,
}

impl Asked {
    fn of(a: &Args) -> Result<Asked, String> {
        if let Some(key) = a.keys().find(|key| !KNOWN.contains(key)) {
            return Err(match key {
                "RESOLUTION" | "RESOLUTIE" => format!("{key}= · {}", tr("werkt alleen voor hoogtes en beelden; noem die bron met FORM=", "works for heights and images only; name that source with FORM=")),
                _ => format!("{key}= · {}: FORM, AREA, TO_THE_SITE, {}", tr("GIS_UPDATE kent dit niet; het kent", "GIS_UPDATE does not know this; it knows"), tr("OVERNEMEN, KIES, LOSLATEN, WEG, PEIL", "TAKE, CHOOSE, LET_GO, GONE, REFERENCE")),
            });
        }
        if !a.words.is_empty() {
            return Err(format!("{} · {}", a.words.join(" "), tr("staat los in de opdracht; schrijf FORM=<bron>, en zet aanhalingstekens om een pad met spaties", "stands by itself in the command; write FORM=<source>, and put quotes around a path with spaces")));
        }
        Ok(Asked { form: a.str("FORM").map(str::to_owned), area: a.str("AREA").map(str::to_owned), to_the_site: super::yes(a, TO_THE_SITE), new_reference: agreed(a, ["REFERENCE", "PEIL"], &["new", "nieuw"])? })
    }
}

fn agreed(a: &Args, names: [&str; 2], agreement: &[&str]) -> Result<bool, String> {
    let Some((name, word)) = names.iter().find_map(|name| Some((name, a.str(name)?.to_lowercase()))) else { return Ok(false) };
    match word.as_str() {
        word if agreement.contains(&word) => Ok(true),
        "" | "no" | "nee" | "false" | "0" => Ok(false),
        word => Err(format!("{name}={word} · {} {name}={}", tr("dit antwoord ken ik niet; schrijf", "this answer is not known; write"), agreement[0])),
    }
}

fn around(outer: &Area, inner: &Area) -> bool {
    outer.crs == inner.crs && outer.bbox[0] <= inner.bbox[0] && outer.bbox[1] <= inner.bbox[1] && outer.bbox[2] >= inner.bbox[2] && outer.bbox[3] >= inner.bbox[3]
}

struct Here {
    doc: CadDocument,
    journal: Journal,
    kinds: Kinds,
    things: Vec<Thing>,
    headers: HashMap<Uuid, originals::Header>,
    forms: Vec<Form>,
    unreadable_forms: Vec<String>,
    rows_of: HashMap<Uuid, (Uuid, u32)>,
    frozen: HashSet<Uuid>,
    unit_factor: f64,
}

impl Here {
    fn read() -> Result<Here, String> {
        let unit_factor = bridge::target().map_or(1.0, |t| t.unit_factor);
        let doc = bridge::view().ok_or_else(|| tr("De tekening is nu niet te lezen; probeer het zo opnieuw.", "The drawing cannot be read right now; try again shortly.").to_string())?;
        let journal = journal::read(&bridge::xrecords_list(&path(journal::PATH))?)?;
        let copies::Drawn { kinds, forms, unreadable_forms } = copies::Drawn::read()?;
        let present = super::present::delivery_list()?;
        let things = reconcile::reconcile(&doc, &journal.checkpoint, &super::binds(&kinds, unit_factor), &present.iter().copied().collect()).things;
        let mut headers = HashMap::new();
        let mut rows_of = HashMap::new();
        for d in &present {
            let records = bridge::xrecords_read(&originals::path(d), &["HEADER", originals::THINGS])?;
            for (name, entries) in records {
                if name == "HEADER" {
                    if let Some(h) = originals::read_header(&entries) {
                        headers.insert(*d, h);
                    }
                } else {
                    for (row, id) in originals::read_things(&entries).into_iter().enumerate() {
                        rows_of.insert(id, (*d, row as u32));
                    }
                }
            }
        }
        let frozen = bridge::xrecords_list(&path(place::VIEW_PATH))?
            .into_iter()
            .filter(|(_, e)| e.get(1).and_then(|v| v.value.as_bool()) == Some(true))
            .filter_map(|(n, _)| Uuid::parse_str(&n).ok())
            .collect();
        Ok(Here { doc, journal, kinds, things, headers, forms, unreadable_forms, rows_of, frozen, unit_factor })
    }

    fn file_bindings(&self) -> Vec<(String, bool)> {
        self.forms.iter().filter_map(own_file::drawing_binding).collect()
    }

    fn content(&self) -> Result<u64, String> {
        let mut things: Vec<_> = self.things.iter().map(|t| (t.id, &t.kind, t.rev, &t.record, &t.parts, t.fp_ok, &t.findings)).collect();
        things.sort_by_key(|(id, ..)| *id);
        let forms: Vec<String> = self.forms.iter().map(Form::key).collect();
        content_of(&(self.journal.next, things, forms))
    }

    fn form(&self, id_rev: &str) -> Option<&Form> {
        self.forms.iter().find(|f| f.key() == id_rev)
    }

    fn in_the_kind(&self, r: &Record, offered: &str, read_now: &BTreeMap<String, Value>) -> (Record, Vec<(String, Layer, Value)>) {
        let own = self.kinds.get(&r.kind);
        let Some(new) = self.kinds.get(offered).filter(|_| r.kind != offered) else { return (r.clone(), Vec::new()) };
        let is_read_now = |name: &str, layer: Layer, value: &Value| layer == Layer::Supplied && read_now.get(name) == Some(value);
        let every_value = || r.properties.iter().flat_map(|(name, values)| values.iter().map(move |(layer, value)| (name, *layer, value)));
        let read_with_another_meaning = every_value().any(|(name, layer, value)| is_read_now(name, layer, value) && own.is_some_and(|own| !same_meaning(own, new, name)));
        let another = another_kind(&r.kind, offered);
        let improves = own.is_some_and(|own| new.revision > own.revision) && !Kinds::ships(new) && r.relations.iter().all(|(role, _)| new.relations.contains_key(role));
        if !another && own.is_some_and(|own| own.describes(r)) && !improves && !read_with_another_meaning {
            return (r.clone(), Vec::new());
        }
        let mut moved = Record { kind: offered.to_owned(), ..r.clone() };
        if another {
            (moved.class, moved.predefined) = (None, None);
            moved.relations.retain(|(role, to)| new.relations.contains_key(role) || !matches!(to, record::Target::Source(_)));
        }
        let mut stuck = Vec::new();
        for (name, layer, value) in every_value().filter(|(name, layer, value)| !is_read_now(name, *layer, value)) {
            match new.carried(own, name, value) {
                Some(carried) if carried == *value => {}
                Some(carried) => {
                    moved.set(name, layer, carried);
                }
                None if layer == Layer::Supplied && (another || matches!(value, Value::Unknown(_))) => {
                    unset(&mut moved, name, layer);
                }
                None => stuck.push((name.clone(), layer, value.clone())),
            }
        }
        if stuck.is_empty() { (moved, stuck) } else { (r.clone(), stuck) }
    }

    fn layers_worn(&self, t: &Thing, before: &Record, after: &Record, looks: &Looks) -> Option<(String, String)> {
        let (was, kind) = self.kinds.get(&before.kind).zip(self.kinds.get(&after.kind))?;
        let drawn = t.parts.iter().find_map(|part| self.entity(&part.handle))?;
        let on = drawn.common().layer.clone();
        let now = place::shape_look(kind, after, looks).layer.name;
        (!on.eq_ignore_ascii_case(&now) && place::layer_of_the_user(was, Some(before), looks, drawn).is_none()).then_some((on, now))
    }

    fn labelled(&self, kind: &str, r: &Record) -> String {
        self.kinds.get(kind).map(|k| plan::label_text(k, language(), &|name| r.value(k, name))).unwrap_or_default()
    }

    fn entity(&self, handle: &str) -> Option<&EntityType> {
        entity_in(&self.doc, handle)
    }
}

fn two_references(old: Option<&Value>, new: Option<&Value>) -> Option<(Datum, Datum)> {
    let datum = |value: Option<&Value>| if let Some(Value::Elevation(height)) = value { height.datum() } else { None };
    datum(old).zip(datum(new)).filter(|(old, new)| old != new)
}

fn another_reference<'a>(pairs: impl Iterator<Item = (&'a Supplied, &'a Supplied)>) -> Option<(Datum, Datum)> {
    let mut told: BTreeMap<&str, (BTreeSet<Datum>, BTreeSet<Datum>)> = BTreeMap::new();
    for (old, new) in pairs {
        for (name, value) in &old.properties {
            let (Value::Elevation(before), Some(Value::Elevation(now))) = (value, new.properties.get(name)) else { continue };
            if let Some((before, now)) = before.datum().zip(now.datum()) {
                let (then, today) = told.entry(name).or_default();
                then.insert(before);
                today.insert(now);
            }
        }
    }
    told.into_values().find(|(then, today)| then.is_disjoint(today)).and_then(|(then, today)| then.into_iter().next().zip(today.into_iter().next()))
}

fn same_meaning(own: &Kind, new: &Kind, name: &str) -> bool {
    own.property(name).zip(new.property(name)).is_some_and(|(own, new)| own.means_the_same_as(new))
}

fn entity_in<'a>(doc: &'a CadDocument, handle: &str) -> Option<&'a EntityType> {
    u64::from_str_radix(handle, 16).ok().and_then(|h| doc.get_entity(Handle::from(h)))
}

fn erased(t: &Thing) -> bool {
    t.record.is_none() && t.findings.iter().any(|f| matches!(f, Finding::Removed))
}

fn supplied(r: &Record) -> (Status, BTreeMap<String, Value>) {
    let status = r.status.iter().find(|(l, _)| *l == Layer::Supplied).map_or(Status::Unknown, |(_, s)| *s);
    let properties = r.properties.iter().filter_map(|(name, values)| values.iter().find(|(l, _)| *l == Layer::Supplied).map(|(_, v)| (name.clone(), v.clone()))).collect();
    (status, properties)
}

pub(super) fn the_users_work(t: &Thing, r: &Record) -> bool {
    own_work(r) || edited_unanswered(t)
}

fn own_work(r: &Record) -> bool {
    r.status.iter().any(|(l, _)| *l != Layer::Supplied) || r.properties.values().flatten().any(|(l, _)| *l != Layer::Supplied)
}

fn mine(r: &Record, property: &str) -> Option<(Layer, Value)> {
    r.properties.get(property)?.iter().filter(|(l, _)| *l != Layer::Supplied).max_by_key(|(l, _)| *l).map(|(l, v)| (*l, v.clone()))
}

fn shape_is_mine(t: &Thing, r: &Record) -> Option<Layer> {
    r.layer_of(change::SHAPE).filter(|l| *l != Layer::Supplied).or(edited_unanswered(t).then_some(Layer::Corrected))
}

fn edited_unanswered(t: &Thing) -> bool {
    t.findings.iter().any(|f| matches!(f, Finding::ShapeEdited { .. } | Finding::BoundEdited { .. }))
}

pub(crate) fn areas_of(text: &str) -> Vec<Area> {
    serde_json::from_str::<Vec<AreaText>>(text).map(|a| a.into_iter().map(AreaText::area).collect()).or_else(|_| serde_json::from_str::<AreaText>(text).map(|a| vec![a.area()])).unwrap_or_default()
}

#[derive(serde::Deserialize)]
struct AreaText {
    crs: String,
    bbox: [f64; 4],
}

impl AreaText {
    fn area(self) -> Area {
        Area { crs: self.crs, bbox: self.bbox }
    }
}

fn open(form: &Form) -> Form {
    let mut open = form.clone();
    let global = std::mem::take(&mut open.filter);
    for layer in &mut open.layers {
        let local = std::mem::take(&mut layer.filter);
        if let Some(meaning) = layer.meaning.as_mut().or(open.meaning.as_mut()) {
            for field in global.iter().chain(&local).map(|filter| &filter.field).filter(|field| !field.starts_with('@')) {
                let kept = meaning.keep.get_or_insert_default();
                if !kept.contains(field) { kept.push(field.clone()); }
            }
        }
    }
    open
}

fn unreachable(form: &Form, fault: &Fault) -> String {
    let what = match fault {
        _ if own_file::is_name(&form.url) => tr("Dit bestand is niet te lezen.", "This file cannot be read."),
        Fault::Keyless(_) | Fault::Locked(_) => tr("De bron vraagt nu om een sleutel of om in te loggen. Vul de sleutel in op het paneel Bronnen of vraag de leverancier om toegang.", "The source now asks for a key or a login. Fill in the key on the Sources panel or ask the supplier for access."),
        Fault::Axes(_) => tr("De bron levert coördinaten in een ander stelsel of een andere asvolgorde dan het formulier zegt. Pas crs of axis_order in het formulier aan.", "The source delivers coordinates in another coordinate system or axis order than the form says. Correct crs or axis_order in the form."),
        Fault::Unreachable(_) | Fault::Answered { status: 404 | 410, .. } => tr("De bron is niet meer te bereiken op het adres in het formulier. Staat ze ergens anders, pas dan het adres in het formulier aan.", "The source can no longer be reached at the address in the form. If it moved, change the address in the form."),
        _ => tr("De bron gaf geen bruikbaar antwoord.", "The source gave no usable answer."),
    };
    format!("{} · {what} ({fault})", form.url)
}

fn tolerance(old_crs: &str, new_crs: &str) -> f64 {
    let base: f64 = if crs::normalize(old_crs) == crs::normalize(new_crs) { 0.001 } else { 0.05 };
    if crs::is_geographic(new_crs) { base.max(0.02) } else { base }
}

struct Old {
    body: Option<Body>,
    index: usize,
    recorded: Option<String>,
    identifier_parts: Vec<Json>,
    supplied: Supplied,
}

impl Old {
    fn number_lost(&self) -> bool {
        self.recorded.is_some() && self.supplied.identifier.is_none()
    }

    fn shown_name(&self, form: &Form, layer: &str) -> Option<String> {
        let properties: serde_json::Map<String, Json> = form.meaning(layer)?.identifier.iter().cloned().zip(self.identifier_parts.iter().cloned()).collect();
        meaning::shown_name(form, layer, &json!({"properties": properties}))
    }
}

fn numbers_under_another_name(olds: &mut [Old], now: &Now, identifier: &[String], tolerance: f64) {
    let supplied: Vec<Supplied> = olds.iter().map(|old| old.supplied.clone()).collect();
    let paired: HashMap<usize, usize> = compare::compare(&supplied, &now.news, false, tolerance).pairs.iter().map(|(old, new, _)| (*old, *new)).collect();
    let numbers_before: HashSet<&str> = olds.iter().filter_map(|old| old.recorded.as_deref()).collect();
    let numbers_now: HashSet<&str> = now.news.iter().filter_map(|new| new.identifier.as_deref()).collect();
    let (mut kept, mut replaced, mut elsewhere, mut exchanged) = (0, 0, 0, 0);
    for (at, old) in olds.iter().enumerate().filter(|(_, old)| old.number_lost()) {
        let before = old.recorded.as_deref();
        match paired.get(&at).map(|new| now.news[*new].identifier.as_deref()) {
            Some(number) if number == before => kept += 1,
            Some(Some(number)) if numbers_before.contains(number) => exchanged += 1,
            Some(Some(_)) => replaced += 1,
            _ if before.is_some_and(|number| numbers_now.contains(number)) => elsewhere += 1,
            _ => {}
        }
    }
    let only_the_field_was_renamed = exchanged == 0 && kept > replaced && kept >= elsewhere;
    for (at, old) in olds.iter_mut().enumerate().filter(|(_, old)| old.number_lost()) {
        if let Some(&new) = paired.get(&at) {
            let feature = &now.kept[now.outcome.things[new].row];
            old.supplied.identifier = now.news[new].identifier.clone();
            old.identifier_parts = identifier.iter().map(|field| feature["properties"][field].clone()).collect();
        } else if only_the_field_was_renamed {
            old.supplied.identifier = old.recorded.clone();
        }
    }
}

fn told_by(here: &Here, now: &str, before: &str, name: &str, value: &Value) -> Value {
    here.kinds.get(now).map_or_else(|| value.clone(), |now| now.told_from(here.kinds.get(before), name, value))
}

fn as_told_now(here: &Here, olds: &[Old], now: Option<&Kind>) -> Vec<Supplied> {
    let told = |old: &Supplied| match now {
        Some(now) => old.properties.iter().map(|(name, value)| (name.clone(), now.told_from(here.kinds.get(&old.kind), name, value))).collect(),
        None => old.properties.clone(),
    };
    olds.iter().map(|old| Supplied { properties: told(&old.supplied), ..old.supplied.clone() }).collect()
}

fn number_in(form: &Form, layer: &str, made_with: &str, feature: &Json, recorded: Option<String>) -> Option<String> {
    if place::another_revision(made_with, form) { meaning::identifier_of(form, layer, feature) } else { recorded }
}

fn rows_by_delivery(here: &Here, members: impl IntoIterator<Item = usize>) -> Result<BTreeMap<Uuid, Vec<(usize, u32)>>, String> {
    let mut by_delivery: BTreeMap<Uuid, Vec<(usize, u32)>> = BTreeMap::new();
    for i in members {
        let r = here.things[i].record.as_ref().ok_or("record")?;
        let o = r.origin.as_ref().ok_or("origin")?;
        by_delivery.entry(o.delivery).or_default().push((i, o.row));
    }
    Ok(by_delivery)
}

fn as_complete(before: Option<&Value>, after: Option<&Value>) -> bool {
    match (before, after) {
        (None | Some(Value::Unknown(_)), _) => true,
        (_, None | Some(Value::Unknown(_))) => false,
        (Some(Value::Elevation(before)), Some(Value::Elevation(after))) => before.datum().is_none() || after.datum().is_some(),
        _ => true,
    }
}

fn values_lost<'a>(here: &Here, still_delivered: impl Iterator<Item = (&'a Old, Option<&'a Supplied>)>, layer: &str, form: &Form, now: &Now) -> Result<BTreeSet<String>, String> {
    let absent = &now.outcome.absent_fields;
    let by_index: HashMap<usize, (&Old, Option<&Supplied>)> = still_delivered.map(|(old, new)| (old.index, (old, new))).collect();
    let still_supplied = |part: &Part, index: usize| {
        let (Part::Property(name), Some((old, new))) = (part, by_index.get(&index)) else { return false };
        let kept_by = |new: &Supplied| as_complete(old.supplied.properties.get(*name), new.properties.get(*name));
        new.map_or_else(|| now.news.iter().any(kept_by), kept_by)
    };
    let mut lost = BTreeSet::new();
    for (delivery, rows) in rows_by_delivery(here, by_index.keys().copied())? {
        let made_with = here.headers.get(&delivery).and_then(|header| here.form(&header.form)).and_then(|form| form.meaning(layer));
        let (Some(meaning), Some(made_with)) = (form.meaning(layer), made_with) else { continue };
        let before: Vec<(&String, Vec<(Option<Part>, BTreeSet<String>)>)> = absent.iter().map(|field| (field, meaning.fields_before(made_with, field))).collect();
        for (index, feature) in originals::features(&delivery, rows)? {
            let feature: Json = serde_json::from_str(&feature).unwrap_or(Json::Null);
            let had_a_value = |fields: &BTreeSet<String>| fields.iter().any(|field| !meaning::blank(&feature["properties"][field.as_str()]));
            for (field, read) in &before {
                if !lost.contains(*field) && read.iter().any(|(part, fields)| had_a_value(fields) && !part.as_ref().is_some_and(|part| still_supplied(part, index))) {
                    lost.insert((*field).clone());
                }
            }
        }
    }
    Ok(lost)
}

fn no_longer_filled(fields: &[String], described: &Result<BTreeSet<String>, Fault>) -> String {
    let named = fields.join(", ");
    let none_given = tr("objecten in de tekening hebben een waarde uit deze velden, en de bron geeft die nu bij geen enkel object meer:", "objects in the drawing have a value from these fields, and the source now gives none for any object:");
    match described {
        Err(fault) => format!("{none_given} {named}. {} ({fault}). {}", tr("Of de velden nog bestaan, was nu niet te vragen", "Whether the fields still exist could not be asked now"), tr("Probeer het later opnieuw.", "Try again later.")),
        Ok(known) if known.is_empty() => format!("{none_given} {named}. {}", tr("De bron zegt niet of de velden nog bestaan.", "The source does not say whether the fields still exist.")),
        Ok(_) => format!("{} {named}. {}", tr("de bron levert deze velden niet meer:", "the source no longer delivers these fields:"), tr("Het formulier moet worden aangepast aan de bron.", "The form must be adapted to the source.")),
    }
}

fn cannot_read(definition: &str) -> String {
    format!("{definition} · {}", tr("deze versie van het programma kan dit formulier of deze soort uit de tekening niet lezen, dus de objecten ervan zijn niet te vergelijken met de bron. Werk het programma bij.", "this version of the program cannot read this form or kind in the drawing, so its objects cannot be compared with the source. Update the program."))
}

fn olds(here: &Here, now: &Form, members: &[usize], layer: &str, site: &Site, fallback_crs: &str) -> Result<Vec<Old>, String> {
    let mut out = Vec::with_capacity(members.len());
    if let Some(kind) = members.iter().filter_map(|i| here.things[*i].record.as_ref()).map(|r| &r.kind).find(|kind| here.kinds.cannot_read(kind)) {
        return Err(cannot_read(kind));
    }
    for (delivery, rows) in rows_by_delivery(here, members.iter().copied())? {
        let list = originals::features(&delivery, rows)?;
        let header = here.headers.get(&delivery);
        let Some(made_with) = header.map(|h| h.form.as_str()) else { continue };
        let form = here.form(made_with).ok_or_else(|| cannot_read(made_with))?;
        let crs = header.map(|h| h.crs.as_str()).filter(|c| !c.is_empty()).unwrap_or(fallback_crs);
        let transform = form.placing(layer, &Placement::default(), crs.into(), &site.crs)?;
        let mut features: Vec<Json> = list.iter().map(|(_, f)| serde_json::from_str(f).unwrap_or(Json::Null)).collect();
        features.iter_mut().for_each(people::number_without_address);
        let outcome = meaning::of_each_row(form, layer, &form.kinds, &features)?;
        for thing in outcome.things {
            let i = list[thing.row].0;
            let r = here.things[i].record.as_ref().ok_or("record")?;
            let (status, properties) = supplied(r);
            let shape = compare::shape_of(&thing, &|x, y| transform.apply([x, y]))?;
            let recorded = r.origin.as_ref().and_then(|o| o.source.clone());
            let identifier = number_in(now, layer, &form.key(), &features[thing.row], recorded.clone());
            let numbered_by = if identifier.is_some() { now } else { form };
            let identifier_parts = numbered_by.meaning(layer).into_iter().flat_map(|m| &m.identifier).map(|field| features[thing.row]["properties"][field].clone()).collect();
            let model = here.things[i].views.iter().filter_map(|h| here.entity(h)).find_map(body::print_of).map(str::to_owned).or_else(|| thing.body.as_ref().map(|b| b.print.clone()));
            let body = thing.body.filter(|b| Some(&b.print) == model.as_ref()).map(|b| b.placed(&|x, y| transform.apply([x, y]), 1.0)).transpose()?;
            out.push(Old { index: i, identifier_parts, recorded, body, supplied: Supplied { kind: r.kind.clone(), identifier, quality: r.origin.as_ref().and_then(|o| o.quality.clone()), status, properties, relations: r.supplied_relations(), shape, model } });
        }
    }
    Ok(out)
}

const STANDS_ELSEWHERE_METRES: f64 = 0.01;
const ANOTHER_PROJECT_LOCATION_METRES: f64 = 100.0;

fn drawn_points(e: &EntityType) -> Vec<[f64; 2]> {
    match e {
        EntityType::Point(p) => vec![[p.location.x, p.location.y]],
        EntityType::Circle(c) => vec![[c.center.x, c.center.y]],
        EntityType::Line(l) => vec![[l.start.x, l.start.y], [l.end.x, l.end.y]],
        EntityType::LwPolyline(p) => p.vertices.iter().map(|v| [v.location.x, v.location.y]).collect(),
        _ => Vec::new(),
    }
}

fn corners_of(placed: Placed) -> Vec<[f64; 2]> {
    match placed {
        Placed::Point { at, .. } => vec![at],
        Placed::Lines(lines) => lines.concat(),
        Placed::Areas(polygons) => polygons.concat().concat(),
    }
}

fn stands_apart(drawn: &[[f64; 2]], now: &[[f64; 2]], made_by_the_cut: &dyn Fn(&[f64; 2]) -> bool, metres: f64) -> Option<f64> {
    let between = |p: &[f64; 2], q: &[f64; 2]| (p[0] - q[0]).hypot(p[1] - q[1]) * metres;
    let nearest = |p: &[f64; 2]| now.iter().map(|q| between(p, q)).min_by(f64::total_cmp);
    let supplied: Vec<usize> = (0..drawn.len()).filter(|i| !made_by_the_cut(&drawn[*i])).collect();
    let apart = if supplied.is_empty() {
        drawn.iter().filter_map(nearest).max_by(f64::total_cmp)?
    } else {
        let to_any_corner = supplied.iter().filter_map(|i| nearest(&drawn[*i])).min_by(f64::total_cmp)?;
        let corner_by_corner = supplied.iter().filter(|_| drawn.len() == now.len()).map(|i| between(&drawn[*i], &now[*i])).min_by(f64::total_cmp);
        if to_any_corner < STANDS_ELSEWHERE_METRES { to_any_corner } else { corner_by_corner.unwrap_or(to_any_corner) }
    };
    (STANDS_ELSEWHERE_METRES..ANOTHER_PROJECT_LOCATION_METRES).contains(&apart).then_some(apart)
}

fn drawn_elsewhere(drawn: &[[f64; 2]], shape: &Shape, kind: &Kind, areas: &[Area], borders: &Borders, metres_per_unit: f64) -> Option<f64> {
    let placed = placed_of(shape, borders.site, borders.unit);
    let border = if kind.cut_at_area { Some(borders.around(areas, &placed).ok()??) } else { None };
    let (_, placed, _) = place::fitted(placed, border.as_deref(), kind).ok()?;
    if matches!(placed, Placed::Point { .. }) && drawn.len() > 1 {
        return None;
    }
    let [from, to] = [0.0, 1.0].map(|x| borders.site.from_drawing([x, 0.0], borders.unit)[0]);
    stands_apart(drawn, &corners_of(placed), &|p| border.as_ref().is_some_and(|b| b.runs_through(*p)), (to - from) * metres_per_unit)
}

fn copied_from(t: &Thing, originals: &HashSet<Uuid>) -> bool {
    t.findings.iter().any(|f| matches!(f, Finding::Copy { from } | Finding::Split { from } if originals.contains(from)))
}

pub(crate) fn project_area(site: &Site) -> Area {
    Area { crs: site.crs.clone(), bbox: site.bbox() }
}

fn asked_in(header: &originals::Header, project: Option<&Area>) -> Vec<Area> {
    let mut areas = areas_of(&header.area);
    let was_asked_for_the_project = |now: &&Area| areas_of(&header.project_area).iter().any(|then| around(now, then));
    if let Some(project) = project.filter(was_asked_for_the_project).filter(|project| !areas.iter().any(|a| around(a, project))) {
        areas.retain(|a| !around(project, a));
        areas.push(project.clone());
    }
    areas
}

fn between(areas: &[Area]) -> Vec<Area> {
    let Some(first) = areas.first().filter(|first| areas.iter().all(|a| a.crs == first.crs)) else { return Vec::new() };
    let sides = |axis: usize| {
        let mut sides: Vec<f64> = areas.iter().flat_map(|a| [a.bbox[axis], a.bbox[axis + 2]]).collect();
        sides.sort_by(f64::total_cmp);
        sides.dedup();
        sides
    };
    let (xs, ys) = (sides(0), sides(1));
    let blocks = xs.windows(2).flat_map(|x| ys.windows(2).map(move |y| Area { crs: first.crs.clone(), bbox: [x[0], y[0], x[1], y[1]] }));
    blocks.filter(|block| !areas.iter().any(|a| around(a, block))).collect()
}

fn redrawn_in(header: &originals::Header, project: Option<&Area>, shape: &Shape, borders: &Borders) -> Vec<Area> {
    let asked = asked_in(header, project);
    let same_crs = asked.windows(2).all(|two| two[0].crs == two[1].crs);
    let reaches_between = || borders.meets_any(&between(&asked), &placed_of(shape, borders.site, borders.unit)).unwrap_or(true);
    if asked.len() < 2 || same_crs && !reaches_between() { asked } else { areas_of(&header.area) }
}

fn stops_short_of(project: &Area, shape: &Shape, kind: &Kind, drawn_in: &[Area], borders: &Borders) -> bool {
    let placed = placed_of(shape, borders.site, borders.unit);
    let Ok(Some(drawn_to)) = borders.around(drawn_in, &placed) else { return false };
    let Ok(project) = borders.of(project) else { return false };
    let is_beyond = |at: [f64; 2]| !drawn_to.runs_through(at) && !drawn_to.holds(&Placed::Point { at, radius: 0.0 }).unwrap_or(true);
    match place::fitted(placed, Some(&project), kind) {
        Ok((_, Placed::Point { .. }, _)) | Err(_) => false,
        Ok((_, now, _)) => kind.cut_at_area && corners_of(now).into_iter().any(is_beyond),
    }
}

fn grows_with_the_area(shape: &Shape, kind: &Kind, before: &[Area], now: &[Area], borders: &Borders, metres_per_unit: f64) -> Option<f64> {
    if !kind.cut_at_area || before == now {
        return None;
    }
    let drawn_in = |areas: &[Area]| {
        let placed = placed_of(shape, borders.site, borders.unit);
        let border = borders.around(areas, &placed).ok()??;
        place::fitted(placed, Some(&border), kind).ok()
    };
    let (cut, had, _) = drawn_in(before)?;
    if !place::runs_on(&cut, kind, before, borders) {
        return None;
    }
    let (_, has, _) = drawn_in(now)?;
    if matches!((&had, &has), (Placed::Point { .. }, Placed::Point { .. })) {
        return None;
    }
    let (had, has) = (corners_of(had), corners_of(has));
    let [from, to] = [0.0, 1.0].map(|x| borders.site.from_drawing([x, 0.0], borders.unit)[0]);
    let metres = (to - from) * metres_per_unit;
    let nearest = |p: &[f64; 2]| had.iter().map(|q| (p[0] - q[0]).hypot(p[1] - q[1])).fold(f64::INFINITY, f64::min) * metres;
    has.iter().map(nearest).max_by(f64::total_cmp).filter(|farthest| *farthest >= STANDS_ELSEWHERE_METRES)
}

fn drawn_as_supplied(t: &Thing) -> Option<&Record> {
    t.record.as_ref().filter(|r| t.fp_ok && shape_is_mine(t, r).is_none())
}

fn drawn_corners(doc: &CadDocument, t: &Thing) -> Vec<[f64; 2]> {
    t.parts.iter().filter_map(|p| entity_in(doc, &p.handle)).flat_map(drawn_points).collect()
}

const SAMPLES_OF_A_DELIVERY: usize = 9;

pub(crate) fn placed_by_another_conversion(doc: &CadDocument, headers: &HashMap<Uuid, originals::Header>) -> Result<Vec<(String, f64)>, String> {
    let (Some(site), Some(target)) = (bridge::site(), bridge::target()) else { return Ok(Vec::new()) };
    if headers.is_empty() {
        return Ok(Vec::new());
    }
    let kinds = copies::kinds()?;
    let forms = copies::forms_of(bridge::xrecords_list(&path(copies::FORM_PATH))?, &kinds);
    let things = reconcile::reconcile(doc, &Default::default(), &super::binds(&kinds, target.unit_factor), &HashSet::new()).things;
    let mut samples: BTreeMap<(Uuid, &str), Vec<(&Thing, &Record, u32)>> = BTreeMap::new();
    for t in &things {
        let Some((record, origin)) = drawn_as_supplied(t).and_then(|r| Some((r, r.origin.as_ref()?))) else { continue };
        let of_this_delivery = samples.entry((origin.delivery, &origin.layer)).or_default();
        if of_this_delivery.len() < SAMPLES_OF_A_DELIVERY {
            of_this_delivery.push((t, record, origin.row));
        }
    }
    let borders = Borders::new(&site, target.unit_factor);
    let metres = crs::metres_per_unit(&site.crs).unwrap_or(1.0);
    let mut found: BTreeMap<String, f64> = BTreeMap::new();
    for ((delivery, layer), things) in samples {
        let Some(header) = headers.get(&delivery).filter(|h| !h.crs.is_empty()) else { continue };
        let Some(form) = forms.iter().find(|f| f.key() == header.form) else { continue };
        let placement = Placement::start();
        let Ok(transform) = form.placing(layer, &placement, header.crs.as_str().into(), &site.crs) else { continue };
        let areas = areas_of(&header.area);
        let mut apart = Vec::new();
        for (thing, record, row) in things {
            let Some(kind) = kinds.get(&record.kind) else { continue };
            let Some((_, entries)) = bridge::xrecords_read(&originals::path(&delivery), &[&originals::row_name(originals::row_of(row))])?.into_iter().next() else { continue };
            let Some((_, feature)) = originals::read_row(&entries)?.into_iter().nth(row as usize % originals::ROWS) else { continue };
            let feature = [serde_json::from_str(&feature).unwrap_or(Json::Null)];
            let outcome = meaning::objects(form, layer, &form.kinds, &feature)?;
            let Some(shape) = outcome.things.first().and_then(|t| compare::shape_of(t, &|x, y| transform.apply([x, y])).ok()) else { continue };
            apart.push(drawn_elsewhere(&drawn_corners(doc, thing), &shape, kind, &areas, &borders, metres).unwrap_or(0.0));
        }
        apart.sort_by(f64::total_cmp);
        let middle = apart.get(apart.len() / 2).copied().unwrap_or(0.0);
        if middle > 0.0 && placement.shortfall(&site.crs).is_none() {
            let held = found.entry(format!("{} · {layer}", form.id)).or_default();
            *held = held.max(middle);
        }
    }
    Ok(found.into_iter().collect())
}

fn conflicts(t: &Thing, r: &Record, d: &Difference, as_told_now: &dyn Fn(&str, &Value) -> Value) -> Vec<Conflict> {
    let mut out = Vec::new();
    for (property, _, now) in &d.properties {
        if let Some((layer, value)) = mine(r, property) {
            if layer == Layer::Corrected {
                out.push(Conflict { property: property.clone(), needed: r.unread(property, layer) || !compare::same(now.as_ref(), Some(&as_told_now(property, &value))), now: now.clone(), mine: value, layer, other_meaning: false });
            }
        }
    }
    if d.moved.is_some() && shape_is_mine(t, r) == Some(Layer::Corrected) {
        out.push(Conflict { property: change::SHAPE.into(), now: None, mine: Value::Text("edited".into()), layer: Layer::Corrected, needed: true, other_meaning: false });
    }
    if let Some((_, now)) = d.status {
        if let Some((layer, s)) = r.status.iter().filter(|(l, _)| *l == Layer::Corrected).last() {
            out.push(Conflict { property: change::STATUS.into(), needed: *s != now, now: Some(status_value(now)), mine: status_value(*s), layer: *layer, other_meaning: false });
        }
    }
    out
}

fn designed(r: &Record, d: &Difference) -> Vec<(String, Value)> {
    d.properties.iter().filter_map(|(property, _, _)| mine(r, property).filter(|(layer, _)| *layer == Layer::Designed).map(|(_, v)| (property.clone(), v))).collect()
}

fn status_value(s: Status) -> Value {
    Value::Text(serde_json::to_value(s).ok().and_then(|v| v.as_str().map(str::to_string)).unwrap_or_default())
}

pub fn look(a: &Args, cancelled: &dyn Fn() -> bool, progress: &dyn Fn(String)) -> Result<(Json, String), String> {
    let started = Instant::now();
    let target = bridge::target().ok_or(tr("geen tekening actief", "no active drawing"))?;
    LOOKED.take(&target);
    let asked = Asked::of(a)?;
    let site = bridge::site().ok_or_else(|| tr("Stel eerst de projectlocatie in (GIS_SITE).", "Set the project location first (GIS_SITE).").to_string())?;
    let mut here = Here::read()?;
    let content = here.content()?;
    let file_bindings = here.file_bindings();
    let mut timings: BTreeMap<&str, u64> = BTreeMap::from([("read_ms", started.elapsed().as_millis() as u64)]);
    let wanted = a.str("FORM");
    let project = project_area(&site);
    let to_the_project = Some(&project).filter(|_| asked.to_the_site && asked.area.is_none());
    let mut members: BTreeMap<(String, String), Vec<usize>> = BTreeMap::new();
    let mut gone_here: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    let originals: HashSet<Uuid> = here.things.iter().filter(|t| t.record.is_some()).map(|t| t.id).collect();
    for (i, t) in here.things.iter().enumerate() {
        if copied_from(t, &originals) {
            continue;
        }
        if let Some(o) = t.record.as_ref().and_then(|r| r.origin.as_ref()) {
            let id = o.form.split('@').next().unwrap_or_default().to_string();
            members.entry((id, o.layer.clone())).or_default().push(i);
        } else if erased(t) {
            if let Some(form) = here.rows_of.get(&t.id).and_then(|(d, _)| here.headers.get(d)).map(|h| h.form.split('@').next().unwrap_or_default().to_string()) {
                gone_here.entry(form).or_default().push(i);
            }
        }
    }
    if members.is_empty() {
        let none = tr("Er staan geen objecten uit een bron in deze tekening.", "There are no objects from a source in this drawing.");
        return Err(std::iter::once(none.to_owned()).chain(crate::sources::detail::updated_by_name()).collect::<Vec<_>>().join(" "));
    }
    let file = match wanted.filter(|w| std::path::Path::new(w).is_file()) {
        Some(f) => Some(crate::sources::store::pointed_at(std::path::Path::new(f))?),
        None => None,
    };
    let (file, unchecked) = file.unzip();
    let mut drawn = copies::Drawn { kinds: std::mem::take(&mut here.kinds), forms: std::mem::take(&mut here.forms), unreadable_forms: here.unreadable_forms.clone() };
    let by_name = if wanted.is_none() { crate::sources::detail::updated_by_name() } else { None };
    let mut warnings = BTreeSet::new();
    let mut notes: Vec<String> = unchecked.flatten().into_iter().chain(by_name).collect();
    let mut source_notes = Vec::new();
    let mut named = |id: &str, layer: &str| -> Option<Result<Form, String>> {
        if let Some(f) = &file {
            return (f.id == id).then(|| Ok(f.clone()));
        }
        match wanted {
            Some(w) if w.split('@').next() != Some(id) => None,
            Some(w) if w.contains('@') => Some(drawn.form(w).cloned().ok_or_else(|| format!("{w} · {}", tr("dit formulier staat niet in de tekening", "this form is not in the drawing")))),
            _ => Some(drawn.now(id).map(|(form, why)| {
                source_notes.extend(why.filter(|why| !source_notes.contains(why)));
                if form.meaning(layer).is_some() { form } else { drawn.latest(id).cloned().unwrap_or(form) }
            }).ok_or_else(|| drawn.unreadable_form(id).map_or_else(|| format!("{id} · {}", tr("het formulier staat niet in de tekening", "the form is not in the drawing")), cannot_read))),
        }
    };
    let looks = Looks::of_the_drawing(site.region, here.unit_factor);
    let mut groups = Vec::new();
    let found: Vec<_> = members.keys().filter_map(|at| Some((at, named(&at.0, &at.1)?))).collect();
    let mut forms: BTreeMap<&(String, String), Result<Form, String>> = BTreeMap::new();
    for (at, form) in found {
        let before = drawn.latest(&at.0).map(|form| form.revision);
        let settled = form.and_then(|form| drawn.settle(&form)).map(|(form, said)| {
            let newer = before.filter(|before| *before < form.revision && file.is_none()).map(|before| format!("{} {before} {} {}", tr("deze tekening is gemaakt met uitgave", "this drawing was made with revision"), tr("van dit formulier; er is gekeken met de nieuwere uitgave", "of this form; the newer revision was used, number"), form.revision));
            notes.extend(newer.into_iter().chain(said).map(|said| format!("{}: {said}", at.0)));
            form
        });
        forms.insert(at, settled);
    }
    (here.kinds, here.forms) = (drawn.kinds, drawn.forms);
    let here = here;
    let mut failed: Vec<String> = Vec::new();
    let mut layers: BTreeMap<&String, Vec<&String>> = BTreeMap::new();
    for (form_id, layer) in members.keys() {
        layers.entry(form_id).or_default().push(layer);
    }
    let together: BTreeMap<&String, fetch::Together> = layers.into_iter().map(|(form_id, layers)| (form_id, fetch::Together::of(layers))).collect();
    for ((form_id, layer), list) in &members {
        let looked_at = (|| -> Result<Option<Group>, String> {
            let Some(form) = forms.remove(&(form_id.clone(), layer.clone())) else { return Ok(None) };
            let form = form?;
            crate::sources::draft_copy::forget(&form.id);
            let meaning_of = form.meaning(layer).cloned().unwrap_or_default();
            let deliveries: BTreeSet<Uuid> = list.iter().filter_map(|&i| here.things[i].record.as_ref()?.origin.as_ref().map(|o| o.delivery)).collect();
            let headers: Vec<&originals::Header> = deliveries.iter().filter_map(|d| here.headers.get(d)).collect();
            let mut areas: Vec<Area> = match a.str("AREA") {
                Some(_) => vec![super::area(a, &site)?],
                None => {
                    let mut seen = Vec::new();
                    for header in &headers {
                        for area in asked_in(header, to_the_project) {
                            if !seen.contains(&area) {
                                seen.push(area);
                            }
                        }
                    }
                    seen
                }
            };
            if areas.is_empty() {
                return Err(format!("{form_id} · {}", tr("de levering zegt niet voor welk gebied ze kwam; geef AREA=…", "the delivery does not say for which area it came; give AREA=…")));
            }
            if let Some(project) = to_the_project {
                if areas.contains(project) {
                    areas.retain(|area| area == project || !around(project, area));
                } else if !areas.iter().any(|area| around(area, project)) {
                    let note = format!("{form_id}: {}", tr("geplaatst voor een ander gebied dan het projectgebied nu, en alleen daar bijgewerkt. Voeg de bron opnieuw toe en werk daarna nog eens bij om de rest van het projectgebied te vullen.", "placed for another area than the project area now, and only updated there. Add the source again and then update once more to fill the rest of the project area."));
                    if !notes.contains(&note) {
                        notes.push(note);
                    }
                }
            }
            let opened = open(&form);
            let file = own_file::selected(&form);
            let file_modified = file.as_ref().and_then(own_file::modified);
            notes.extend(own_file::said(&form).filter(|said| !notes.contains(said)));
            let mut features: Vec<Json> = Vec::new();
            let mut seen_text: HashSet<String> = HashSet::new();
            let (mut complete, mut crs_new, mut stored, mut at, mut updated) = (true, String::new(), None, String::new(), None);
            let (mut without_position, mut nameless_without_position) = (BTreeSet::new(), false);
            let mut personal_descriptions: Option<String> = None;
            let mut rows_left_out: Option<fetch::LeftOutRows> = None;
            let mut scene_warning: Option<String> = None;
            for area in &areas {
                progress(format!("{form_id} · {layer} · {}", tr("opnieuw ophalen…", "fetching again…")));
                let clock = Instant::now();
                let delivery = fetch::fetch_with_people(fetch::Request { form: &opened, layer, together: &together[form_id], area: area.clone(), key: None, most: None, large: true, cancelled, progress }).map_err(|e| unreachable(&form, &e))?;
                *timings.entry("fetch_ms").or_default() += clock.elapsed().as_millis() as u64;
                if cancelled() {
                    return Err(place::cancelled_text());
                }
                if let Some(failed) = delivery.short.iter().find_map(|s| if let fetch::Short::Failed { error } = s { Some(error.clone()) } else { None }) {
                    if delivery.features.is_empty() {
                        return Err(unreachable(&form, &failed));
                    }
                }
                complete &= delivery.complete;
                without_position.extend(delivery.identifiers_without_position().cloned());
                nameless_without_position |= delivery.has_nameless_rows_without_position();
                personal_descriptions = personal_descriptions.or_else(|| delivery.personal_descriptions());
                scene_warning = scene_warning.or_else(|| delivery.scene_warning());
                let rows_of_this_area = delivery.rows_left_out();
                rows_left_out = Some(match rows_left_out.take() {
                    Some(rows) => rows.of_every_area(rows_of_this_area),
                    None => rows_of_this_area,
                });
                for said in delivery.short.iter().map(fetch::Short::says).chain(delivery.without_position().filter(|_| !form.personal)).chain(delivery.scene_warning()).chain(delivery.interiors()).chain(delivery.heights_disagree()).chain(delivery.personal_descriptions()).chain(delivery.not_listed()).chain(delivery.filed_in_one_square()).map(|said| format!("{form_id}: {said}")) {
                    if !notes.contains(&said) {
                        notes.push(said);
                    }
                }
                crs_new = delivery.crs.clone();
                stored = delivery.stored.clone();
                at = delivery.at.clone();
                updated = delivery.updated.clone().or(updated);
                notes.extend(delivery.waits_for_a_yes().map(|asks| format!("{form_id}: {asks}")).filter(|asks| !notes.contains(asks)));
                for f in delivery.features {
                    if seen_text.insert(f.to_string()) {
                        features.push(f);
                    }
                }
            }
            let of_series = || fetch::Request { form: &form, layer, together: &together[form_id], area: areas[0].clone(), key: a.str("KEY"), most: None, large: true, cancelled, progress };
            let measured = series::gather(&of_series(), &mut features, None).map_err(|e| unreachable(&form, &e))?;
            notes.extend(measured.lines().into_iter().map(|said| format!("{form_id}: {said}")));
            let clock = Instant::now();
            let mut old_list = olds(&here, &form, list, layer, &site, &crs_new)?;
            *timings.entry("delivery_ms").or_default() += clock.elapsed().as_millis() as u64;
            let borders = Borders::new(&site, here.unit_factor);
            let narrowed = a.str("AREA").is_some();
            let metres_per_unit = crs::metres_per_unit(&site.crs).unwrap_or(1.0);
            let first_crs = deliveries.iter().filter_map(|d| here.headers.get(d)).map(|h| h.crs.clone()).find(|c| !c.is_empty()).unwrap_or_else(|| crs_new.clone());
            let tol = tolerance(&first_crs, &crs_new) / metres_per_unit;
            let read_now = |(mut kept, left): (Vec<Json>, Vec<Json>), timings: &mut BTreeMap<&str, u64>| -> Result<Now, String> {
                let clock = Instant::now();
                people::leave_out(&form, layer, &mut kept);
                let omitted = people::said_left_out(&form, layer, &kept);
                let mut outcome = meaning::objects(&form, layer, &form.kinds, &kept)?;
                *timings.entry("meaning_ms").or_default() += clock.elapsed().as_millis() as u64;
                let placement = Placement::start();
                let transform = form.placing(layer, &placement, crs::Served { crs: &crs_new, stored: stored.as_deref() }, &site.crs).map_err(|e| format!("{form_id} · {crs_new} · {e}"))?;
                let read_from: Vec<&Json> = outcome.things.iter().map(|t| &kept[t.row]).collect();
                let rounded = Rounded::of(&read_from, &crs_new, &|i| meaning::shown_name_or_id(&form, layer, read_from[i]));
                transform.rounded_to(rounded.metres);
                let mut news = Vec::with_capacity(outcome.things.len());
                for t in &mut outcome.things {
                    let shape = compare::shape_of(t, &|x, y| transform.apply([x, y]))?;
                    t.body = t.body.take().map(|b| b.placed(&|x, y| transform.apply([x, y]), 1.0)).transpose()?;
                    placement.end_object(true);
                    news.push(Supplied { kind: t.kind.clone(), identifier: t.identifier.clone(), quality: t.quality.clone(), status: t.status, properties: t.properties.clone(), relations: t.relations.iter().map(|(role, to)| (role.clone(), to.trim_start_matches("src:").to_string())).collect(), shape, model: t.body.as_ref().map(|b| b.print.clone()) });
                }
                if let Some(shortfall) = placement.shortfall(&site.crs) {
                    return Err(format!("{form_id} · {shortfall}"));
                }
                Ok(Now { omitted, kept, left, outcome, placement, transform, rounded, news })
            };
            if old_list.iter().any(Old::number_lost) {
                numbers_under_another_name(&mut old_list, &read_now((features.clone(), Vec::new()), &mut timings)?, &meaning_of.identifier, tol);
            }
            let asked_about = |i: usize| -> Result<bool, String> { Ok(!narrowed || borders.meets_any(&areas, &placed_of(&old_list[i].supplied.shape, borders.site, borders.unit))?) };
            let stable = meaning_of.proven_stable() && !old_list.iter().any(Old::number_lost);
            let olds_supplied = as_told_now(&here, &old_list, meaning_of.kind.as_deref().and_then(|kind| form.kinds.get(kind)));
            let compared = |features: Vec<Json>, timings: &mut BTreeMap<&str, u64>| -> Result<Compared, String> {
                let now = read_now(features.into_iter().partition(|f| fetch::kept(&form, layer, f)), timings)?;
                let clock = Instant::now();
                let found = compare::compare(&olds_supplied, &now.news, stable, tol);
                *timings.entry("compare_ms").or_default() += clock.elapsed().as_millis() as u64;
                Ok(Compared { now, found })
            };
            let mut looked = compared(features, &mut timings)?;
            let mut sought = fetch::Sought::new();
            for &i in looked.found.missing.iter().chain(&looked.found.unmatched_old) {
                if asked_about(i)? {
                    let old = &old_list[i];
                    sought.extend(old.supplied.identifier.clone().map(|id| (id, old.identifier_parts.clone())));
                }
            }
            let mut looked_only_around = false;
            let mut untraced = None;
            let mut unasked = BTreeSet::new();
            let mut traced_ids: HashSet<String> = HashSet::new();
            if !sought.is_empty() && meaning_of.identity != Identity::UniqueInDelivery {
                progress(format!("{form_id} · {layer} · {}", tr("zoeken wat niet meer in het gebied ligt…", "looking for what is no longer in the area…")));
                let clock = Instant::now();
                let delivered = looked.now.kept.iter().chain(&looked.now.left).find(|f| meaning::identifier_of(&form, layer, f).is_some_and(|id| !people::stands_for_an_address(&id)));
                let request = fetch::Request { form: &opened, layer, together: &together[form_id], area: areas[0].clone(), key: a.str("KEY"), most: None, large: true, cancelled, progress };
                let traced = fetch::trace(&request, &areas, &sought, delivered);
                *timings.entry("trace_ms").or_default() += clock.elapsed().as_millis() as u64;
                if cancelled() {
                    return Err(place::cancelled_text());
                }
                let readable = traced.map_err(|fault| fault.says()).and_then(|traced| {
                    let mut beyond: Vec<Json> = traced.features.into_iter().filter(|f| seen_text.insert(f.to_string())).collect();
                    let measured = series::gather(&of_series(), &mut beyond, None).map_err(|fault| fault.says())?;
                    notes.extend(measured.lines().into_iter().map(|said| format!("{form_id}: {said}")));
                    compared(beyond.clone(), &mut timings)?;
                    Ok((beyond, traced.anywhere, traced.unasked))
                });
                match readable {
                    Ok((beyond, anywhere, not_asked)) => {
                        looked_only_around = !anywhere;
                        unasked = not_asked;
                        if !beyond.is_empty() {
                            traced_ids = beyond.iter().filter_map(|f| meaning::identifier_of(&form, layer, f)).collect();
                            looked = compared(looked.now.kept.into_iter().chain(looked.now.left).chain(beyond).collect(), &mut timings)?;
                        }
                    }
                    Err(why) => untraced = Some(why),
                }
            }
            let absent_fields = &looked.now.outcome.absent_fields;
            if !absent_fields.is_empty() {
                let none_recognised = looked.found.pairs.is_empty();
                let gone: HashSet<usize> = looked.found.missing.iter().copied().collect();
                let recognised: HashMap<usize, &Supplied> = looked.found.pairs.iter().map(|(old, new, _)| (*old, &looked.now.news[*new])).collect();
                let still_delivered = old_list.iter().enumerate().filter(|(i, _)| none_recognised || !gone.contains(i)).map(|(i, old)| (old, recognised.get(&i).copied()));
                let lost = values_lost(&here, still_delivered, layer, &form, &looked.now)?;
                if !lost.is_empty() {
                    let request = fetch::Request { form: &opened, layer, together: &together[form_id], area: areas[0].clone(), key: a.str("KEY"), most: None, large: true, cancelled, progress };
                    let described = fetch::server(&request).and_then(|server| server.fields());
                    if cancelled() {
                        return Err(place::cancelled_text());
                    }
                    let undescribed: Vec<String> = lost.into_iter().filter(|field| !described.as_ref().is_ok_and(|known| known.contains(field))).collect();
                    if !undescribed.is_empty() {
                        let (withheld, gone): (Vec<String>, Vec<String>) = undescribed.into_iter().partition(|field| field == "description" && personal_descriptions.is_some());
                        let withheld = personal_descriptions.filter(|_| !withheld.is_empty()).map(|said| format!("{said} {}", tr("Kies in het formulier een andere kolom.", "Choose another column in the form.")));
                        let gone = (!gone.is_empty()).then(|| no_longer_filled(&gone, &described));
                        return Err(format!("{form_id} · {}", withheld.into_iter().chain(gone).collect::<Vec<_>>().join(" ")));
                    }
                }
                notes.push(format!("{form_id}: {} {}.", tr("de bron geeft hier nu bij geen enkel object een waarde voor:", "the source now gives no value for any object here for:"), absent_fields.iter().map(String::as_str).collect::<Vec<_>>().join(", ")));
            }
            let Compared { now: Now { omitted, kept: kept_features, left, outcome, placement, transform, rounded, news }, found: mut c } = looked;
            notes.extend(omitted.into_iter().map(|said| format!("{form_id}: {said}")));
            for (i, _, d) in &mut c.pairs {
                for (name, old, _) in &mut d.properties {
                    *old = old_list[*i].supplied.properties.get(name).cloned();
                }
            }
            c.added.retain(|&j| news[j].identifier.as_ref().is_none_or(|id| !traced_ids.contains(id)));
            c.unmatched_new.retain(|&j| news[j].identifier.as_ref().is_none_or(|id| !traced_ids.contains(id)));
            if outcome.things.is_empty() && left.is_empty() {
                if !without_position.is_empty() || nameless_without_position {
                    return Err(format!("{form_id} · {}", tr("de bron levert rijen zonder leesbare positie en geen objecten met een leesbare positie in dit gebied. Controleer de geometrie of de coördinaten in de bron.", "the source contains rows without a readable position and no objects with a readable position in this area. Check the geometry or coordinates in the source.")));
                }
                return Err(format!("{form_id} · {} {} {}", tr("de bron leverde niets in dit gebied, terwijl de tekening er", "the source delivered nothing in this area, while the drawing holds"), objects(list.len()), tr("van heeft. Dat wijst op een ander adres, stelsel of gebied, niet op verdwenen objecten; controleer het formulier.", "of it. That points to another address, coordinate system or area, not to things that are gone; check the form.")));
            }
            notes.extend(outcome.without_start().into_iter().map(|(why, count)| format!("{form_id}: {}", why.says(count))));
            notes.extend(outcome.left_without_area().into_iter().map(|said| format!("{form_id}: {said}")));
            if form.personal {
                notes.extend(outcome.left_unknown(&form.kinds).into_iter().map(|said| format!("{form_id}: {said}")));
            }
            let mut left_out = Vec::new();
            if form.personal {
                let recognised: HashSet<String> = c.pairs.iter().filter_map(|(_, new, _)| news[*new].identifier.clone()).filter(|id| traced_ids.contains(id)).collect();
                let rows_left_out = rows_left_out.unwrap_or_default().without(&recognised);
                notes.extend(rows_left_out.in_short().map(|said| format!("{form_id}: {said}")));
                left_out.extend(rows_left_out.in_full().into_iter().chain(outcome.left_out_in_full(&form.kinds)).chain(scene_warning));
            }
            let unplaced = without_position.iter().map(|id| (id.as_str(), tr("zonder positie", "without a position")));
            let unreadable: HashMap<&str, &str> = unplaced.chain(outcome.refused.iter().filter_map(|r| Some((r.identifier.as_deref()?, r.reason.as_str())))).collect();
            let left_ids: Vec<Option<String>> = left.iter().map(|f| meaning::identifier_of(&form, layer, f)).collect();
            let unnamed = outcome.refused.iter().filter(|r| r.identifier.is_none()).count() + left_ids.iter().filter(|id| id.is_none()).count();
            let left_ids: HashSet<String> = left_ids.into_iter().flatten().collect();
            for (i, j, d) in &mut c.pairs {
                let thing = &outcome.things[*j];
                let feature = &kept_features[thing.row];
                if !d.none() && old_list[*i].body.as_ref().zip(thing.body.as_ref()).is_some_and(|(old, new)| old.same_within(new, metres_per_unit, city::APART_BY_ROUNDING)) {
                    d.model = false;
                    if matches!(&d.moved, Some(Moved::By(u) | Moved::Reshaped(u)) if u * metres_per_unit <= city::APART_BY_ROUNDING) {
                        d.moved = None;
                    }
                    let original = here.things[old_list[*i].index].record.as_ref().and_then(|r| r.origin.as_ref())
                        .and_then(|o| here.form(&o.form)).and_then(|f| f.meaning(layer));
                    d.properties.retain(|(name, before, after)| {
                        let Some(mapping) = measured_from_body(&meaning_of, name) else { return true };
                        if original.and_then(|m| m.properties.get(name)) != Some(mapping) { return true; }
                        match (before, after) {
                            (Some(Value::Number(_)), Some(Value::Number(_))) => false,
                            (Some(Value::Elevation(a)), Some(Value::Elevation(b))) => a.datum() != b.datum(),
                            _ => true,
                        }
                    });
                }
                d.properties.retain(|(property, _, _)| !series::not_read_now(&meaning_of, feature, property));
            }
            let shapes: Vec<Shape> = news.iter().map(|n| n.shape.clone()).collect();
            for (_, _, d) in &mut c.pairs {
                d.moved = d.moved.take().map(|m| match m {
                    Moved::By(u) => Moved::By(u * metres_per_unit),
                    Moved::Reshaped(u) => Moved::Reshaped(u * metres_per_unit),
                });
            }
            if form.technique == "i3s" && (nameless_without_position || !without_position.is_empty()) {
                let before = c.pairs.len();
                c.pairs.retain(|(_, j, d)| {
                    let incomplete = nameless_without_position || news[*j].identifier.as_ref().is_some_and(|id| without_position.contains(id));
                    !incomplete || (d.moved.is_none() && !d.model)
                });
                let deferred = before - c.pairs.len();
                if deferred > 0 {
                    let reason = if nameless_without_position {
                        tr("Niet alle delen zijn aan een gebouw toe te wijzen. Ook echte wijzigingen in deze laag kunnen daardoor wachten.", "Some parts cannot be assigned to a building. This may also delay genuine changes in this layer.")
                    } else {
                        tr("Van deze gebouwen ontbreken delen.", "Parts of these buildings are missing.")
                    };
                    notes.push(format!("{form_id} · {layer} · {} {deferred}. {reason} {}", tr("Aantal gebouwen waarvan vorm en kenmerken nog niet zijn bijgewerkt:", "Buildings with shape and attribute changes deferred:"), tr("Probeer het opnieuw met de volledige levering.", "Try again with the complete delivery.")));
                }
            }
            const TOO_FEW_TO_TELL: usize = 3;
            let is_far = |d: &Difference| matches!(d.moved, Some(Moved::By(m) | Moved::Reshaped(m)) if m > 100.0);
            let far: Vec<_> = c.pairs.iter().filter(|(_, _, d)| is_far(d)).map(|(i, j, _)| (compare::anchor(&old_list[*i].supplied.shape), compare::anchor(&news[*j].shape))).collect();
            let inside: Vec<&Difference> = c.pairs.iter().filter(|(_, j, _)| news[*j].identifier.as_ref().is_none_or(|id| !traced_ids.contains(id))).map(|(_, _, d)| d).collect();
            let far_inside = inside.iter().filter(|d| is_far(d)).count();
            let hardly_any_stayed = if inside.is_empty() { !far.is_empty() } else { far_inside * 2 > inside.len() };
            let too_few = far.len() < TOO_FEW_TO_TELL;
            if hardly_any_stayed && too_few && far_inside == inside.len() {
                notes.push(format!("{form_id}: {}: {}. {} {crs_new}. {}",
                    tr("bij de bron nu meer dan 100 m verderop, terwijl geen getekend object op zijn plek bleef", "now more than 100 m away at the source, while no drawn object stayed in place"), objects(far.len()),
                    tr("Bij zo weinig is niet te zien of ze echt verplaatst zijn of dat de bron een ander stelsel levert dan", "With so few it cannot be told whether they really moved or the source delivers in another coordinate system than"),
                    tr("Controleer dat voordat je het overneemt.", "Check that before you take it over.")));
            } else if hardly_any_stayed && !too_few && (far_inside > 0 || compare::shifted_together(&far, 1.0 / metres_per_unit)) {
                return Err(format!("{form_id} · {} {crs_new}. {}", tr("de bron levert nu coördinaten die alle objecten honderden meters verschuiven; waarschijnlijk in een ander stelsel dan het formulier zegt:", "the source now delivers coordinates that shift every object by hundreds of metres; probably in another coordinate system than the form says:"), tr("Pas het stelsel in het formulier aan.", "Correct the coordinate system in the form.")));
            }
            let to_another_reference = another_reference(c.pairs.iter().map(|(i, j, _)| (&old_list[*i].supplied, &news[*j])));
            if let Some((then, today)) = to_another_reference.filter(|_| !asked.new_reference) {
                return Err(crate::sources::detail::another_reference(&form.id, &today, &then, StandsThere::Objects, &format!("GIS_UPDATE FORM={} REFERENCE=new", form.id)));
            }
            let mut set_right: Vec<f64> = Vec::new();
            let mut stopping_short = 0;
            for (i, j, d) in &mut c.pairs {
                let t = &here.things[old_list[*i].index];
                let Some(r) = t.record.as_ref().filter(|_| d.moved.is_none()) else { continue };
                let supplied = drawn_as_supplied(t).is_some();
                if !supplied && shape_is_mine(t, r).is_none() {
                    continue;
                }
                let Some(kind) = here.kinds.get(&r.kind) else { continue };
                let header = r.origin.as_ref().and_then(|o| here.headers.get(&o.delivery));
                let placed_in = header.map(|h| areas_of(&h.area)).unwrap_or_default();
                let asked = header.map(|h| redrawn_in(h, to_the_project, &shapes[*j], &borders)).unwrap_or_default();
                let filled = to_the_project.filter(|project| areas.contains(project));
                stopping_short += usize::from(supplied && filled.is_some_and(|project| stops_short_of(project, &shapes[*j], kind, &asked, &borders)));
                let elsewhere = supplied.then(|| drawn_elsewhere(&drawn_corners(&here.doc, t), &shapes[*j], kind, &placed_in, &borders, metres_per_unit)).flatten();
                if let Some(m) = elsewhere {
                    d.moved = Some(Moved::By(m));
                    set_right.push(m);
                } else if let Some(m) = grows_with_the_area(&shapes[*j], kind, &placed_in, &asked, &borders, metres_per_unit) {
                    d.moved = Some(Moved::Reshaped(m));
                }
            }
            if let Some(most) = set_right.iter().copied().max_by(f64::total_cmp) {
                notes.push(format!("{form_id}: {} {} {}. {}", objects(set_right.len()),
                    tr("zijn eerder met een andere omzetting geplaatst en staan naast de plek van nu, tot", "were placed earlier by another conversion and stand away from their position of now, by up to"), metres(most),
                    tr("De bron heeft ze niet verplaatst; overnemen zet ze recht.", "The source did not move them; taking the change puts them right.")));
            }
            if stopping_short > 0 {
                notes.push(format!("{form_id} · {layer}: {}: {}. {}", tr("nog afgesneden aan de rand van het gebied waarvoor ze geplaatst zijn, midden in het projectgebied van nu", "still cut at the edge of the area they were placed for, inside the project area of now"), objects(stopping_short),
                    tr("Verwijder ze en voeg de bron opnieuw toe om ze tot de rand van het projectgebied te tekenen.", "Delete them and add the source again to draw them up to the edge of the project area.")));
            }
            let promise = meaning_of.proven_complete();
            let mut items = Vec::new();
            for (i, j, d) in &c.pairs {
                let t = &here.things[old_list[*i].index];
                let r = t.record.as_ref().ok_or("record")?;
                let mut d = d.clone();
                let mut columns = place::source_columns(&form, layer, &kept_features[outcome.things[*j].row], &outcome.things[*j]);
                columns.retain(|name, value| !r.left_out(name, value));
                for (name, old) in r.source_columns() {
                    let new = columns.remove(name).unwrap_or_default();
                    if old != &new { d.columns.push((name.clone(), old.clone(), new)); }
                }
                d.columns.extend(columns.into_iter().filter(|(_, value)| !value.is_null()).map(|(key, value)| (key, Json::Null, value)));
                d.properties.retain(|(property, _, _)| !r.unread(property, Layer::Supplied));
                let (after, stuck) = here.in_the_kind(&with_taken(r, &d), &news[*j].kind, &news[*j].properties);
                let stuck: Vec<(String, Layer, Value)> = stuck.into_iter().filter(|(_, layer, _)| *layer != Layer::Supplied).collect();
                if d.none() && after.kind == r.kind && stuck.is_empty() {
                    continue;
                }
                let is_stuck = |property: &str| stuck.iter().any(|(name, _, _)| name == property);
                let in_another_meaning = stuck.iter().map(|(name, layer, mine)| Conflict { property: name.clone(), now: news[*j].properties.get(name).cloned(), mine: mine.clone(), layer: *layer, needed: true, other_meaning: true });
                let conflicts = conflicts(t, r, &d, &|name, value| told_by(&here, &news[*j].kind, &r.kind, name, value)).into_iter().filter(|c| !is_stuck(&c.property)).chain(in_another_meaning).collect();
                let designed = designed(r, &d).into_iter().filter(|(property, _)| !is_stuck(property)).collect();
                let kind = if stuck.is_empty() { after.kind.clone() } else { news[*j].kind.clone() };
                let renewed = !d.none() && !another_kind(&r.kind, &kind) && only_new_readings(here.kinds.get(&r.kind), &d);
                let layers = here.layers_worn(t, r, &after, &looks);
                let made_with = r.origin.as_ref().and_then(|o| here.form(&o.form)).and_then(|form| form.meaning(layer));
                let relabelled = (after.kind != r.kind).then(|| (here.labelled(&r.kind, r), here.labelled(&after.kind, &after))).filter(|(old, new)| old != new);
                items.push(Item { what: What::Changed, thing: Some(t.id), new: Some(*j), key: t.id.to_string(), kind_before: r.kind.clone(), kind, relabelled, layers, source: news[*j].identifier.clone(), conflicts, own: own_work(r) || edited_unanswered(t), designed, body_erased: old_list[*i].supplied.model.is_some() && !t.views.iter().filter_map(|h| here.entity(h)).any(body::is_body), stood: d.model.then(|| old_list[*i].supplied.shape.clone()), difference: d, shape_stays: false, renewed, taken_out: BTreeMap::new() }.without_what_tells_of_people(Some(&meaning_of), made_with));
            }
            let mut why_not: Vec<&str> = Vec::new();
            if !stable {
                why_not.push(if meaning_of.proven_stable() {
                    tr("deze uitgave van het formulier gebruikt een ander kenmerk dan de tekening bewaart", "this revision of the form uses another identifier than the drawing keeps")
                } else {
                    tr("het formulier belooft geen kenmerk dat over leveringen heen gelijk blijft", "the form promises no identifier that stays the same across deliveries")
                });
            }
            if !promise {
                why_not.push(tr("het formulier belooft niet dat de bron compleet is", "the form does not promise that the source is complete"));
            }
            if !complete {
                why_not.push(tr("het antwoord van de bron was niet compleet", "the source's answer was not complete"));
            }
            if unnamed > 0 || nameless_without_position {
                why_not.push(tr("de bron leverde objecten die niet te lezen zijn en geen kenmerk hebben", "the source delivered objects that cannot be read and have no identifier"));
            }
            if untraced.is_some() {
                why_not.push(tr("de bron zei niet of ze verderop nog bestaan", "the source did not say whether they still exist further away"));
            }
            let mut unread: Vec<String> = Vec::new();
            let mut told_as_unread: HashSet<&str> = HashSet::new();
            let mut not_asked: Vec<String> = Vec::new();
            let mut absent = 0;
            for &i in &c.unmatched_old {
                absent += usize::from(asked_about(i)?);
            }
            for &i in &c.missing {
                let t = &here.things[old_list[i].index];
                let r = t.record.as_ref().ok_or("record")?;
                let source = old_list[i].supplied.identifier.clone();
                if !asked_about(i)? {
                    continue;
                }
                if source.as_ref().is_some_and(|s| left_ids.contains(s)) {
                    items.push(Item::of(What::LeftOut, Some(t.id), None, &r.kind, source, own_work(r)));
                } else if let Some((s, reason)) = source.as_deref().and_then(|s| unreadable.get_key_value(s)) {
                    told_as_unread.insert(s);
                    unread.push(format!("{} ({reason})", old_list[i].shown_name(&form, layer).unwrap_or_else(|| t.id.to_string())));
                } else if source.as_ref().is_some_and(|s| why_not.is_empty() && unasked.contains(s)) {
                    not_asked.push(old_list[i].shown_name(&form, layer).unwrap_or_else(|| t.id.to_string()));
                } else if why_not.is_empty() {
                    items.push(Item::of(What::Gone, Some(t.id), None, &r.kind, source, the_users_work(t, r)));
                } else {
                    absent += 1;
                }
            }
            if let Some(why) = untraced {
                notes.push(format!("{form_id}: {}: {why}", tr("zoeken buiten het gebied lukte niet", "looking outside the area failed")));
            }
            let gone = items.iter().filter(|it| it.what == What::Gone).count();
            if looked_only_around && gone > 0 {
                notes.push(format!("{form_id}: {}: {}. {} {}.", tr("weg bij de bron", "gone at the source"), objects(gone), tr("Deze bron is niet naar één object te vragen; gezocht is in het gebied en eromheen, tot", "This source cannot be asked for one object; looked for in the area and around it, up to"), metres(fetch::LOOKED_AROUND_METRES)));
            }
            if gone > 0 && c.pairs.is_empty() {
                notes.push(format!("{form_id}: {}", tr("van de getekende objecten is er bij de bron niet één teruggevonden. Dat gebeurt ook als de bron een ander stelsel is gaan leveren; controleer dat voordat je ze laat verwijderen.", "not one of the drawn objects was found at the source. That also happens when the source starts to deliver in another coordinate system; check that before you have them removed.")));
            }
            if !not_asked.is_empty() {
                notes.push(format!("{form_id}: {}: {}: {}{}", tr("niet in het gebied en niet op kenmerk op te vragen, dus niet als weg geteld en blijven staan zoals ze zijn", "not in the area and cannot be asked for by identifier, so not counted as gone and kept as they are"), objects(not_asked.len()), not_asked.iter().take(5).cloned().collect::<Vec<_>>().join("; "), if not_asked.len() > 5 { " …" } else { "" }));
            }
            let mut erased_sources = HashMap::<_, Vec<_>>::new();
            for &i in gone_here.get(form_id).into_iter().flatten() {
                let id = here.things[i].id;
                if let Some((key, row)) = erased_source(&here, &form, layer, &crs_new, &id) {
                    erased_sources.entry(key).or_default().push((id, row));
                }
            }
            let mut erased = HashMap::new();
            if !erased_sources.is_empty() {
                let added = c.added.iter().filter_map(|&j| {
                    let feature = &kept_features[outcome.things[j].row];
                    let key = SourceKey::of(&form, layer, news[j].identifier.clone(), feature);
                    erased_sources.contains_key(&key).then(|| (j, key, form.only_what_is_read(layer, feature.clone())))
                }).collect();
                erased = match_erased(erased_sources, added);
            }
            for &j in &c.added {
                let source = news[j].identifier.clone();
                match erased.remove(&j) {
                    Some(id) => items.push(Item::of(What::Erased, Some(id), Some(j), &news[j].kind, source, false)),
                    None => items.push(Item::of(What::New, None, Some(j), &news[j].kind, source, false)),
                }
            }
            if !unread.is_empty() {
                let shown: Vec<&str> = unread.iter().take(5).map(String::as_str).collect();
                notes.push(format!("{form_id}: {}: {}: {}{}", tr("nog geleverd maar nu niet te lezen, dus niet als weg geteld en blijven staan zoals ze zijn", "still delivered but now unreadable, so not counted as gone and kept as they are"), objects(unread.len()), shown.join("; "), if unread.len() > shown.len() { " …" } else { "" }));
            }
            let not_yet_told = outcome.refused.iter().filter(|r| r.identifier.as_deref().is_none_or(|id| !told_as_unread.contains(id)));
            notes.extend(place::why_refused(not_yet_told).map(|said| format!("{form_id}: {said}")));
            if absent > 0 {
                let reason = if why_not.is_empty() { vec![tr("ze hebben geen kenmerk van de bron", "they have no identifier from the source")] } else { why_not.clone() };
                notes.push(format!("{form_id}: {}: {}. {} {}.", tr("niet meer herkenbaar geleverd en niet als weg gemeld", "no longer recognisably delivered and not reported as gone"), objects(absent), tr("Want", "Because"), reason.join("; ")));
            }
            if !c.unmatched_new.is_empty() {
                notes.push(format!("{form_id}: {}: {}.", tr("bij de bron niet eenduidig aan een object in de tekening te koppelen en niet als nieuw gemeld", "at the source not unambiguously matched to an object in the drawing and not reported as new"), objects(c.unmatched_new.len())));
            }
            let accuracy = transform.accuracy();
            let noted = placement.note(&site.crs);
            let worth_a_note = noted.is_some() || rounded.worst(accuracy) > accuracy.metres();
            let position = form.with_position_doubt(layer, rounded.beside(noted.unwrap_or_else(|| accuracy.describe()), accuracy));
            if worth_a_note {
                notes.push(format!("{form_id}: {position}"));
            }
            if !stable {
                notes.push(format!("{form_id}: {}", if meaning_of.proven_stable() {
                    tr("objecten zijn op inhoud en plaats gevolgd, omdat deze uitgave van het formulier een ander kenmerk gebruikt dan de tekening bewaart", "objects were followed by content and place, because this revision of the form uses another identifier than the drawing keeps")
                } else {
                    tr("zonder vast nummer vergelijken we plaats en inhoud. Bekijk de overige objecten door de bron in een tweede tekening te plaatsen", "without a stable number we compare position and content. To inspect unmatched objects, place the source in a second drawing")
                }));
            }
            if c.repeated > 0 {
                notes.push(format!("{form_id}: {} {}", c.repeated, tr("objecten delen hun kenmerk met een ander; ze zijn op inhoud en plaats gevolgd, niet op dat kenmerk", "objects share their identifier with another; they were followed by content and place, not by it")));
            }
            let bounds = c
                .pairs
                .iter()
                .filter_map(|(i, j, _)| {
                    let t = &here.things[old_list[*i].index];
                    let asked = here.headers.get(&t.record.as_ref()?.origin.as_ref()?.delivery).map(|h| redrawn_in(h, to_the_project, &shapes[*j], &borders)).filter(|a| !a.is_empty())?;
                    Some((t.id, asked))
                })
                .collect::<HashMap<Uuid, Vec<Area>>>();
            let asked_for = |areas: Vec<Area>, before: Option<&String>| {
                let now = to_the_project.filter(|project| areas.contains(project)).and_then(|project| serde_json::to_string(project).ok());
                now.or_else(|| before.cloned()).filter(|project| !project.is_empty()).map(|project| (areas, project))
            };
            let for_every_delivery = headers.last().map(|h| &h.project_area).filter(|_| headers.iter().all(|h| !h.project_area.is_empty()));
            let mut for_the_project: Vec<(Vec<Area>, String)> = asked_for(areas.clone(), for_every_delivery).into_iter().collect();
            for_the_project.extend(to_the_project.and_then(|project| asked_for(vec![project.clone()], None)));
            for header in &headers {
                for areas in [areas_of(&header.area), asked_in(header, to_the_project)] {
                    for_the_project.extend(asked_for(areas, Some(&header.project_area)));
                }
            }
            let mut bounds_of_new = HashMap::new();
            if let Some(project) = to_the_project.filter(|project| areas.contains(project)) {
                let outside_all = between(&areas);
                for j in items.iter().filter(|it| it.what == What::New && !outside_all.is_empty()).filter_map(|it| it.new) {
                    let placed = placed_of(&shapes[j], &site, here.unit_factor);
                    if borders.meets_any(&outside_all, &placed)? {
                        let within = std::iter::once(project).chain(&areas).find(|area| borders.meets_any(std::slice::from_ref(area), &placed).unwrap_or(false));
                        bounds_of_new.insert(j, vec![within.unwrap_or(project).clone()]);
                    }
                }
            }
            let mut beyond = Vec::new();
            for it in &mut items {
                let rebuilt = match it.what {
                    What::New => true,
                    What::Changed => it.difference.moved.is_some(),
                    _ => false,
                };
                let (Some(j), Some(kind)) = (it.new, here.kinds.get(&it.kind)) else { continue };
                if !rebuilt || !kind.cut_at_area {
                    continue;
                }
                let placed = placed_of(&shapes[j], &site, here.unit_factor);
                let within = it.thing.and_then(|t| bounds.get(&t)).or_else(|| bounds_of_new.get(&j)).map_or(areas.as_slice(), Vec::as_slice);
                let border = borders.around(within, &placed)?;
                if place::fitted(placed, border.as_deref(), kind).is_ok() {
                    continue;
                }
                if it.what == What::New {
                    beyond.push(j);
                } else if !it.difference.columns.is_empty() || !it.difference.properties.is_empty() || !it.difference.relations.is_empty() || it.difference.status.is_some() {
                    it.difference.moved = None;
                    it.conflicts.retain(|c| c.property != change::SHAPE);
                    it.shape_stays = true;
                } else {
                    *it = Item { what: What::LeftOut, new: None, difference: Difference::default(), conflicts: Vec::new(), designed: Vec::new(), relabelled: None, layers: None, taken_out: BTreeMap::new(), ..it.clone() };
                }
            }
            if !beyond.is_empty() {
                let names: Vec<String> = beyond.iter().take(5).map(|&j| outcome.things[j].row).map(|row| meaning::named_or_row(meaning::shown_name(&form, layer, &kept_features[row]).as_deref(), row)).collect();
                notes.push(format!("{form_id}: {}: {}: {}{}", tr("nieuw bij de bron maar zonder deel binnen het gebied, dus niet geplaatst", "new at the source but with no part inside the area, so not placed"), objects(beyond.len()), names.join("; "), if beyond.len() > names.len() { " …" } else { "" }));
                items.retain(|it| !(it.what == What::New && it.new.is_some_and(|j| beyond.contains(&j))));
            }
            if items.iter().any(|it| matches!(it.what, What::New | What::Changed | What::Gone))
                && file_modified.is_some_and(|time| headers.iter().filter_map(|h| h.file_modified).any(|used| used.saturating_sub(time) > Duration::from_secs(2).as_nanos()))
            {
                warnings.insert(format!("{form_id} · {}", tr("Dit bestand heeft een eerdere wijzigingsdatum dan het bestand waarmee deze objecten zijn bijgewerkt. Controleer de versie voordat je wijzigingen overneemt.", "This file has an earlier modification time than the file used for these objects. Check the version before taking changes.")));
            }
            let features = kept_features.into_iter().map(|feature| form.only_what_is_read(layer, feature)).collect();
            Ok(Some(Group { form, file, file_modified, layer: layer.clone(), crs: crs_new, position, areas, at, updated, complete, features, things: outcome.things, shapes, bounds, bounds_of_new, for_the_project, items, to_another_reference: to_another_reference.is_some(), left_out }))
        })();
        if cancelled() {
            return Err(place::cancelled_text());
        }
        match looked_at {
            Ok(group) => groups.extend(group.map(Group::with_keys)),
            Err(e) => failed.push(e),
        }
    }
    if groups.is_empty() && !failed.is_empty() {
        source_notes.extend(failed);
        return Err(format!("{} {}", source_notes.join("\n"), tr("Er is niets bijgewerkt.", "Nothing was updated.")));
    }
    notes.extend(source_notes);
    notes.extend(failed.into_iter().map(|e| format!("{}: {e}", tr("niet bekeken, dus gelaten zoals het is", "not looked at, so left as it is"))));
    if groups.is_empty() {
        return Err(format!("{} · {}", wanted.unwrap_or_default(), tr("geen objecten uit dit formulier in de tekening", "no objects from this form in the drawing")));
    }
    let (mut json, text) = report(&here, &groups, &warnings, &notes, started.elapsed().as_millis() as u64);
    json["timings"] = json!(timings);
    json["says"] = json!(text);
    LOOKED.keep(&target, content, Some(Look { asked, file_bindings, frame: Frame::of(&site, here.unit_factor), groups }));
    Ok((json, text))
}

pub fn placed_in(journal: &Journal, id: &Uuid) -> Option<Uuid> {
    journal.changes.iter().filter_map(|c| if let Cause::Import(d) = c.cause { Some(d) } else { None }).find(|d| {
        bridge::xrecords_read(&originals::path(d), &[originals::THINGS]).is_ok_and(|r| r.iter().any(|(_, e)| originals::read_things(e).contains(id)))
    })
}

fn only_new_readings(kind: Option<&Kind>, d: &Difference) -> bool {
    let beside_them = Difference { properties: Vec::new(), ..d.clone() };
    beside_them.none() && !d.properties.is_empty() && d.properties.iter().all(|(name, _, _)| kind.and_then(|k| k.property(name)).is_some_and(|p| p.reading))
}

fn with_taken(r: &Record, d: &Difference) -> Record {
    let mut after = r.clone();
    for (p, _, new) in &d.properties {
        match new {
            Some(v) => after.set(p, Layer::Supplied, v.clone()),
            None => unset(&mut after, p, Layer::Supplied),
        };
    }
    for (role, _, new) in &d.relations {
        after.supply_relation(role, new.clone());
    }
    if let Some((_, now)) = d.status {
        supply_status(&mut after, now);
    }
    after
}

fn supply_status(r: &mut Record, now: Status) -> Option<Status> {
    let old = r.status.iter().position(|(l, _)| *l == Layer::Supplied).map(|at| r.status.remove(at).1);
    r.status.push((Layer::Supplied, now));
    r.status.sort_by_key(|(l, _)| *l);
    old
}

#[derive(PartialEq, Eq, Hash)]
enum SourceKey {
    Identifier(String),
    Content(u64),
}

impl SourceKey {
    fn of(form: &Form, layer: &str, identifier: Option<String>, feature: &Json) -> Self {
        match identifier {
            Some(id) => Self::Identifier(id),
            None => Self::Content(place::content(form, layer, &form.only_what_is_read(layer, feature.clone()))),
        }
    }
}

fn match_erased(mut erased: HashMap<SourceKey, Vec<(Uuid, Json)>>, mut added: Vec<(usize, SourceKey, Json)>) -> HashMap<usize, Uuid> {
    let mut matched = HashMap::new();
    let mut pair = |same: fn(&Json, &Json) -> bool| {
        added.retain(|(j, key, row)| {
            let Some(candidates) = erased.get_mut(key) else { return true };
            let Some(i) = candidates.iter().position(|(_, old)| same(old, row)) else { return true };
            matched.insert(*j, candidates.remove(i).0);
            false
        });
    };
    pair(|old, new| old == new);
    pair(|old, new| old["geometry"] == new["geometry"]);
    pair(|_, _| true);
    matched
}

fn erased_source(here: &Here, form: &Form, layer: &str, crs: &str, id: &Uuid) -> Option<(SourceKey, Json)> {
    let (delivery, row) = here.rows_of.get(id)?;
    let header = here.headers.get(delivery)?;
    if !header.layer.is_empty() && header.layer != layer { return None; }
    let entries = bridge::xrecords_read(&originals::path(delivery), &[&originals::row_name(originals::row_of(*row))]).ok()?.into_iter().next()?.1;
    let (recorded, feature) = originals::read_row(&entries).ok()?.into_iter().nth(*row as usize % originals::ROWS)?;
    let mut feature = serde_json::from_str(&feature).ok()?;
    people::leave_out(form, layer, std::slice::from_mut(&mut feature));
    let identifier = number_in(form, layer, &header.form, &feature, recorded.map(people::without_address));
    if identifier.is_none() && header.crs != crs { return None; }
    Some((SourceKey::of(form, layer, identifier, &feature), feature))
}

fn kind_word(kinds: &Kinds, kind: &str) -> String {
    kinds.get(kind).and_then(|k| k.name.get(language()).or_else(|| k.name.get("en")).cloned()).unwrap_or_else(|| kind.to_string())
}

fn property_word(kind: Option<&Kind>, property: &str) -> String {
    match property {
        change::SHAPE => tr("vorm", "shape").into(),
        change::STATUS => tr("status", "status").into(),
        other => kind.map_or_else(|| other.replace('_', " "), |k| k.property_name(other, language()).to_lowercase()),
    }
}

fn said(kind: Option<&Kind>, property: &str, v: Option<&Value>) -> String {
    let told = kind.and_then(|k| k.property(property));
    let measured = |n: f64| told.map_or_else(|| exact(n), |p| with_unit(&exact(p.for_people(n)), p.unit_for_people()));
    match v {
        Some(Value::Unknown(record::Reason::Unreadable)) => tr("niet te lezen", "unreadable").into(),
        None | Some(Value::Unknown(_)) => tr("onbekend", "unknown").into(),
        Some(Value::Number(n)) => measured(*n),
        Some(Value::Elevation(e)) => measured(e.metres()),
        Some(Value::Text(t)) if property == change::STATUS => serde_json::from_value::<Status>(json!(t)).map(|s| views::Looks::new(crate::localisation::Region::International, 1.0, 1.0).status_word(s).to_string()).unwrap_or_else(|_| t.clone()),
        Some(Value::Text(t)) => told.map_or_else(|| t.clone(), |p| p.text_name(t, language())),
        Some(Value::Table(rows)) => format!("{} {}", rows.len(), tr("rijen", "rows")),
    }
}

fn said_in_its_reference(kind: Option<&Kind>, property: &str, v: Option<&Value>, beside: Option<&Value>) -> String {
    let said = said(kind, property, v);
    match (v, beside) {
        (Some(Value::Elevation(here)), Some(Value::Elevation(other))) if here.datum() != other.datum() => match here.datum() {
            Some(reference) => format!("{said} {reference}"),
            None => format!("{said} ({})", tr("referentievlak onbekend", "unknown datum")),
        },
        _ => said,
    }
}

fn objects(n: usize) -> String {
    match n {
        1 => tr("1 object", "1 object").into(),
        n => format!("{n} {}", tr("objecten", "objects")),
    }
}

fn exact(n: f64) -> String {
    let text = format!("{n:.4}").trim_end_matches('0').trim_end_matches('.').to_string();
    if language() == "en" { text } else { text.replace('.', ",") }
}

pub(crate) fn metres(m: f64) -> String {
    format!("{} m", views::fixed(m, if m < 1.0 { 2 } else { 1 }, language()))
}

fn item_json(here: &Here, it: &Item) -> Json {
    let (before, kind) = (here.kinds.get(&it.kind_before), here.kinds.get(&it.kind));
    json!({
        "what": it.what,
        "thing": it.thing,
        "key": it.key,
        "kind": it.kind,
        "kind_before": it.becomes_another_kind().then_some(&it.kind_before),
        "drawing_layers": it.layers,
        "source": it.source,
        "properties": it.difference.properties.iter().map(|(p, old, new)| json!({"property": p, "name": property_word(kind, p), "old": old, "new": new, "says": it.from_to(before, kind, p, old.as_ref(), new.as_ref())})).collect::<Vec<_>>(),
        "relations": it.difference.relations.iter().map(|(role, old, new)| json!({"role": role, "old": old, "new": new})).collect::<Vec<_>>(),
        "status": it.difference.status,
        "quality": it.difference.quality,
        "source_columns": it.difference.columns,
        "taken_out": it.taken_out,
        "moved": it.difference.moved,
        "model": it.difference.model,
        "own": it.own,
        "renewed": it.renewed,
        "conflicts": it.conflicts.iter().map(|c| {
            let (mine, now) = sides(before, kind, it, c);
            json!({"property": c.property, "now": c.now, "mine": c.mine, "needed": c.needed, "says": conflict_says(before, kind, c), "name": property_word(kind, &c.property), "now_says": now, "mine_says": mine})
        }).collect::<Vec<_>>(),
        "name": item_name(here, it),
        "line": item_line(here, it),
    })
}

fn sides(before: Option<&Kind>, kind: Option<&Kind>, it: &Item, c: &Conflict) -> (String, String) {
    if c.property != change::SHAPE {
        return (said_in_its_reference(before, &c.property, Some(&c.mine), c.now.as_ref()), said_in_its_reference(kind, &c.property, c.now.as_ref(), Some(&c.mine)));
    }
    let now = match it.difference.moved {
        Some(Moved::By(m)) => format!("{} {}", metres(m), tr("verplaatst", "moved")),
        Some(Moved::Reshaped(m)) => format!("{} ({} {})", tr("andere vorm", "other shape"), tr("tot", "up to"), metres(m)),
        None => tr("andere vorm", "other shape").into(),
    };
    (tr("zoals jij hem zette", "as you placed it").into(), now)
}

fn in_another_meaning(before: &Kind, kind: &Kind, c: &Conflict) -> String {
    let name = property_word(Some(before), &c.property);
    let now = match kind.property(&c.property) {
        Some(p) => format!("{} {} {}", kind.id(), tr("noemt dit", "calls this"), p.told_as()),
        None => format!("{} {}", kind.id(), tr("kent deze eigenschap niet", "does not have this property")),
    };
    format!("{name}: {} {}; {now}. {} {}. {}", tr("jij gaf", "you gave"), said(Some(before), &c.property, Some(&c.mine)),
        tr("Jouw waarde blijft staan zoals je haar bedoelde, en dus houdt dit object", "Your value stays as you meant it, and so this object keeps"), before.id(),
        tr("KIES=bron laat jouw waarde los en neemt de nieuwe soort over.", "CHOOSE=source lets go of your value and takes the new kind."))
}

fn conflict_says(before: Option<&Kind>, kind: Option<&Kind>, c: &Conflict) -> String {
    if let (true, Some(before), Some(kind)) = (c.other_meaning, before, kind) {
        return in_another_meaning(before, kind, c);
    }
    if c.property == change::SHAPE {
        return tr("de bron heeft de vorm veranderd, en jij had de vorm zelf gecorrigeerd", "the source changed the shape, and you had corrected the shape yourself").into();
    }
    let name = property_word(kind, &c.property);
    if c.needed {
        format!("{name}: {} {}, {} {}", tr("de bron zegt nu", "the source now says"), said_in_its_reference(kind, &c.property, c.now.as_ref(), Some(&c.mine)), tr("jij had", "you had"), said_in_its_reference(before, &c.property, Some(&c.mine), c.now.as_ref()))
    } else {
        format!("{name}: {} {}; {}", tr("de bron zegt nu ook", "the source now also says"), said(kind, &c.property, c.now.as_ref()), tr("je correctie is niet meer nodig", "your correction is no longer needed"))
    }
}

fn item_name(here: &Here, it: &Item) -> String {
    format!("{} {}", kind_word(&here.kinds, if it.becomes_another_kind() { &it.kind_before } else { &it.kind }), it.source.clone().unwrap_or_default()).trim().to_string()
}

fn item_line(here: &Here, it: &Item) -> String {
    let (before, kind) = (here.kinds.get(&it.kind_before), here.kinds.get(&it.kind));
    match it.what {
        What::New => tr("nieuw", "new").into(),
        What::Gone if it.own => tr("weg bij de bron; jij had hem veranderd", "gone at the source; you had changed it").into(),
        What::Gone => tr("weg bij de bron", "gone at the source").into(),
        What::LeftOut => tr("valt nu buiten wat je van de bron neemt", "now falls outside what you take from the source").into(),
        What::Erased => tr("door jou gewist, bij de bron nog aanwezig", "erased by you, still at the source").into(),
        What::Changed => {
            let mut parts: Vec<String> = it
                .difference
                .properties
                .iter()
                .map(|(p, old, new)| {
                    let mut part = format!("{} {}", property_word(if new.is_some() { kind } else { before }, p), it.from_to(before, kind, p, old.as_ref(), new.as_ref()));
                    if let Some((_, v)) = it.designed.iter().find(|(d, _)| d == p) {
                        part.push_str(&format!(" ({} {} {})", tr("jouw ontwerp", "your design"), said(before, p, Some(v)), tr("blijft", "stays")));
                    }
                    part
                })
                .collect();
            for (role, old, new) in &it.difference.relations {
                let to = |t: &Option<String>| t.clone().unwrap_or_else(|| tr("niets", "nothing").to_owned());
                parts.push(format!("{} {role} {} → {}", tr("koppeling", "link"), to(old), to(new)));
            }
            if let Some((a, b)) = it.difference.status {
                parts.push(format!("{} {} → {}", tr("status", "status"), said(kind, change::STATUS, Some(&status_value(a))), said(kind, change::STATUS, Some(&status_value(b)))));
            }
            for (name, old, new) in &it.difference.columns {
                parts.push(format!("{} · {name} {} → {}", tr("Bron", "Source"), it.said_before(&of_source_column(name), || record::source_text(old)), record::source_text(new)));
            }
            if let Some((a, b)) = &it.difference.quality {
                let word = |w: &Option<String>| w.clone().unwrap_or_else(|| tr("niets", "nothing").to_owned());
                parts.push(format!("{} {} → {}", tr("kwaliteit volgens de leverancier", "quality by the supplier"), it.said_before(QUALITY, || word(a)), word(b)));
            }
            match it.difference.moved {
                Some(Moved::By(m)) => parts.push(format!("{} {}", tr("verplaatst", "moved"), metres(m))),
                Some(Moved::Reshaped(m)) => parts.push(format!("{} {})", tr("vorm veranderd (tot", "shape changed (up to"), metres(m))),
                None => {}
            }
            if it.difference.model {
                parts.push(tr("model in 3D veranderd", "3D model changed").into());
            }
            if let Some((old, new)) = &it.relabelled {
                let word = |w: &String| if w.is_empty() { tr("leeg", "empty").to_owned() } else { w.clone() };
                parts.push(format!("{} {} → {}", tr("label in de plattegrond", "label in the plan"), word(old), word(new)));
            }
            if let Some((old, new)) = &it.layers {
                parts.push(format!("{} {old} → {new}", tr("laag", "layer")));
            }
            if it.becomes_another_kind() {
                parts.insert(0, format!("{} {} → {}", tr("soort", "kind"), kind_word(&here.kinds, &it.kind_before), kind_word(&here.kinds, &it.kind)));
            } else if parts.is_empty() || it.conflicts.iter().any(|c| c.other_meaning) {
                parts.push(format!("{} {}", tr("de soort is verbeterd:", "the kind was improved:"), it.kind));
            }
            if it.shape_stays {
                parts.push(tr("de nieuwe vorm valt buiten wat je van de bron neemt, dus de vorm blijft zoals hij is", "the new shape falls outside what you take from the source, so the shape stays as it is").into());
            }
            parts.join("; ")
        }
    }
}

fn item_says(here: &Here, it: &Item) -> String {
    let (before, kind) = (here.kinds.get(&it.kind_before), here.kinds.get(&it.kind));
    let mut line = format!("{}: {}", item_name(here, it), item_line(here, it));
    match it.what {
        What::Gone if it.own => line.push_str(&format!(", {}", tr("dus hij blijft staan tot je zegt dat hij weg mag (WEG=verwijderen)", "so it stays until you say it may go (GONE=remove)"))),
        What::LeftOut => line.push_str(&format!("; {}", tr("niet als weg geteld", "not counted as gone"))),
        What::Erased => line.push_str(&format!("; {}", tr("GIS_CHANGES biedt opnieuw tekenen", "GIS_CHANGES offers to draw it again"))),
        _ => {}
    }
    for c in &it.conflicts {
        line.push_str(&format!("\n   {}", conflict_says(before, kind, c)));
    }
    line
}

fn report(here: &Here, groups: &[Group], warnings: &BTreeSet<String>, notes: &[String], ms: u64) -> (Json, String) {
    let count = |w: What| groups.iter().flat_map(|g| &g.items).filter(|i| i.what == w).count();
    let renewed = groups.iter().flat_map(|g| &g.items).filter(|i| i.renewed).count();
    let (new, changed, gone) = (count(What::New), count(What::Changed) - renewed, count(What::Gone));
    let own = groups.iter().flat_map(|g| &g.items).filter(|i| matches!(i.what, What::Changed | What::Gone) && i.own).count();
    let mut head = format!("{new} {}, {changed} {}, {gone} {}", tr("nieuw", "new"), tr("veranderd", "changed"), tr("weg", "gone"));
    if own > 0 {
        head.push_str(&format!("; {own} {}", tr("daarvan heb je zelf ook veranderd", "of them you changed yourself as well")));
    }
    if renewed > 0 {
        head.push_str(&format!("; {} {}", tr("nieuwe meetwaarden bij", "new measured values at"), objects(renewed)));
    }
    let mut lines = vec![head];
    lines.extend(warnings.iter().cloned());
    let mut shown = 0;
    for only_readings in [false, true] {
        for it in groups.iter().flat_map(|g| &g.items).filter(|it| it.renewed == only_readings) {
            if shown < 60 {
                lines.push(item_says(here, it));
            }
            shown += 1;
        }
    }
    if shown > 60 {
        lines.push(format!("… {} {}", shown - 60, tr("meer", "more")));
    }
    lines.extend(notes.iter().cloned());
    if shown == 0 && groups.iter().all(|g| g.complete) && notes.is_empty() {
        lines.push(tr("Niets veranderd bij de bron sinds je levering.", "Nothing changed at the source since your delivery.").into());
    } else if shown == 0 && groups.iter().all(|g| g.complete) {
        lines.push(tr("Niets om over te nemen van de bron.", "Nothing to take over from the source.").into());
    } else if shown == 0 {
        lines.push(tr("Niets gevonden dat veranderd is, maar het antwoord van de bron was niet compleet; kijk opnieuw als de bron alles kan leveren.", "Nothing found that changed, but the source's answer was not complete; look again when the source can deliver everything.").into());
    } else {
        let conflicts = || groups.iter().flat_map(|g| &g.items).flat_map(|i| &i.conflicts);
        if conflicts().any(|c| c.needed) {
            lines.push(tr("Waar de bron nu iets anders zegt dan jij, blijft jouw waarde staan; KIES=bron neemt die van de bron, KIES=<sleutel>:<eigenschap> alleen daar.", "Where the source now says something else than you, your value stays; CHOOSE=source takes the source's, CHOOSE=<key>:<property> only there.").into());
        }
        if conflicts().any(|c| !c.needed) {
            lines.push(tr("LOSLATEN=ja laat correcties los die de bron nu zelf ook zegt.", "LET_GO=yes lets go of corrections the source now says itself.").into());
        }
        lines.push(tr("Er is nog niets veranderd in de tekening. Overnemen: GIS_UPDATE OVERNEMEN=alle, of nieuw, veranderd, weg, gemeten, soort:…, eigenschap:…, vorm, of de sleutel van één object.", "Nothing in the drawing has changed yet. Take over: GIS_UPDATE TAKE=all, or new, changed, gone, measured, kind:…, property:…, shape, or the key of one object.").into());
    }
    let json = json!({
        "new": new,
        "changed": changed,
        "gone": gone,
        "renewed": renewed,
        "own": own,
        "forms": groups.iter().map(|g| json!({
            "form": g.form.key(),
            "layer": g.layer,
            "areas": g.areas,
            "complete": g.complete,
            "delivered": g.things.len(),
            "items": g.items.iter().map(|it| item_json(here, it)).collect::<Vec<_>>(),
        })).collect::<Vec<_>>(),
        "notes": warnings.iter().chain(notes).collect::<Vec<_>>(),
        "ms": ms,
    });
    (json, lines.join("\n"))
}

fn nothing_updated() -> &'static str {
    tr("Er is niets bijgewerkt.", "Nothing was updated.")
}

fn words_of(text: &str) -> impl Iterator<Item = &str> {
    text.split([';', ',']).map(str::trim).filter(|w| !w.is_empty())
}

struct Shown<'a> {
    look: &'a Look,
    form: Option<String>,
}

impl Shown<'_> {
    fn of<'a>(look: &'a Look, a: &Args) -> Result<Shown<'a>, String> {
        let now = Asked::of(a)?;
        let same_words = now.form.is_some() && now.form == look.asked.form;
        let form = now.form.filter(|_| !same_words);
        let looked_at = form.as_deref().is_none_or(|form| look.groups.iter().any(|g| g.is_called(form)));
        let otherwise = now.area.is_some() && now.area != look.asked.area
            || a.str(TO_THE_SITE).is_some() && now.to_the_site != look.asked.to_the_site
            || a.str("REFERENCE").or(a.str("PEIL")).is_some() && now.new_reference != look.asked.new_reference;
        if !looked_at || otherwise {
            let again = crate::civiel::api::spelled(&a.only(&["FORM", "AREA", TO_THE_SITE, "REFERENCE", "PEIL"]));
            let why = match form {
                Some(form) if !looked_at => format!("{form} · {}", tr("deze bron zat niet in wat je het laatst bekeek.", "this source was not in what you last looked at.")),
                _ => tr("Zo heb je het laatst niet gekeken.", "That is not how you last looked.").to_owned(),
            };
            return Err(format!("{why} {} GIS_UPDATE {again}. {}", tr("Kijk eerst:", "Look first:"), nothing_updated()));
        }
        Ok(Shown { look, form })
    }

    fn one(&self, name: &str) -> Result<&Item, String> {
        let items = || self.look.groups.iter().filter(|g| self.form.as_deref().is_none_or(|form| g.is_called(form))).flat_map(|g| &g.items);
        if let Some(it) = items().find(|it| it.key == name) {
            return Ok(it);
        }
        let called: Vec<&Item> = items().filter(|it| it.source.as_deref() == Some(name)).collect();
        match called.as_slice() {
            [it] => Ok(it),
            [] => Err(format!("{name} · {} {}", tr("staat niet in wat je het laatst bekeek; OVERNEMEN= neemt alle, nieuw, veranderd, weg, gemeten, vorm, soort:…, eigenschap:… of de sleutel van een object zoals GIS_UPDATE die geeft.", "is not in what you last looked at; TAKE= takes all, new, changed, gone, measured, shape, kind:…, property:… or the key of an object as GIS_UPDATE gives it."), nothing_updated())),
            several => Err(format!("{name} · {}: {}. {}", tr("zo heten er meer; noem de sleutel", "more than one is called this; give the key"), several.iter().take(5).map(|it| it.key.as_str()).collect::<Vec<_>>().join(tr(" of ", " or ")), nothing_updated())),
        }
    }
}

struct Wins {
    all: bool,
    picked: HashSet<String>,
}

impl Wins {
    fn parse(text: &str, shown: &Shown) -> Result<Wins, String> {
        let mut wins = Wins { all: false, picked: HashSet::new() };
        for word in words_of(text) {
            if matches!(word.to_lowercase().as_str(), "source" | "bron") {
                wins.all = true;
                continue;
            }
            let about = word.rsplit_once(':').and_then(|(name, property)| Some((shown.one(name).ok()?, property)));
            wins.picked.insert(match about {
                Some((it, property)) if it.conflicts.iter().any(|c| c.property == property) => format!("{}:{property}", it.key),
                Some((_, property)) => return Err(format!("{word} · {} {property}. {}", tr("de bron zegt hier niets anders dan jij over", "the source says nothing else than you here about"), nothing_updated())),
                None => shown.one(word)?.key.clone(),
            });
        }
        Ok(wins)
    }

    fn wins(&self, key: &str, property: &str) -> bool {
        self.all || self.picked.contains(key) || self.picked.contains(&format!("{key}:{property}"))
    }
}

#[derive(Default)]
struct Choice {
    form: Option<String>,
    all: bool,
    whats: HashSet<&'static str>,
    kinds: HashSet<String>,
    properties: HashSet<String>,
    shape: bool,
    keys: HashSet<String>,
}

impl Choice {
    fn parse(text: &str, shown: &Shown) -> Result<Choice, String> {
        let mut c = Choice { form: shown.form.clone(), ..Choice::default() };
        for word in words_of(text) {
            let lower = word.to_lowercase();
            match lower.as_str() {
                "all" | "alle" | "alles" => c.all = true,
                "new" | "nieuw" => {
                    c.whats.insert("new");
                }
                "changed" | "veranderd" => {
                    c.whats.insert("changed");
                }
                "gone" | "weg" => {
                    c.whats.insert("gone");
                }
                "measured" | "gemeten" => {
                    c.whats.insert("measured");
                }
                "shape" | "vorm" => c.shape = true,
                _ => match lower.split_once(':') {
                    Some(("kind" | "soort", k)) => {
                        c.kinds.insert(k.to_string());
                    }
                    Some(("property" | "eigenschap", p)) => {
                        c.properties.insert(p.to_string());
                    }
                    _ => {
                        c.keys.insert(shown.one(word)?.key.clone());
                    }
                },
            }
        }
        Ok(c)
    }

    fn aspects_only(&self) -> bool {
        !self.properties.is_empty() || self.shape
    }

    fn takes(&self, kinds: &Kinds, g: &Group, it: &Item) -> bool {
        if self.form.as_deref().is_some_and(|form| !g.is_called(form)) {
            return false;
        }
        let what = match it.what {
            What::New => "new",
            What::Changed if it.renewed => "measured",
            What::Changed => "changed",
            What::Gone => "gone",
            _ => return false,
        };
        let kind_hit = || {
            let called = |kind: &str| [kind_word(kinds, kind), without_revision(kind).to_owned(), kind.to_owned()].map(|name| name.to_lowercase());
            [&it.kind_before, &it.kind].into_iter().flat_map(|kind| called(kind)).any(|name| self.kinds.contains(&name))
        };
        self.all
            || self.whats.contains(what)
            || kind_hit()
            || self.keys.contains(&it.key)
            || (self.aspects_only() && it.what == What::Changed)
    }

    fn property(&self, kind: Option<&Kind>, p: &str) -> bool {
        !self.aspects_only() || self.properties.iter().any(|w| *w == p || kind.is_some_and(|k| k.property_name(p, language()).to_lowercase() == *w))
    }
}

struct Write {
    id: Uuid,
    base_rev: u32,
    record: Option<Record>,
    updates: Vec<EntityType>,
    adds: Vec<EntityType>,
    removes: Vec<Handle>,
    layers: Vec<LayerSpec>,
    patch: Vec<Patch>,
    row: Option<(usize, usize)>,
}

impl Write {
    fn into_change(self) -> change::Write {
        change::Write { id: self.id, base_rev: self.base_rev, record: self.record, entities: self.updates, adds: self.adds, removes: self.removes, layers: self.layers, patch: self.patch, views: 0 }
    }
}

fn placed_of(shape: &Shape, site: &Site, unit: f64) -> Placed {
    let d = |p: &[f64; 2]| site.to_drawing(*p, unit);
    match shape {
        Shape::Point(p) => Placed::Point { at: d(p), radius: 0.0 },
        Shape::Lines(lines) => Placed::Lines(lines.iter().map(|l| l.iter().map(d).collect()).collect()),
        Shape::Areas(polygons) => Placed::Areas(polygons.iter().map(|rings| rings.iter().map(|r| r.iter().map(d).collect()).collect()).collect()),
    }
}

fn build(kind: &Kind, id: Uuid, r: &mut Record, g: &Group, j: usize, looks: &Looks, borders: &Borders) -> Result<place::Built, String> {
    let placed = placed_of(&g.shapes[j], borders.site, borders.unit);
    let border = if kind.cut_at_area { borders.around(g.bounds_of(id, j), &placed)? } else { None };
    let (geometry, placed, _) = place::fitted(placed, border.as_deref(), kind)?;
    place::build(kind, id, r, geometry, placed, looks, borders.unit)
}

fn model_of(g: &Group, j: usize, borders: &Borders) -> Result<Option<Body>, String> {
    let to = |x: f64, y: f64| Ok(borders.site.to_drawing([x, y], borders.unit));
    g.things[j].body.as_ref().map(|b| b.placed(&to, borders.unit)).transpose()
}

enum Model {
    AsItStands,
    Supplied(Option<Body>),
}

fn same_variant(a: &EntityType, b: &EntityType) -> bool {
    std::mem::discriminant(a) == std::mem::discriminant(b)
}

#[allow(clippy::too_many_arguments)]
fn redrawn_views(here: &Here, t: &Thing, kind: &Kind, looks: &Looks, r: &Record, placed: &Placed, model: &Model, view: Uuid) -> (Vec<EntityType>, Vec<EntityType>, Vec<Handle>, Vec<LayerSpec>) {
    if here.frozen.contains(&view) {
        return (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    }
    let mut shown: Vec<EntityType> = t.views.iter().filter_map(|h| here.entity(h)).filter(|v| crate::identity::view_record_of(v) == Some(view) && crate::identity::view_of(v).is_some_and(|(_, tag)| plan::followed(&tag))).cloned().collect();
    let value = |n: &str| r.value(kind, n);
    let (renewed, model) = match model {
        Model::AsItStands => (false, None),
        Model::Supplied(model) => (!model.as_ref().is_some_and(|m| m.stands_as(&shown)), model.as_ref()),
    };
    let nothing_shown = shown.is_empty();
    let mut replaced: Vec<EntityType> = shown.extract_if(.., |v| renewed && body::is_body(v)).collect();
    let worn = replaced.first().filter(|first| replaced.iter().all(|v| v.common().color == first.common().color)).cloned();
    let followed = plan::follow_placed(kind, looks, t.id, place::status_of(r), &value, Some(placed), &shown, &|_| false);
    let (mut updates, mut adds, mut layers) = (followed.update, followed.add, followed.layers);
    let is_text = |e: &EntityType| matches!(e, EntityType::Text(_));
    let labelled = shown.iter().any(is_text);
    for d in plan::views(kind, looks, t.id, view, place::status_of(r), placed, model, &value) {
        if renewed && body::is_body(&d.entity) {
            layers.push(d.layer);
            match replaced.iter().position(|v| body::role_of(v) == body::role_of(&d.entity)) {
                Some(at) => updates.push(plan::dressed(&d.entity, &replaced.remove(at))),
                None => {
                    let mut entity = d.entity;
                    if let Some(worn) = &worn {
                        entity.common_mut().color = worn.common().color;
                    }
                    adds.push(entity);
                }
            }
        } else if nothing_shown || is_text(&d.entity) && !labelled {
            layers.push(d.layer);
            adds.push(d.entity);
        }
    }
    (updates, adds, followed.remove.into_iter().chain(replaced.iter().map(|v| v.common().handle)).collect(), layers)
}

fn labels_apart<'a>(here: &Here, looks: &Looks, writes: impl Iterator<Item = &'a mut Write>) -> Vec<EntityType> {
    let read = |handles: &[Handle]| handles.iter().filter_map(|h| here.doc.get_entity(*h).cloned()).collect();
    spots::apart_in_writes(looks, &here.doc, &here.frozen, writes.map(|w| (&mut w.updates, &mut w.adds, w.removes.as_slice())), spots::standing_in(&here.doc), read)
}

fn origin_of(g: &Group, j: usize, delivery: Uuid, row: usize) -> Origin {
    let t = &g.things[j];
    Origin {
        form: g.form.key(),
        layer: g.layer.clone(),
        delivery,
        row: row as u32,
        content: place::content(&g.form, &g.layer, &g.features[t.row]),
        source: t.identifier.clone().or_else(|| meaning::id(&g.features[t.row]["id"])),
        version: t.version.clone(),
        quality: t.quality.clone(),
        more: place::origin_details(&g.form, &g.layer, &g.features[t.row], t),
    }
}

#[derive(Clone, Default)]
struct Rows {
    deliveries: Vec<NewDelivery>,
}

#[derive(Clone)]
struct NewDelivery {
    group: usize,
    bounds: Vec<Area>,
    id: Uuid,
    taken: Vec<usize>,
}

impl Rows {
    fn row(&mut self, group: usize, j: usize, bounds: &[Area]) -> (Uuid, usize) {
        let at = match self.deliveries.iter().position(|d| d.group == group && d.bounds == bounds) {
            Some(at) => at,
            None => {
                self.deliveries.push(NewDelivery { group, bounds: bounds.to_vec(), id: Uuid::new_v4(), taken: Vec::new() });
                self.deliveries.len() - 1
            }
        };
        let d = &mut self.deliveries[at];
        match d.taken.iter().position(|x| *x == j) {
            Some(row) => (d.id, row),
            None => {
                d.taken.push(j);
                (d.id, d.taken.len() - 1)
            }
        }
    }

    fn deliveries(&self) -> Vec<Uuid> {
        self.deliveries.iter().map(|d| d.id).collect()
    }
}

fn measured_from_body<'a>(meaning: &'a Meaning, property: &str) -> Option<&'a PropertySource> {
    meaning.properties.get(property).filter(|source| source.from.as_deref().is_some_and(|field| city::MEASURED.contains(&field)))
}

#[allow(clippy::too_many_arguments)]
fn changed(here: &Here, g: &Group, gi: usize, it: &Item, choice: &Choice, wins: &Wins, let_go: bool, looks: &Looks, borders: &Borders, view: Uuid, rows: &mut Rows) -> Result<Option<Write>, String> {
    let id = it.thing.ok_or("thing")?;
    let t = here.things.iter().find(|t| t.id == id).ok_or_else(|| format!("{id} · {}", tr("staat niet meer in de tekening", "is no longer in the drawing")))?;
    let before = t.record.as_ref().ok_or("record")?;
    let mut r = before.clone();
    let named = here.kinds.get(&it.kind);
    let j = it.new.ok_or("new")?;
    let base_rev = r.rev;
    let source_wins = |property: &str| wins.wins(&it.key, property);
    let mut patch = Vec::new();
    let whole = !choice.aspects_only();
    let measured = |p: &str| g.form.meaning(&g.layer).and_then(|m| measured_from_body(m, p)).is_some();
    let body_too = whole || it.difference.model && (choice.shape || it.difference.properties.iter().any(|(p, ..)| measured(p) && choice.property(named, p)));
    for (p, old, new) in &it.difference.properties {
        if !choice.property(named, p) && !(body_too && measured(p)) {
            continue;
        }
        let was = match new {
            Some(v) => r.set(p, Layer::Supplied, v.clone()),
            None => unset(&mut r, p, Layer::Supplied),
        };
        patch.push(Patch { property: p.clone(), layer: Layer::Supplied, old: was.or_else(|| old.clone()), new: new.clone() });
    }
    if let Some((_, now)) = it.difference.status.filter(|_| !choice.aspects_only()) {
        let old = supply_status(&mut r, now);
        patch.push(Patch { property: change::STATUS.into(), layer: Layer::Supplied, old: old.map(status_value), new: Some(status_value(now)) });
    }
    for (role, old, new) in it.difference.relations.iter().filter(|_| !choice.aspects_only()) {
        let was = r.supply_relation(role, new.clone());
        patch.push(Patch { property: format!("{}{role}", change::RELATION), layer: Layer::Supplied, old: was.or_else(|| old.clone()).map(Value::Text), new: new.clone().map(Value::Text) });
    }
    for c in &it.conflicts {
        let drop = (source_wins(&c.property) && c.needed) || (let_go && !c.needed);
        if !drop || (c.property != change::SHAPE && !choice.property(named, &c.property)) {
            continue;
        }
        if c.property == change::STATUS {
            let at = r.status.iter().position(|(l, _)| *l == c.layer);
            if let Some(at) = at {
                let (_, s) = r.status.remove(at);
                patch.push(Patch { property: change::STATUS.into(), layer: c.layer, old: Some(status_value(s)), new: None });
            }
        } else if c.property != change::SHAPE {
            let old = unset(&mut r, &c.property, c.layer);
            patch.push(Patch { property: c.property.clone(), layer: c.layer, old, new: None });
        }
    }
    let (moved, stuck) = if whole || !it.becomes_another_kind() { here.in_the_kind(&r, &it.kind, &g.things[j].properties) } else { (r.clone(), Vec::new()) };
    let keeps_its_kind = !stuck.is_empty() || !whole && it.becomes_another_kind();
    for (name, values) in &moved.properties {
        let given = |layer: &Layer| r.properties.get(name).and_then(|before| before.iter().find(|(l, _)| l == layer)).map(|(_, value)| value.clone());
        patch.extend(values.iter().filter(|(layer, value)| given(layer).as_ref() != Some(value)).map(|(layer, value)| Patch { property: name.clone(), layer: *layer, old: given(layer), new: Some(value.clone()) }));
    }
    r = moved;
    if let Some((own, new)) = here.kinds.get(&r.kind).zip(named).filter(|_| keeps_its_kind) {
        let not_in_its_kind = |p: &&Patch| p.layer == Layer::Supplied && p.property != change::STATUS && !p.property.starts_with(change::RELATION) && !(same_meaning(own, new, &p.property) && p.new.as_ref().is_none_or(|value| own.holds(&p.property, value)));
        for undone in patch.iter().filter(not_in_its_kind) {
            match &undone.old {
                Some(value) => r.set(&undone.property, Layer::Supplied, value.clone()),
                None => unset(&mut r, &undone.property, Layer::Supplied),
            };
        }
        patch.retain(|p| !not_in_its_kind(&p));
    }
    let kind = here.kinds.get(&r.kind).cloned().ok_or_else(|| format!("{} · {}", r.kind, tr("de soort staat niet in de tekening", "the kind is not in the drawing")))?;
    let shape_taken = it.difference.moved.is_some() && (!choice.aspects_only() || choice.shape);
    let shape_mine = shape_is_mine(t, &r);
    let reshape = shape_taken && (shape_mine.is_none() || (source_wins(change::SHAPE) && shape_mine == Some(Layer::Corrected)));
    if let Some(old) = reshape.then(|| unset(&mut r, change::SHAPE, Layer::Corrected)).flatten() {
        patch.push(Patch { property: change::SHAPE.into(), layer: Layer::Corrected, old: Some(old), new: None });
    }
    if patch.is_empty() && keeps_its_kind && !reshape && !it.difference.model && it.difference.columns.is_empty() && it.difference.quality.is_none() {
        return Ok(None);
    }
    let take_model = choice.shape && it.difference.model && !it.body_erased;
    let take_row = reshape || ((whole || take_model) && !it.shape_stays);
    if take_row {
        let (delivery, row) = rows.row(gi, j, g.bounds_of(id, j));
        let mut origin = origin_of(g, j, delivery, row);
        if !whole {
            origin.more = r.origin.take().map(|o| o.more).unwrap_or_default();
        }
        r.origin = Some(origin);
    } else if whole && !it.difference.columns.is_empty() {
        if let Some(origin) = &mut r.origin {
            origin.more = place::origin_details(&g.form, &g.layer, &g.features[g.things[j].row], &g.things[j]);
        }
    }
    let followed = if whole { Vec::new() } else { columns_behind_the_taken(g, j, it, &r, |property| choice.property(named, property)) };
    for (column, value) in &followed {
        r.replace_source_column(column, value.as_ref());
    }
    r.leave_out_columns_added_to(before, place::chosen_columns(&g.form, &g.layer), id, &kind)?;
    if reshape || take_model {
        patch.push(Patch { property: change::SHAPE.into(), layer: Layer::Supplied, old: None, new: Some(Value::Text("source".into())) });
    }
    if patch.is_empty() && !whole && followed.is_empty() {
        return Ok(None);
    }
    r.rev += 1;
    let drawn: Vec<(u32, Option<Ring>, EntityType)> = t.parts.iter().filter_map(|p| here.entity(&p.handle).map(|e| (p.part, p.ring, e.clone()))).collect();
    let (mut updates, mut adds, mut removes, mut layers) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    let dressed_as = here.kinds.get(&it.kind_before).unwrap_or(&kind);
    let becomes_another = another_kind(&it.kind_before, &r.kind) || dressed_as.has_a_symbol() != kind.has_a_symbol();
    let fits = |built: &place::Built| built.shapes.len() == drawn.len() && built.shapes.iter().zip(&drawn).all(|(a, b)| a.0 == b.0 && a.1 == b.1 && same_variant(&a.2, &b.2));
    let fingerprint_before = r.fp;
    let built = if reshape {
        Some(build(&kind, id, &mut r, g, j, looks, borders)?)
    } else if let Some(standing) = plan::placed_of(&drawn).filter(|_| becomes_another) {
        let (geometry, placed, _) = place::fitted(standing, None, &kind)?;
        let built = place::build(&kind, id, &mut r, geometry, placed, looks, here.unit_factor)?;
        if edited_unanswered(t) {
            r.fp = fingerprint_before;
        }
        Some(built).filter(|built| !fits(built) || matches!(built.placed, Placed::Point { .. }))
    } else {
        None
    };
    let placed = if let Some(mut built) = built {
        layers.push(built.layer.clone());
        let look = place::shape_look(&kind, &r, looks);
        if fits(&built) {
            for ((_, _, mut e), (_, _, old)) in built.shapes.into_iter().zip(drawn.iter()) {
                let fresh = e.common().extended_data.clone();
                *e.common_mut() = old.common().clone();
                place::wear_again(&mut e, dressed_as, t.record.as_ref(), &look, looks);
                for record in fresh.records().iter().filter(|r| !record::is_store(&r.application_name)) {
                    e.common_mut().extended_data.upsert_record(record.clone());
                }
                updates.push(e);
            }
        } else {
            if let Some(own) = drawn.iter().find_map(|(_, _, e)| place::layer_of_the_user(dressed_as, t.record.as_ref(), looks, e)) {
                built.shapes.iter_mut().for_each(|(_, _, e)| e.common_mut().layer.clone_from(&own));
            }
            removes.extend(drawn.iter().map(|(_, _, e)| e.common().handle));
            adds.extend(built.shapes.into_iter().map(|(_, _, e)| e));
        }
        built.placed
    } else {
        let mut shapes: Vec<(u32, Option<Ring>, EntityType)> = drawn.clone();
        if let (Some(bind), [(_, _, EntityType::Circle(c))]) = (&kind.bind, shapes.as_mut_slice()) {
            c.radius = match r.value(&kind, &bind.radius.half_of) {
                Value::Number(n) if n > 0.0 => n / 2.0,
                _ => bind.radius.placeholder,
            } * here.unit_factor;
        }
        let look = place::shape_look(&kind, &r, looks);
        for (_, _, e) in &mut shapes {
            if place::wear_again(e, dressed_as, t.record.as_ref(), &look, looks) {
                layers.push(look.layer.clone());
            }
        }
        if !edited_unanswered(t) {
            r.fp = shape::fingerprint(shapes.iter().map(|(_, _, e)| e));
        }
        let node = r.node(id, &kind)?;
        let placed = plan::placed_of(&shapes);
        for (_, _, mut e) in shapes {
            node.onto(&mut e)?;
            updates.push(e);
        }
        placed.ok_or("placed")?
    };
    let node = r.node(id, &kind)?;
    for e in updates.iter_mut().chain(adds.iter_mut()) {
        node.onto(e)?;
    }
    let stands_apart = !reshape && (shape_mine.is_some() || it.shape_stays || it.difference.moved.is_some());
    let model = match body_too {
        false => Model::AsItStands,
        true if !reshape && (it.body_erased || stands_apart && !it.difference.model) => Model::AsItStands,
        true => {
            let new = model_of(g, j, borders)?;
            let supplied: Vec<Placed> = std::iter::once(&g.shapes[j]).chain(&it.stood).map(|shape| placed_of(shape, borders.site, borders.unit)).collect();
            Model::Supplied(if stands_apart { new.and_then(|body| body.gone_along(&supplied, &placed)) } else { new })
        }
    };
    let (vu, va, vr, vl) = redrawn_views(here, t, &kind, looks, &r, &placed, &model, view);
    updates.extend(vu);
    adds.extend(va);
    removes.extend(vr);
    layers.extend(vl);
    let row = take_row.then_some((gi, j));
    for taken in patch.iter_mut().filter(|p| p.layer == Layer::Supplied && p.old.is_some() && it.taken_out.contains_key(&p.property)) {
        taken.old = Some(Value::Unknown(record::Reason::Placeholder));
    }
    Ok(Some(Write { id, base_rev, record: Some(r), updates, adds, removes, layers, patch, row }))
}

fn columns_behind_the_taken(g: &Group, j: usize, it: &Item, r: &Record, chosen: impl Fn(&str) -> bool) -> Vec<(String, Option<Json>)> {
    let Some(meaning) = g.form.meaning(&g.layer) else { return Vec::new() };
    let (_, stands) = supplied(r);
    let as_told = |property: &str| it.difference.properties.iter().find(|(name, ..)| name == property).is_none_or(|(_, _, new)| stands.get(property) == new.as_ref());
    let now = place::source_columns(&g.form, &g.layer, &g.features[g.things[j].row], &g.things[j]);
    let follows = |column: &String| {
        let readers: Vec<&String> = meaning.properties.iter().filter(|(_, source)| source.from.as_ref() == Some(column)).map(|(property, _)| property).collect();
        !meaning.keep.iter().flatten().any(|kept| kept == column) && readers.iter().any(|property| chosen(property)) && readers.iter().all(|property| as_told(property))
    };
    it.difference.columns.iter().map(|(column, ..)| column).filter(|column| follows(column)).map(|column| (column.clone(), now.get(column).cloned())).collect()
}

fn unset(r: &mut Record, property: &str, layer: Layer) -> Option<Value> {
    let values = r.properties.get_mut(property)?;
    let at = values.iter().position(|(l, _)| *l == layer)?;
    let (_, old) = values.remove(at);
    if values.is_empty() {
        r.properties.remove(property);
    }
    Some(old)
}

fn placed_new(here: &Here, g: &Group, j: usize, id: Uuid, origin: Origin, looks: &Looks, borders: &Borders, view: (Uuid, bool)) -> Result<Write, String> {
    let t = &g.things[j];
    let kind = here.kinds.get(&t.kind).cloned().ok_or_else(|| format!("{} · {}", t.kind, tr("de soort staat niet in de tekening", "the kind is not in the drawing")))?;
    let mut r = place::record_of(&kind, t, origin);
    r.leave_out_columns_that_do_not_fit(place::chosen_columns(&g.form, &g.layer), id, &kind)?;
    let built = build(&kind, id, &mut r, g, j, looks, borders)?;
    let mut layers = vec![built.layer];
    let mut adds: Vec<EntityType> = built.shapes.into_iter().map(|(_, _, e)| e).collect();
    if !view.1 {
        let model = model_of(g, j, borders)?;
        for d in plan::views(&kind, looks, id, view.0, place::status_of(&r), &built.placed, model.as_ref(), &|n| r.value(&kind, n)) {
            layers.push(d.layer);
            adds.push(d.entity);
        }
    }
    Ok(Write { id, base_rev: 0, record: Some(r), updates: Vec::new(), adds, removes: Vec::new(), layers, patch: vec![Patch { property: change::STATUS.into(), layer: Layer::Supplied, old: None, new: Some(status_value(t.status)) }], row: None })
}

fn removed(here: &Here, it: &Item) -> Result<Write, String> {
    let id = it.thing.ok_or("thing")?;
    let t = here.things.iter().find(|t| t.id == id).ok_or_else(|| format!("{id} · {}", tr("staat niet meer in de tekening", "is no longer in the drawing")))?;
    let r = t.record.as_ref().ok_or("record")?;
    let handles = t.parts.iter().map(|p| &p.handle).chain(t.views.iter().filter(|h| here.entity(h).is_some_and(|v| !crate::identity::view_record_of(v).is_some_and(|w| here.frozen.contains(&w))))).filter_map(|h| u64::from_str_radix(h, 16).ok().map(Handle::from)).collect();
    Ok(Write { id, base_rev: r.rev, record: None, updates: Vec::new(), adds: Vec::new(), removes: handles, layers: Vec::new(), patch: vec![Patch { property: change::STATUS.into(), layer: Layer::Supplied, old: Some(status_value(place::status_of(r))), new: Some(status_value(Status::Removed)) }], row: None })
}

fn size(entries: &[ocs_plugin_api::host::XRecordEntry]) -> usize {
    entries.iter().map(|e| match &e.value {
        ocs_plugin_api::host::XRecordValue::Chunk(c) => c.len(),
        ocs_plugin_api::host::XRecordValue::String(s) => s.len(),
        _ => 8,
    }).sum()
}

fn kb(bytes: usize) -> String {
    format!("{} kB", views::fixed(bytes as f64 / 1000.0, 1, language()))
}

struct Said {
    choice: Choice,
    source_wins: Wins,
    let_go: bool,
    gone_too: bool,
}

impl Said {
    fn of(look: &Look, a: &Args) -> Result<Said, String> {
        let shown = Shown::of(look, a)?;
        Ok(Said {
            choice: Choice::parse(a.str("TAKE").or(a.str("OVERNEMEN")).unwrap_or("all"), &shown)?,
            source_wins: Wins::parse(a.str("CHOOSE").or(a.str("KIES")).unwrap_or_default(), &shown)?,
            let_go: agreed(a, ["LET_GO", "LOSLATEN"], &["yes", "ja", "true", "1"])?,
            gone_too: agreed(a, ["GONE", "WEG"], &["remove", "verwijderen", "yes", "ja"])?,
        })
    }
}

pub fn take(a: &Args) -> Result<(Json, String), String> {
    let target = bridge::target().ok_or(tr("geen tekening actief", "no active drawing"))?;
    let look = LOOKED.take(&target).ok_or_else(|| tr("Kijk eerst wat er in deze tekening veranderd is: GIS_UPDATE.", "First look at what changed in this drawing: GIS_UPDATE.").to_string())?;
    let taken = take_over(&look, a);
    if taken.as_ref().map_or(true, |(json, _)| json["taken"] == 0) {
        LOOKED.keep_again(look);
    }
    taken
}

fn take_over(first: &FirstLook<Option<Look>>, a: &Args) -> Result<(Json, String), String> {
    let started = Instant::now();
    let file_changed = || tr("Het aangewezen bestand is veranderd sinds je keek. Kijk opnieuw met GIS_UPDATE. Er is niets bijgewerkt.", "The file selection changed since you looked. Look again with GIS_UPDATE. Nothing was updated.").to_owned();
    let look = first.shown.as_ref().ok_or_else(file_changed)?;
    let Said { choice, source_wins, let_go, gone_too } = Said::of(look, a)?;
    let mut here = Here::read()?;
    let unchanged = first.still_shows(here.content()?);
    if look.file_bindings != here.file_bindings() || look.groups.iter().any(|g| g.file != own_file::selected(&g.form)) {
        return Err(file_changed());
    }
    let brought_by = |groups: &mut dyn Iterator<Item = &Group>| groups.fold(Kinds::default(), |brought, group| brought.beneath(group.form.kinds.clone()));
    here.kinds = std::mem::take(&mut here.kinds).beneath(brought_by(&mut look.groups.iter()));
    let read_ms = started.elapsed().as_millis() as u64;
    if !unchanged {
        return Err(tr("De tekening is veranderd sinds je keek; kijk opnieuw met GIS_UPDATE. Er is niets bijgewerkt.", "The drawing changed since you looked; look again with GIS_UPDATE. Nothing was updated.").into());
    }
    let site = bridge::site().ok_or_else(|| tr("Stel eerst de projectlocatie in (GIS_SITE).", "Set the project location first (GIS_SITE).").to_string())?;
    let borders = Borders::new(&site, here.unit_factor);
    if Frame::of(&site, here.unit_factor) != look.frame {
        return Err(tr("De projectlocatie, het coördinatenstelsel of de tekeneenheid is veranderd sinds je keek; kijk opnieuw met GIS_UPDATE. Er is niets bijgewerkt.", "The project location, coordinate system or drawing unit changed since you looked; look again with GIS_UPDATE. Nothing was updated.").into());
    }
    let looks = Looks::of_the_drawing(site.region, here.unit_factor);
    let view = place::plan_view()?;
    let mut rows = Rows::default();
    let mut writes = Vec::new();
    let mut asked = 0usize;
    let mut renewed_n = 0usize;
    let mut failed: Vec<String> = Vec::new();
    let mut taken_from: BTreeSet<usize> = BTreeSet::new();
    let mut kept_their_kind = 0usize;
    let mut own_heights: Vec<String> = Vec::new();
    let in_two_references = |g: &&Group| {
        let whole = |it: &Item| choice.takes(&here.kinds, g, it) && it.changes_the_reference().all(|property| choice.property(here.kinds.get(&it.kind), property));
        g.to_another_reference && g.items.iter().any(|it| choice.takes(&here.kinds, g, it)) && !g.items.iter().filter(|it| it.changes_the_reference().next().is_some()).all(whole)
    };
    if let Some(g) = look.groups.iter().find(in_two_references) {
        let says = format!("{} · {}", g.form.id, tr("de hoogtes gaan naar een ander referentievlak, en dat kan alleen voor alle objecten van deze bron tegelijk: OVERNEMEN=alle. Er is niets bijgewerkt.", "the heights move to another reference, which is only possible for all objects of this source at once: TAKE=all. Nothing was updated."));
        return Err(says);
    }
    for (gi, g) in look.groups.iter().enumerate() {
        for it in g.items.iter().filter(|it| choice.takes(&here.kinds, g, it)) {
            let before = rows.clone();
            let written = match it.what {
                What::Changed => changed(&here, g, gi, it, &choice, &source_wins, let_go, &looks, &borders, view.0, &mut rows),
                What::New if !choice.aspects_only() || choice.all => it.new.ok_or_else(|| "new".to_string()).and_then(|j| {
                    let (delivery, row) = rows.row(gi, j, g.bounds_of_new.get(&j).unwrap_or(&g.areas));
                    let mut w = placed_new(&here, g, j, Uuid::new_v4(), origin_of(g, j, delivery, row), &looks, &borders, view)?;
                    w.row = Some((gi, j));
                    Ok(Some(w))
                }),
                What::Gone if it.own && !gone_too => {
                    asked += 1;
                    Ok(None)
                }
                What::Gone if !choice.aspects_only() || choice.all => removed(&here, it).map(Some),
                _ => Ok(None),
            };
            match written {
                Ok(w) => {
                    renewed_n += usize::from(it.renewed && w.is_some());
                    kept_their_kind += usize::from(!choice.aspects_only() && it.conflicts.iter().any(|c| c.other_meaning && !source_wins.wins(&it.key, &c.property)));
                    let kind = here.kinds.get(&it.kind);
                    own_heights.extend(it.conflicts.iter().filter(|c| w.is_some() && !source_wins.wins(&it.key, &c.property)).filter_map(|c| {
                        let (reference, _) = two_references(Some(&c.mine), c.now.as_ref())?;
                        Some(format!("{} · {} {} {reference}", item_name(&here, it), property_word(kind, &c.property), said(kind, &c.property, Some(&c.mine))))
                    }));
                    if w.as_ref().is_some_and(|w| w.record.is_some()) {
                        taken_from.insert(gi);
                    }
                    writes.extend(w);
                }
                Err(e) => {
                    rows = before;
                    failed.push(format!("{}: {e}", item_name(&here, it)));
                }
            }
        }
    }
    let failed_says = (!failed.is_empty()).then(|| format!(" {}: {}: {}{}", tr("Niet overgenomen", "Not taken over"), objects(failed.len()), failed.iter().take(5).cloned().collect::<Vec<_>>().join("; "), if failed.len() > 5 { " …" } else { "" }));
    let heights_say = (!own_heights.is_empty()).then(|| format!(" {}: {}{}.", tr("Een eigen hoogte blijft in zijn eigen referentievlak", "A height of your own stays relative to its own reference"), own_heights.iter().take(5).cloned().collect::<Vec<_>>().join("; "), if own_heights.len() > 5 { " …" } else { "" }));
    let left_out_says = place::columns_left_out(writes.iter().filter_map(|w| w.record.as_ref())).map(|said| format!(" {said}"));
    let kept_says = (kept_their_kind > 0).then(|| format!(" {}: {}. {}", tr("Houdt zijn soort, omdat een waarde van jou niet in de nieuwe past", "Keeps its kind, because a value of yours does not fit the new one"), objects(kept_their_kind), tr("KIES=bron laat die waarde los.", "CHOOSE=source lets go of that value.")));
    if writes.is_empty() {
        let mut says = if asked > 0 {
            format!("{}: {}. {}", tr("Weg bij de bron maar door jou veranderd, en dus blijven staan", "Gone at the source but changed by you, and so kept"), objects(asked), tr("WEG=verwijderen haalt ze toch weg.", "GONE=remove removes them anyway."))
        } else {
            tr("Er is niets overgenomen.", "Nothing was taken over.").into()
        };
        says.push_str(kept_says.as_deref().unwrap_or_default());
        says.push_str(failed_says.as_deref().unwrap_or_default());
        return Ok((json!({"taken": 0, "asked": asked, "failed": failed, "says": says}), says));
    }
    let moved = labels_apart(&here, &looks, writes.iter_mut());
    if let Some(first) = writes.first_mut() {
        first.updates.extend(moved);
    }
    let mut puts: Vec<(Vec<String>, journal::Named)> = Vec::new();
    let mut added_bytes = 0usize;
    let ids: HashMap<(usize, usize), Uuid> = writes.iter().filter_map(|w| w.row.map(|r| (r, w.id))).collect();
    for NewDelivery { group: gi, bounds, id: delivery, taken } in &rows.deliveries {
        let store = originals::path(delivery);
        let g = &look.groups[*gi];
        let header = originals::Header {
            form: g.form.key(),
            address: g.form.url.clone(),
            area: serde_json::to_string(bounds).unwrap_or_default(),
            time: g.at.clone(),
            count: taken.len() as u32,
            licence: g.form.licence_said(),
            attribution: g.form.credit_at(&g.at),
            complete: g.complete,
            fields: Vec::new(),
            crs: g.crs.clone(),
            position: g.position.clone(),
            routes_without_grid: Vec::new(),
            quality: g.form.meaning(&g.layer).and_then(|m| m.quality.as_ref()).map(|q| q.statements()).unwrap_or_default(),
            updated: g.updated.clone().unwrap_or_default(),
            said: originals::Said::of(g.form.meaning(&g.layer)),
            layer: g.layer.clone(),
            file_modified: g.file_modified,
            left_out: g.left_out.clone(),
            project_area: g.for_the_project.iter().find(|(areas, _)| areas == bounds).map(|(_, project)| project.clone()).unwrap_or_default(),
        };
        puts.push((store.clone(), originals::header(&header)));
        let mut objects = Vec::new();
        let last = taken.len() - 1;
        for (n, j) in taken.iter().enumerate() {
            let t = &g.things[*j];
            objects.push((t.identifier.clone(), g.features[t.row].to_string()));
            if objects.len() == originals::ROWS || n == last {
                let named = originals::row(originals::row_of(n as u32), &objects)?;
                added_bytes += size(&named.1);
                puts.push((store.clone(), named));
                objects.clear();
            }
        }
        let things = originals::things(taken.iter().map(|j| ids.get(&(*gi, *j)).copied().unwrap_or_default()));
        added_bytes += size(&things.1);
        puts.push((store, things));
    }
    let new_forms: BTreeMap<String, &Form> = rows.deliveries.iter().map(|d| &look.groups[d.group].form).map(|form| (form.key(), form)).filter(|(key, _)| here.form(key).is_none()).collect();
    let form_records = new_forms.values().map(|form| copies::form(form)).collect::<Result<Vec<_>, _>>()?;
    let reader_needed = copies::reader_needed(&form_records);
    puts.extend(form_records.into_iter().map(|named| (path(copies::FORM_PATH), named)));
    for form in taken_from.iter().map(|at| &look.groups[*at].form) {
        if let Some((at, name, entries)) = copies::remember_own_file(form, here.form(&form.key()))? {
            puts.push((at, (name, entries)));
        }
    }
    let brought = brought_by(&mut taken_from.iter().map(|at| &look.groups[*at]));
    let mut referenced: HashSet<Uuid> = HashSet::new();
    let touched: HashMap<Uuid, &Write> = writes.iter().map(|w| (w.id, w)).collect();
    for t in &here.things {
        match touched.get(&t.id) {
            Some(w) => {
                if let Some(o) = w.record.as_ref().and_then(|r| r.origin.as_ref()) {
                    referenced.insert(o.delivery);
                }
            }
            None => {
                if let Some(o) = t.record.as_ref().and_then(|r| r.origin.as_ref()) {
                    referenced.insert(o.delivery);
                } else if erased(t) {
                    if let Some((d, _)) = here.rows_of.get(&t.id) {
                        referenced.insert(*d);
                    }
                }
            }
        }
    }
    referenced.extend(rows.deliveries());
    let present = super::present::delivery_list()?;
    let released: Vec<Uuid> = present.iter().filter(|d| !referenced.contains(d)).copied().collect();
    let mut released_bytes = 0usize;
    let mut deletes: Vec<(Vec<String>, Vec<String>)> = Vec::new();
    for d in &released {
        let records = bridge::xrecords_list(&originals::path(d))?;
        released_bytes += records.iter().map(|(_, e)| size(e)).sum::<usize>();
        deletes.push((originals::path(d), records.into_iter().map(|(n, _)| n).collect()));
    }
    let mut list: Vec<String> = present.iter().filter(|d| !released.contains(d)).map(Uuid::to_string).collect();
    list.extend(rows.deliveries().iter().map(Uuid::to_string));
    puts.push((path(place::DELIVERY_PATH), ("LIST".into(), list.into_iter().map(|d| ocs_plugin_api::host::XRecordEntry::string(1, d)).collect())));
    let n = writes.len();
    let counts = |p: &dyn Fn(&Write) -> bool| writes.iter().filter(|w| p(w)).count();
    let (new_n, gone_n) = (counts(&|w| w.base_rev == 0), counts(&|w| w.record.is_none()));
    let changed_n = n - new_n - gone_n - renewed_n;
    let label = tr("Open Infra: bijwerken uit de bron", "Open Infra: update from the source");
    let built_ms = started.elapsed().as_millis() as u64;
    let writes: Vec<change::Write> = writes.into_iter().map(Write::into_change).collect();
    let (seq, followed) = change::commit_with(label, Cause::Update(rows.deliveries().first().copied()), writes, brought, reader_needed, || {
        let mut by_path: BTreeMap<Vec<String>, Vec<journal::Named>> = BTreeMap::new();
        for (p, named) in puts {
            by_path.entry(p).or_default().push(named);
        }
        for (p, named) in by_path {
            bridge::xrecords_write(&p, named)?;
        }
        for (p, names) in &deletes {
            bridge::xrecords_delete(p, names)?;
        }
        Ok(())
    })?;
    let mut says = format!("{}: {new_n} {}, {changed_n} {}, {gone_n} {} ({} {seq}).", tr("Bijgewerkt uit de bron", "Updated from the source"), tr("nieuw", "new"), tr("veranderd", "changed"), tr("weg", "gone"), tr("wijziging", "change"));
    if renewed_n > 0 {
        says.push_str(&format!(" {} {}.", tr("Nieuwe meetwaarden bij", "New measured values at"), objects(renewed_n)));
    }
    if asked > 0 {
        says.push_str(&format!(" {}: {} ({}).", tr("Weg bij de bron maar door jou veranderd, en dus blijven staan", "Gone at the source but changed by you, and so kept"), objects(asked), tr("WEG=verwijderen haalt ze toch weg", "GONE=remove removes them anyway")));
    }
    says.push_str(&format!(" {} {}", tr("De tekening groeit met", "The drawing grows by"), kb(added_bytes)));
    if released_bytes > 0 {
        says.push_str(&format!(" {} {} {}", tr("en krimpt met", "and shrinks by"), kb(released_bytes), tr("doordat een oude levering niet meer nodig is.", "because an old delivery is no longer needed.")));
    } else {
        says.push('.');
    }
    says.push_str(heights_say.as_deref().unwrap_or_default());
    says.push_str(left_out_says.as_deref().unwrap_or_default());
    says.push_str(kept_says.as_deref().unwrap_or_default());
    says.push_str(failed_says.as_deref().unwrap_or_default());
    Ok(followed.tell(json!({"failed": failed, "taken": n, "new": new_n, "changed": changed_n, "gone": gone_n, "renewed": renewed_n, "asked": asked, "change": seq, "deliveries": rows.deliveries(), "released": released, "added_bytes": added_bytes, "released_bytes": released_bytes, "ms": started.elapsed().as_millis() as u64, "timings": {"read_ms": read_ms, "build_ms": built_ms - read_ms, "write_ms": started.elapsed().as_millis() as u64 - built_ms}, "says": says}), says))
}

pub fn redraw(ids: &HashSet<Uuid>) -> Result<(Json, String), String> {
    Placement::for_command(|| drawn_again(ids))
}

fn nothing_to_draw_again(without: usize, unclear: Vec<String>, without_grid: usize, says: String) -> (Json, String) {
    (json!({"redrawn": 0, "without": without, "unclear": unclear, "without_grid": without_grid, "says": says}), says)
}

fn drawn_again(ids: &HashSet<Uuid>) -> Result<(Json, String), String> {
    let here = Here::read()?;
    let gone: Vec<&Thing> = here.things.iter().filter(|t| erased(t) && (ids.is_empty() || ids.contains(&t.id))).collect();
    if gone.is_empty() {
        return Ok(nothing_to_draw_again(0, Vec::new(), 0, tr("Geen gewiste objecten om opnieuw te tekenen.", "No erased objects to draw again.").to_string()));
    }
    let site = bridge::site().ok_or_else(|| tr("Stel eerst de projectlocatie in (GIS_SITE).", "Set the project location first (GIS_SITE).").to_string())?;
    let looks = Looks::of_the_drawing(site.region, here.unit_factor);
    let view = place::plan_view()?;
    let mut writes = Vec::new();
    let mut without = 0usize;
    let mut unclear: Vec<String> = Vec::new();
    let mut beside_neighbours = 0usize;
    let mut shortfalls: BTreeSet<String> = BTreeSet::new();
    for t in gone {
        let Some((delivery, row)) = here.rows_of.get(&t.id).copied() else {
            without += 1;
            continue;
        };
        let Some(header) = here.headers.get(&delivery) else {
            without += 1;
            continue;
        };
        let form = here.form(&header.form).ok_or_else(|| format!("{} · {}", header.form, tr("het formulier staat niet in de tekening", "the form is not in the drawing")))?;
        let entries = bridge::xrecords_read(&originals::path(&delivery), &[&originals::row_name(originals::row_of(row))])?.into_iter().next().map(|(_, e)| e).unwrap_or_default();
        let Some((source, feature)) = originals::read_row(&entries)?.into_iter().nth(row as usize % originals::ROWS) else {
            without += 1;
            continue;
        };
        let mut feature: Json = serde_json::from_str(&feature).map_err(|e| e.to_string())?;
        people::number_without_address(&mut feature);
        let read = |layer: &str| meaning::one_as_it_was_delivered(form, layer, &form.kinds, &feature, &header.left_out);
        let recorded = Some(header.layer.clone()).filter(|l| !l.is_empty()).or_else(|| here.things.iter().filter_map(|o| o.record.as_ref()?.origin.as_ref()).find(|o| o.delivery == delivery).map(|o| o.layer.clone()));
        let read_as = match recorded {
            Some(layer) => read(&layer)?.map(|thing| (layer, thing)),
            None => {
                let mut fitting = Vec::new();
                for layer in form.layers.iter().map(|l| &l.name).filter(|l| form.meaning(l).is_some()) {
                    if let Some(thing) = read(layer)?.filter(|thing| without_revision(&thing.kind) == without_revision(&t.kind)) {
                        fitting.push((layer.clone(), thing));
                    }
                }
                if fitting.len() > 1 {
                    let layers: Vec<&str> = fitting.iter().map(|(l, _)| l.as_str()).collect();
                    unclear.push(format!("{} ({} {})", source.map_or_else(|| t.id.to_string(), people::without_address), tr("lagen", "layers"), layers.join(", ")));
                    continue;
                }
                fitting.pop()
            }
        };
        let Some((layer, mut thing)) = read_as else {
            without += 1;
            continue;
        };
        let crs = if header.crs.is_empty() { site.crs.clone() } else { header.crs.clone() };
        let placement = Placement::start();
        let transform = form.placing(&layer, &placement, crs.as_str().into(), &site.crs)?;
        let shape = compare::shape_of(&thing, &|x, y| transform.apply([x, y]))?;
        thing.body = thing.body.take().map(|b| b.placed(&|x, y| transform.apply([x, y]), 1.0)).transpose()?;
        let as_its_neighbours = || placement.routes().iter().all(|route| header.routes_without_grid.contains(route));
        if let Some(shortfall) = placement.shortfall(&site.crs).filter(|_| !as_its_neighbours()) {
            beside_neighbours += 1;
            shortfalls.insert(format!("{}: {shortfall}", header.form));
            continue;
        }
        let feature = form.only_what_is_read(&layer, feature);
        let g = Group { form: form.clone(), file: None, file_modified: header.file_modified, layer, crs, position: header.position.clone(), areas: areas_of(&header.area), bounds: HashMap::new(), bounds_of_new: HashMap::new(), for_the_project: Vec::new(), at: header.time.clone(), updated: Some(header.updated.clone()).filter(|u| !u.is_empty()), complete: header.complete, features: vec![feature], things: vec![thing], shapes: vec![shape], items: Vec::new(), to_another_reference: false, left_out: Vec::new() };
        let mut origin = origin_of(&g, 0, delivery, row as usize);
        origin.form = header.form.clone();
        let mut w = placed_new(&here, &g, 0, t.id, origin, &looks, &Borders::new(&site, here.unit_factor), view)?;
        let mut r = w.record.take().ok_or("record")?;
        let mut redo = Vec::new();
        for c in &here.journal.changes {
            for tc in c.things.iter().filter(|tc| tc.id == t.id) {
                for p in tc.patch.iter().filter(|p| p.layer != Layer::Supplied && p.property != change::SHAPE) {
                    redo.push(p.clone());
                }
            }
        }
        if let Some(last) = here.kinds.get(&t.kind).filter(|_| t.kind != r.kind) {
            let delivered = here.kinds.get(&r.kind);
            for (name, values) in std::mem::take(&mut r.properties) {
                for (layer, value) in values {
                    if let Some(carried) = last.carried(delivered, &name, &value) {
                        r.set(&name, layer, carried);
                    }
                }
            }
            r.kind = t.kind.clone();
        }
        let shape_lost = here.journal.changes.iter().flat_map(|c| &c.things).filter(|tc| tc.id == t.id).flat_map(|tc| &tc.patch).any(|p| p.property == change::SHAPE && p.layer != Layer::Supplied);
        let kind = here.kinds.get(&r.kind).cloned().ok_or("kind")?;
        for p in &redo {
            if p.property == change::STATUS {
                let status = match &p.new {
                    Some(Value::Text(s)) => serde_json::from_value::<Status>(json!(s)).ok(),
                    _ => None,
                };
                r.status.retain(|(l, _)| *l != p.layer);
                if let Some(s) = status {
                    r.status.push((p.layer, s));
                    r.status.sort_by_key(|(l, _)| *l);
                }
            } else {
                match &p.new {
                    Some(v) => {
                        r.set(&p.property, p.layer, v.clone());
                    }
                    None => {
                        unset(&mut r, &p.property, p.layer);
                    }
                }
            }
        }
        r.rev = here.journal.checkpoint.things.get(&t.id).map_or(1, |(rev, _)| rev + 1);
        let built = build(&kind, t.id, &mut r, &g, 0, &looks, &Borders::new(&site, here.unit_factor))?;
        w.adds = built.shapes.into_iter().map(|(_, _, e)| e).collect();
        w.layers = vec![built.layer];
        let model = model_of(&g, 0, &Borders::new(&site, here.unit_factor))?;
        if !t.views.is_empty() {
            let (updates, adds, removes, layers) = redrawn_views(&here, t, &kind, &looks, &r, &built.placed, &Model::Supplied(model), view.0);
            w.updates = updates;
            w.adds.extend(adds);
            w.removes = removes;
            w.layers.extend(layers);
        } else if !view.1 {
            for d in plan::views(&kind, &looks, t.id, view.0, place::status_of(&r), &built.placed, model.as_ref(), &|n| r.value(&kind, n)) {
                w.layers.push(d.layer);
                w.adds.push(d.entity);
            }
        }
        w.base_rev = r.rev - 1;
        w.patch = vec![Patch { property: change::SHAPE.into(), layer: Layer::Supplied, old: None, new: Some(Value::Text("source".into())) }];
        w.record = Some(r);
        writes.push((w, shape_lost));
    }
    let unclear_says = (!unclear.is_empty()).then(|| format!("{}: {}: {}.", tr("Niet opnieuw getekend omdat de levering niet zegt uit welke laag van het formulier ze kwamen en meer dan één laag past", "Not drawn again because the delivery does not say which layer of the form they came from and more than one layer fits"), objects(unclear.len()), unclear.join("; ")));
    let grid_says = (beside_neighbours > 0).then(|| format!("{}: {}. {}", tr("Niet opnieuw getekend omdat het correctiegrid voor de juiste plek er niet is, zodat ze naast hun buren zouden komen te staan", "Not drawn again because the correction grid for the right position is not here, so they would stand beside their neighbours"), objects(beside_neighbours), shortfalls.into_iter().collect::<Vec<_>>().join(" ")));
    let left_out: Vec<String> = unclear_says.into_iter().chain(grid_says).collect();
    if writes.is_empty() {
        let says = match left_out.as_slice() {
            [_, ..] => left_out.join(" "),
            [] => tr("Voor deze objecten is de levering niet meer te vinden; ze kunnen niet opnieuw getekend worden.", "The delivery of these objects cannot be found anymore; they cannot be drawn again.").to_string(),
        };
        return Ok(nothing_to_draw_again(without, unclear, beside_neighbours, says));
    }
    let moved = labels_apart(&here, &looks, writes.iter_mut().map(|(w, _)| w));
    if let Some((first, _)) = writes.first_mut() {
        first.updates.extend(moved);
    }
    let lost = writes.iter().filter(|(_, l)| *l).count();
    let writes: Vec<Write> = writes.into_iter().map(|(w, _)| w).collect();
    let n = writes.len();
    let label = tr("Open Infra: opnieuw tekenen", "Open Infra: draw again");
    let (seq, followed) = change::commit_with(label, Cause::Answer, writes.into_iter().map(Write::into_change).collect(), Kinds::default(), 1, || Ok(()))?;
    let mut says = format!("{} {}, {} ({} {seq})", tr("Opnieuw getekend uit de levering:", "Drawn again from the delivery:"), objects(n), tr("met correcties en ontwerp", "with corrections and design"), tr("wijziging", "change"));
    if lost > 0 {
        says.push_str(&format!(". {lost} {}", tr("hadden een zelf aangepaste vorm; die is niet bewaard en komt terug zoals geleverd", "had a shape you changed yourself; it was not kept and comes back as supplied")));
    }
    if without > 0 {
        says.push_str(&format!(". {without} {}", tr("konden niet: hun levering is niet meer te vinden", "could not: their delivery cannot be found anymore")));
    }
    for reason in left_out {
        says.push_str(&format!(". {}", reason.trim_end_matches('.')));
    }
    Ok(followed.tell(json!({"redrawn": n, "shape_as_supplied": lost, "without": without, "unclear": unclear, "without_grid": beside_neighbours, "change": seq, "says": says}), says))
}
