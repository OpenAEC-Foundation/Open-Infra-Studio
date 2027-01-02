use std::collections::{BTreeMap, HashMap, HashSet};

use ocs_plugin_api::host::codec::{CadDocument, EntityType, Handle};
use serde::Serialize;
use serde_json::{json, Value as Json};
use uuid::Uuid;

use super::body;
use super::journal::{self, Cause, Change, Journal, Listed, Patch, ThingChange};
use super::kinds::{with_unit, Kind, Kinds, Quantity, ValueType};
use super::reconcile::{self, Finding, Thing};
use super::record::{self, Layer, Origin, Record, Status, Target, Value};
use super::views::{self, Looks};
use super::follow::Followed;
use super::{copies, place, shape};
use crate::bridge;
use crate::lang::tr;
use crate::nlcs::LayerSpec;
use crate::sources::form::Form;
use crate::sources::people;

pub const SHAPE: &str = "shape";
pub const STATUS: &str = "status";
pub const RELATION: &str = "@";
const EDITED: &str = "edited";
const COPY_OF: &str = "copy_of";
const BROKEN_OFF: &str = "broken_off_from";

fn path(parts: &[&str]) -> Vec<String> {
    parts.iter().map(|s| s.to_string()).collect()
}

fn journal_of(ids: &HashSet<Uuid>, history: bool) -> Result<Journal, String> {
    let next = journal::read(&bridge::xrecords_read(&path(journal::PATH), &["HEAD"])?)?.next;
    let mut names: Vec<String> = vec!["HEAD".into(), "KINDS".into()];
    names.extend(ids.iter().map(journal::bucket_of).collect::<std::collections::BTreeSet<_>>());
    if history {
        names.extend((0..next).map(journal::change_name));
    }
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    journal::read(&bridge::xrecords_read(&path(journal::PATH), &names)?)
}

pub fn all_listed() -> Result<HashMap<Uuid, Listed>, String> {
    let names: Vec<String> = journal::bucket_names().collect();
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    Ok(journal::read(&bridge::xrecords_read(&path(journal::PATH), &names)?)?.checkpoint.things)
}

fn joined<T>(r: std::thread::Result<Result<T, String>>) -> Result<T, String> {
    r.unwrap_or_else(|_| Err(tr("het lezen van de tekening brak af", "reading the drawing broke off").to_string()))
}

pub struct Drawing {
    doc: CadDocument,
    journal: Journal,
    kinds: Kinds,
    things: Vec<Thing>,
    unit_factor: f64,
    frozen: HashSet<Uuid>,
}

impl Drawing {
    pub fn read(only: Option<&HashSet<Uuid>>) -> Result<Drawing, String> {
        Self::read_with(only, true)
    }

    pub fn read_with(only: Option<&HashSet<Uuid>>, history: bool) -> Result<Drawing, String> {
        Self::read_around(None, only, history)
    }

    pub fn of(doc: CadDocument) -> Result<Drawing, String> {
        Self::read_around(Some(doc), None, false)
    }

    fn read_around(drawn: Option<CadDocument>, only: Option<&HashSet<Uuid>>, history: bool) -> Result<Drawing, String> {
        let unit_factor = bridge::target().map_or(1.0, |t| t.unit_factor);
        let doc = bridge::carried(|| match (drawn, only) {
            (Some(doc), _) => Ok(doc),
            (None, Some(ids)) => super::follow::drawn_of(ids),
            (None, None) => bridge::view().ok_or_else(|| tr("De tekening is nu niet te lezen; probeer het zo opnieuw.", "The drawing cannot be read right now; try again shortly.").to_string()),
        });
        let journal = bridge::carried(|| match only {
            Some(ids) => journal_of(ids, history),
            None => journal::read(&bridge::xrecords_list(&path(journal::PATH))?),
        });
        let kinds = bridge::carried(copies::kinds);
        let deliveries = bridge::carried(super::deliveries);
        let frozen = bridge::carried(|| -> Result<HashSet<Uuid>, String> {
            Ok(bridge::xrecords_list(&path(place::VIEW_PATH))?
                .into_iter()
                .filter(|(_, e)| e.get(1).and_then(|v| v.value.as_bool()) == Some(true))
                .filter_map(|(n, _)| Uuid::parse_str(&n).ok())
                .collect())
        });
        let (doc, journal, kinds, deliveries, frozen) = std::thread::scope(|s| {
            let doc = s.spawn(doc);
            let journal = s.spawn(journal);
            let kinds = s.spawn(kinds);
            let deliveries = s.spawn(deliveries);
            let frozen = s.spawn(frozen);
            (joined(doc.join()), joined(journal.join()), joined(kinds.join()), joined(deliveries.join()), joined(frozen.join()))
        });
        let (doc, journal, kinds) = (doc?, journal?, kinds?);
        let mut report = reconcile::reconcile_only(&doc, &journal.checkpoint, &super::binds(&kinds, unit_factor), &deliveries?, only);
        if only.is_none() {
            super::levels::mark(&mut report, &doc, &kinds, unit_factor);
        }
        Ok(Drawing { doc, journal, kinds, things: report.things, unit_factor, frozen: frozen? })
    }

    pub fn record(&self, id: &Uuid) -> Option<&Record> {
        self.things.iter().find(|t| t.id == *id).and_then(|t| t.record.as_ref())
    }

    pub fn kinds(&self) -> &Kinds {
        &self.kinds
    }

    pub fn listed(&self, id: &Uuid) -> Option<Listed> {
        self.journal.checkpoint.things.get(id).copied()
    }

    pub fn things(&self) -> &[Thing] {
        &self.things
    }

    pub fn doc(&self) -> &CadDocument {
        &self.doc
    }

    fn thing(&self, id: &Uuid) -> Result<&Thing, String> {
        self.things.iter().find(|t| t.id == *id).ok_or_else(|| format!("{id} · {}", tr("dit object staat niet in de tekening", "this object is not in the drawing")))
    }

    fn entity(&self, handle: &str) -> Option<&EntityType> {
        u64::from_str_radix(handle, 16).ok().and_then(|h| self.doc.get_entity(Handle::from(h)))
    }

    fn kind(&self, r: &Record) -> Result<Kind, String> {
        self.kinds.get(&r.kind).cloned().ok_or_else(|| format!("{} · {}", r.kind, tr("de soort staat niet in de tekening", "the kind is not in the drawing")))
    }
}

pub fn chosen(things: Option<&str>) -> Result<HashSet<Uuid>, String> {
    if let Some(list) = things.filter(|t| !t.eq_ignore_ascii_case("all") && !t.eq_ignore_ascii_case("alle")) {
        return list.split([';', ',']).map(|t| Uuid::parse_str(t.trim()).map_err(|_| format!("{t} · {}", tr("geen object-id", "not an object id")))).collect();
    }
    let selected = bridge::selection()?;
    if selected.is_empty() {
        return Ok(HashSet::new());
    }
    super::follow::things_at(&selected)
}

pub fn one(ids: &HashSet<Uuid>) -> Result<Uuid, String> {
    match ids.iter().collect::<Vec<_>>().as_slice() {
        [id] => Ok(**id),
        [] => Err(tr("Kies één object: selecteer het in de tekening of geef THING=<id>.", "Choose one object: select it in the drawing or give THING=<id>.").to_string()),
        _ => Err(tr("Kies één object, niet meer.", "Choose one object, not more.").to_string()),
    }
}

fn layer_word(l: Layer) -> &'static str {
    match l {
        Layer::Supplied => tr("geleverd", "supplied"),
        Layer::Corrected => tr("correctie", "correction"),
        Layer::Designed => tr("ontwerp", "design"),
    }
}

fn status_word(s: Status) -> &'static str {
    views::status_word(s, language())
}

pub fn layer_named(word: &str) -> Result<Layer, String> {
    match word.to_ascii_lowercase().as_str() {
        "ontwerp" | "design" | "designed" => Ok(Layer::Designed),
        "correctie" | "correction" | "corrected" => Ok(Layer::Corrected),
        "geleverd" | "supplied" => Ok(Layer::Supplied),
        other => Err(format!("{other} · {}", tr("kies ontwerp of correctie", "choose design or correction"))),
    }
}

fn status_named(word: &str) -> Result<Status, String> {
    match word.to_ascii_lowercase().as_str() {
        "bestaand" | "existing" => Ok(Status::Existing),
        "nieuw" | "gepland" | "planned" => Ok(Status::Planned),
        "in_aanbouw" | "under_construction" => Ok(Status::UnderConstruction),
        "verwijderd" | "removed" | "te_verwijderen" | "to_be_removed" => Ok(Status::Removed),
        "buiten_gebruik" | "disused" => Ok(Status::Disused),
        "tijdelijk" | "temporary" => Ok(Status::Temporary),
        "niet_vermeld" | "not_stated" | "onbekend" | "unknown" => Ok(Status::Unknown),
        other => Err(format!("{other} · {}", tr("kies bestaand, nieuw, in_aanbouw, te_verwijderen, buiten_gebruik, tijdelijk of niet_vermeld", "choose existing, planned, under_construction, removed, disused, temporary or not_stated"))),
    }
}

fn time_text(t: &str) -> String {
    super::moment::local(t).map_or_else(|| t.to_string(), |d| d.format("%Y-%m-%d %H:%M").to_string())
}

fn language() -> &'static str {
    if crate::lang::current() == crate::lang::Lang::Nl { "nl" } else { "en" }
}

fn say(kind: Option<&Kind>, property: &str, v: &Option<Value>) -> String {
    let Some(v) = v else { return tr("leeg", "empty").into() };
    let told = kind.and_then(|k| k.property(property));
    match v {
        Value::Number(n) => told.map_or_else(|| views::number(*n, language()), |p| with_unit(&views::number_of(p, *n, language()), p.unit_for_people())),
        Value::Elevation(e) => e.to_string(),
        Value::Text(t) if property == STATUS => status_named(t).map(status_word).map(str::to_string).unwrap_or_else(|_| t.replace('_', " ")),
        Value::Text(t) if property == SHAPE && t == "source" => tr("zoals de bron levert", "as the source delivers").into(),
        Value::Text(t) if property == SHAPE => tr("in de tekening veranderd", "changed in the drawing").into(),
        Value::Text(t) if told.is_some_and(|p| p.value_type() == ValueType::Date) => {
            let day = super::moment::day_in(t, chrono_tz::UTC);
            let clock = super::moment::local(t).filter(|_| day.is_none()).map(|d| d.format("%Y-%m-%d %H:%M").to_string());
            clock.unwrap_or_else(|| super::moment::for_people(day.as_deref().unwrap_or(t), language()))
        }
        Value::Text(t) => told.map_or_else(|| t.clone(), |p| p.text_name(t, language())),
        Value::Table(rows) => format!("{} {}", rows.len(), tr("rijen", "rows")),
        Value::Unknown(reason) => format!("{} ({})", tr("onbekend", "unknown"), serde_json::to_value(reason).ok().and_then(|v| v.as_str().map(str::to_string)).unwrap_or_default()),
    }
}

fn property_word(kind: Option<&Kind>, property: &str) -> String {
    match (property, kind) {
        (SHAPE, _) => tr("vorm", "shape").into(),
        (STATUS, _) => tr("status", "status").into(),
        (COPY_OF, _) => tr("kopie van", "copy of").into(),
        (BROKEN_OFF, _) => tr("afgebroken van", "broken off from").into(),
        (p, _) if p.starts_with(RELATION) => format!("{} {}", tr("koppeling", "link"), &p[RELATION.len()..]),
        (other, Some(kind)) => kind.property_name(other, language()).to_lowercase(),
        (other, None) => other.replace('_', " "),
    }
}

fn kind_word(kinds: &Kinds, kind: &str) -> String {
    kinds.get(kind).and_then(|k| k.name.get(language()).or_else(|| k.name.get("en")).cloned()).unwrap_or_else(|| kind.to_string())
}

pub fn typed(kind: &Kind, property: &str, raw: &str, datum: Option<crate::datum::Datum>) -> Result<Value, String> {
    let p = kind.property(property).ok_or_else(|| format!("{property} · {} {}", tr("geen eigenschap van", "not a property of"), kind.id()))?;
    let number = || raw.replace(',', ".").parse::<f64>().map_err(|_| format!("{property} = {raw} · {}", tr("geen getal", "not a number")));
    Ok(match p.value_type() {
        ValueType::Number if p.quantity == Some(Quantity::Elevation) => Value::Elevation(record::Elevation::new(number()?, datum)),
        ValueType::Number => Value::Number(p.from_people(number()?)),
        ValueType::Term if !p.terms.iter().any(|t| t == raw) => return Err(format!("{property} = {raw} · {} {}", tr("kies uit", "choose from"), p.terms.join(", "))),
        ValueType::Term | ValueType::Text => Value::Text(raw.to_string()),
        ValueType::Date => Value::Text(super::moment::iso(raw).ok_or_else(|| format!("{property} = {raw} · {}", tr("geen datum; schrijf haar zoals 2026-12-28 of 2026-12-28T13:33", "not a date; write it as 2026-12-28 or 2026-12-28T13:33")))?),
        ValueType::Table => return Err(format!("{property} · {}", tr("een tabel wordt hier niet bewerkt", "a table is not edited here"))),
    })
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

fn status_value(s: Status) -> Value {
    Value::Text(serde_json::to_value(s).ok().and_then(|v| v.as_str().map(str::to_string)).unwrap_or_default())
}

fn set_status(r: &mut Record, layer: Layer, status: Option<Status>) -> Option<Value> {
    let old = r.status.iter().position(|(l, _)| *l == layer).map(|at| r.status.remove(at).1);
    if let Some(s) = status {
        r.status.push((layer, s));
        r.status.sort_by_key(|(l, _)| *l);
    }
    old.map(status_value)
}

fn status_term(v: &Option<Value>) -> Option<Status> {
    match v {
        Some(Value::Text(t)) => status_named(t).ok(),
        _ => None,
    }
}

pub(crate) struct Write {
    pub id: Uuid,
    pub base_rev: u32,
    pub record: Option<Record>,
    pub entities: Vec<EntityType>,
    pub adds: Vec<EntityType>,
    pub removes: Vec<Handle>,
    pub layers: Vec<LayerSpec>,
    pub patch: Vec<Patch>,
    pub views: usize,
}

fn absorb(t: &Thing, r: &mut Record) -> Vec<Patch> {
    let mut patch = Vec::new();
    for f in &t.findings {
        match f {
            Finding::BoundEdited { property, new, layer, ask: false, .. } => {
                let old = r.set(property, *layer, Value::Number(*new));
                patch.push(Patch { property: property.clone(), layer: *layer, old, new: Some(Value::Number(*new)) });
            }
            Finding::ShapeEdited { layer, ask: false } => {
                let old = r.set(SHAPE, *layer, Value::Text(EDITED.into()));
                patch.push(Patch { property: SHAPE.into(), layer: *layer, old, new: Some(Value::Text(EDITED.into())) });
            }
            _ => {}
        }
    }
    patch
}

fn handles(list: &[String]) -> Vec<Handle> {
    list.iter().filter_map(|h| u64::from_str_radix(h, 16).ok().map(Handle::from)).collect()
}

fn adoption(t: &Thing) -> Option<(&'static str, Uuid)> {
    t.findings.iter().find_map(|f| match f {
        Finding::Copy { from } => Some((COPY_OF, *from)),
        Finding::Split { from } => Some((BROKEN_OFF, *from)),
        _ => None,
    })
}

fn adopted_says(adopted: &[(&'static str, Uuid)]) -> String {
    let each: Vec<String> = adopted.iter().map(|(role, from)| format!("{} {from}", property_word(None, role))).collect();
    format!("{}: {}", tr("Eerst opgenomen als nieuw object", "First taken in as a new object"), each.join(", "))
}

fn standing_on_the_copy(d: &Drawing, from: Uuid, placed: &views::plan::Placed) -> Vec<Handle> {
    let original = d.thing(&from).ok();
    let its_place = original.and_then(|o| super::behind::placed(o.parts.iter().filter_map(|p| d.entity(&p.handle))));
    let theirs: Vec<&EntityType> = match original {
        Some(o) => o.views.iter().filter_map(|h| d.entity(h)).collect(),
        None => d.doc.entities().filter(|e| crate::identity::view_of(e).is_some_and(|(of, _)| of == from)).collect(),
    };
    let stands_on = |e: &EntityType, placed: &views::plan::Placed| views::plan::stands_on(e, placed, views::plan::anchor(placed));
    theirs.into_iter().filter(|e| plan_view(e) && stands_on(e, placed) && !its_place.as_ref().is_some_and(|its| stands_on(e, its))).map(|e| e.common().handle).collect()
}

fn plan_view(e: &EntityType) -> bool {
    crate::identity::view_of(e).is_some_and(|(_, tag)| views::plan::followed(&tag))
}

fn rewrite(d: &Drawing, t: &Thing, change: impl FnOnce(&mut Record, &Kind) -> Result<Vec<Patch>, String>) -> Result<Write, String> {
    let mut r = match &t.record {
        Some(r) => r.clone(),
        None => return Err(format!("{} · {}", t.id, tr("dit object kan hier alleen gelezen worden", "this object can only be read here"))),
    };
    if t.findings.iter().any(|f| matches!(f, Finding::LooseHole { .. })) {
        return Err(format!("{} · {}", t.id, tr("dit is een los gekopieerd gat, geen object", "this is a hole copied on its own, not an object")));
    }
    let adopted = adoption(t);
    let kind = d.kind(&r)?;
    let base_rev = if adopted.is_some() { 0 } else { r.rev };
    let mut patch = match adopted {
        Some((role, from)) => {
            r.rev = 0;
            r.origin = None;
            r.relations.retain(|(n, _)| n != COPY_OF && n != BROKEN_OFF);
            r.relations.push((role.into(), Target::Thing(from)));
            let mut patch = vec![Patch { property: role.into(), layer: Layer::Corrected, old: None, new: Some(Value::Text(from.to_string())) }];
            patch.extend(absorb(t, &mut r));
            patch
        }
        None => absorb(t, &mut r),
    };
    patch.extend(change(&mut r, &kind)?);
    let mut drawn: Vec<(u32, Option<shape::Ring>, EntityType)> = t.parts.iter().filter_map(|p| d.entity(&p.handle).map(|e| (p.part, p.ring, e.clone()))).collect();
    if adopted.is_some() {
        for (_, _, e) in &mut drawn {
            crate::identity::renamed(e, t.id);
        }
    }
    if let (Some(bind), [(_, _, EntityType::Circle(c))]) = (&kind.bind, drawn.as_mut_slice()) {
        if patch.iter().any(|p| p.property == bind.radius.half_of) {
            c.radius = match r.effective(&bind.radius.half_of) {
                Some(Value::Number(n)) if *n > 0.0 => n / 2.0,
                _ => bind.radius.placeholder,
            } * d.unit_factor;
        }
    }
    let site = bridge::site().ok_or_else(|| tr("Stel eerst de projectlocatie in (GIS_SITE).", "Set the project location first (GIS_SITE).").to_string())?;
    let looks = Looks::of_the_drawing(site.region, d.unit_factor);
    let status = place::status_of(&r);
    let mut layers = Vec::new();
    let look = place::shape_look(&kind, &r, &looks);
    for (_, _, e) in &mut drawn {
        if place::wear_again(e, &kind, t.record.as_ref(), &look, &looks) {
            layers.push(look.layer.clone());
        }
    }
    let (views_now, adds, removes) = match adopted {
        Some((_, from)) => {
            let (plan, frozen) = place::plan_view()?;
            match views::plan::placed_of(&drawn).filter(|_| !frozen) {
                Some(placed) => {
                    let mut removes: Vec<Handle> = t.views.iter().filter_map(|h| d.entity(h)).filter(|e| plan_view(e)).map(|e| e.common().handle).collect();
                    removes.extend(standing_on_the_copy(d, from, &placed));
                    let replaced = removes.iter().filter_map(|h| d.doc.get_entity(*h)).find(|e| crate::identity::marks_of(e).is_some_and(|m| !m.hand));
                    let mut fresh = views::plan::views(&kind, &looks, t.id, plan, status, &placed, None, &|n| r.value(&kind, n));
                    for (label, before) in fresh.iter_mut().map(|v| &mut v.entity).filter(|e| crate::identity::marks_of(e).is_some()).zip(replaced) {
                        *label = views::spots::lowered(label, views::spots::lines_below(before, label));
                    }
                    layers.extend(fresh.iter().map(|v| v.layer.clone()));
                    let models: Vec<EntityType> = removes.iter().filter_map(|h| d.doc.get_entity(*h)).filter(|e| body::is_body(e) && !body::left_behind(e, &placed)).map(|e| views::plan::handed_over(e, t.id, &placed)).collect();
                    removes.retain(|h| !models.iter().any(|e| e.common().handle == *h));
                    (models, fresh.into_iter().map(|v| v.entity).collect(), removes)
                }
                None => (Vec::new(), Vec::new(), Vec::new()),
            }
        }
        None => {
            let shown: Vec<EntityType> = t.views.iter().filter_map(|h| d.entity(h)).filter(|v| plan_view(v) && !crate::identity::view_record_of(v).is_some_and(|w| d.frozen.contains(&w))).cloned().collect();
            let followed = views::plan::follow(&kind, &looks, t.id, status, &|n| r.value(&kind, n), &drawn, &shown, &|_| false);
            layers.extend(followed.layers);
            (followed.update, followed.add, followed.remove)
        }
    };
    let shapes: Vec<EntityType> = drawn.into_iter().map(|(_, _, e)| e).collect();
    r.rev += 1;
    r.fp = shape::fingerprint(shapes.iter());
    let node = r.node(t.id, &kind)?;
    let mut shapes = shapes;
    for e in &mut shapes {
        node.onto(e)?;
    }
    let views = views_now.len() + adds.len();
    let mut entities = shapes;
    entities.extend(views_now);
    Ok(Write { id: t.id, base_rev, record: Some(r), entities, adds, removes, layers, patch, views })
}

fn labels_apart(d: &Drawing, writes: &mut [Write]) -> Result<(), String> {
    let looks = views::looks(crate::civiel::plot_scale())?;
    let read = |handles: &[Handle]| bridge::entities(handles).unwrap_or_default().into_iter().flatten().collect();
    let moved = views::spots::apart_in_writes(&looks, &d.doc, &d.frozen, writes.iter_mut().map(|w| (&mut w.entities, &mut w.adds, w.removes.as_slice())), super::follow::standing()?, read);
    if let Some(first) = writes.first_mut() {
        first.entities.extend(moved);
    }
    Ok(())
}

fn commit(label: &str, cause: Cause, writes: Vec<Write>) -> Result<(u32, Followed), String> {
    commit_with(label, cause, writes, Kinds::default(), 1, || Ok(()))
}

pub(crate) fn commit_with(label: &str, cause: Cause, writes: Vec<Write>, brought: Kinds, reader_needed: i32, also: impl FnOnce() -> Result<(), String>) -> Result<(u32, Followed), String> {
    bridge::as_one_step(label, || {
        let in_place: Vec<EntityType> = writes.iter().flat_map(|w| w.entities.iter().cloned()).collect();
        let removes: Vec<Handle> = writes.iter().flat_map(|w| w.removes.iter().copied()).collect();
        let adds: Vec<EntityType> = writes.iter().flat_map(|w| w.adds.iter().cloned()).collect();
        let removed: Vec<EntityType> = bridge::entities(&removes)?.into_iter().flatten().collect();
        let own_locked = super::follow::locked_layers(in_place.iter().chain(&removed), adds.iter().map(|e| e.common().layer.as_str()))?;
        if !own_locked.is_empty() {
            return Err(bridge::unlock_and_repeat(&bridge::layer_names(&own_locked)));
        }
        let mut made = HashSet::new();
        for spec in writes.iter().flat_map(|w| &w.layers) {
            if made.insert(spec.name.to_ascii_uppercase()) {
                bridge::ensure_styled_layer(spec);
            }
        }
        let ids: Vec<Uuid> = writes.iter().map(|w| w.id).collect();
        let names: Vec<String> = ids.iter().map(journal::bucket_of).collect::<std::collections::BTreeSet<_>>().into_iter().collect();
        let mut wanted: Vec<&str> = vec!["HEAD", "KINDS"];
        wanted.extend(names.iter().map(String::as_str));
        let mut j = journal::read(&bridge::xrecords_read(&path(journal::PATH), &wanted)?)?;
        let new_here = writes.iter().filter_map(|w| Some((w.id, w.record.as_ref()?.kind.as_str()))).filter(|(id, kind)| j.checkpoint.kind_of(id) != Some(*kind)).map(|(_, kind)| kind).collect();
        let definitions = copies::definitions(&new_here, brought)?;
        let reader_needed = reader_needed.max(j.reader_needed).max(copies::reader_needed(&definitions));
        let kinds: Option<std::collections::BTreeSet<String>> = writes.iter().map(|w| w.record.as_ref().map(|r| r.kind.clone())).collect();
        let due: std::collections::BTreeSet<Uuid> = writes.iter().map(|w| w.id).collect();
        bridge::open_step(label)?;
        if let Some((at, name, nobody)) = super::names_taken_out()? {
            bridge::xrecords_write(&at, vec![(name, nobody)])?;
        }
        if !definitions.is_empty() {
            bridge::xrecords_write(&path(copies::KIND_PATH), definitions)?;
        }
        bridge::learn_model_space();
        super::follow::reindex(&in_place);
        let planned = match adds.is_empty() {
            true => super::follow::plan_redraw(kinds.as_ref(), &due, &in_place, &removes)?,
            false => None,
        };
        let planned_removed = match &planned {
            Some(p) => bridge::entities(p.removes())?.into_iter().flatten().collect(),
            None => Vec::new(),
        };
        let views_locked = super::follow::locked_layers(
            planned.iter().flat_map(|p| p.updates()).chain(&planned_removed),
            planned.iter().flat_map(|p| p.adds()).map(|e| e.common().layer.as_str()),
        )?;
        let views = planned.filter(|_| views_locked.is_empty()).map(super::follow::Planned::layered);
        for w in &writes {
            match &w.record {
                Some(r) => j.checkpoint.set(w.id, r.rev, &r.kind),
                None => {
                    j.checkpoint.things.remove(&w.id);
                }
            }
        }
        let things = writes.iter().map(|w| ThingChange { id: w.id, base_rev: w.base_rev, rev: w.record.as_ref().map_or(w.base_rev + 1, |r| r.rev), patch: w.patch.clone() }).collect::<Vec<_>>();
        let change = Change { seq: j.next, time: super::now(), cause, count: things.len() as u32, things };
        let mut records = journal::buckets(&j.checkpoint, &ids);
        records.push(journal::kinds(&j.checkpoint));
        records.push(journal::change_record(&change)?);
        records.push(journal::head(change.seq + 1, reader_needed));
        let written = (|| {
            super::follow::expect(in_place.iter().map(|e| (e.common().handle, e)), removes.iter().copied());
            let added: Vec<EntityType> = bridge::add_entities_handles(label, adds.clone())?
                .into_iter()
                .zip(adds)
                .map(|(h, mut e)| {
                    e.common_mut().handle = h;
                    e
                })
                .collect();
            super::follow::expect(added.iter().map(|e| (e.common().handle, e)), []);
            super::views::beneath::lay_written_fills_beneath(added.iter().map(|e| (e, e.common().handle)));
            bridge::remove_entities(label, &removes)?;
            let view_added = views.as_ref().map(|v| {
                let added = bridge::replace_view_parts(label, &v.remove, v.add.clone())?;
                super::views::beneath::lay_written_fills_beneath(v.add.iter().zip(added.iter().copied()));
                Ok::<_, String>(added)
            });
            let mut update = in_place;
            update.extend(views.iter().flat_map(|v| v.update.iter().cloned()));
            bridge::entity_batches(update, |batch| bridge::update_drawn(label, batch).map(drop))?;
            also()?;
            bridge::xrecords_write(&path(journal::PATH), records)?;
            super::schema::state()?;
            let followed = match views.zip(view_added) {
                _ if !views_locked.is_empty() => super::follow::views_locked(views_locked, &due),
                Some((v, Ok(view_added))) => v.written(&view_added),
                Some((_, Err(_))) => super::follow::views_behind(&due),
                None if added.is_empty() => Followed::default(),
                None => {
                    let fresh: Vec<EntityType> = writes.into_iter().flat_map(|w| w.entities).chain(added).collect();
                    super::follow::redraw_written(label, kinds.as_ref(), &due, || Ok(fresh))
                }
            };
            Ok((change.seq, followed))
        })();
        if written.is_err() {
            super::follow::unsure_here();
        }
        written
    })
}

#[derive(Serialize)]
struct Said {
    layer: Layer,
    value: String,
    when: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    origin: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    belongs_to: Option<String>,
}

#[derive(Serialize)]
struct Step {
    change: u32,
    when: String,
    says: String,
}

pub(crate) fn is_taken_out(p: &Patch) -> bool {
    p.old == Some(Value::Unknown(super::record::Reason::Placeholder))
}

pub(crate) fn said_taken_out(forms: &[Form], origin: Option<&Origin>, property: &str) -> String {
    let meaning = origin.and_then(|o| forms.iter().find(|form| form.key() == o.form)?.meaning(&o.layer));
    people::said_taken_out(&meaning.map(|meaning| super::update::columns_behind(meaning, property)).unwrap_or_default())
}

fn steps_of(d: &Drawing, id: &Uuid, kind: Option<&Kind>, delivery: Option<Uuid>, taken_out: &dyn Fn(&str) -> String) -> (Vec<Step>, HashMap<(String, Layer), String>) {
    let mut steps = Vec::new();
    let mut by: HashMap<(String, Layer), String> = HashMap::new();
    for c in &d.journal.changes {
        let when = time_text(&c.time);
        if matches!(c.cause, Cause::Import(of) if Some(of) == delivery) {
            steps.push(Step { change: c.seq, when: when.clone(), says: tr("geplaatst uit de bron", "placed from the source").into() });
            continue;
        }
        for tc in c.things.iter().filter(|t| t.id == *id) {
            let cause = match c.cause {
                Cause::Answer => tr("antwoord", "answer"),
                Cause::Outside => tr("buiten Open Infra", "outside Open Infra"),
                Cause::Update(_) => tr("bijgewerkt uit de bron", "updated from the source"),
                _ => tr("wijziging", "change"),
            };
            let parts: Vec<String> = tc
                .patch
                .iter()
                .map(|p| {
                    let name = property_word(kind, &p.property);
                    match (p.property.as_str(), &p.old, &p.new) {
                        (COPY_OF | BROKEN_OFF, _, _) => format!("{name} {}", say(kind, &p.property, &p.new)),
                        _ if is_taken_out(p) => format!("{name} {} → {} ({})", taken_out(&p.property), say(kind, &p.property, &p.new), layer_word(p.layer)),
                        (_, None, Some(_)) => format!("{name} {} ({})", say(kind, &p.property, &p.new), layer_word(p.layer)),
                        (_, Some(_), None) => format!("{name} {} {} ({})", say(kind, &p.property, &p.old), tr("losgelaten", "let go"), layer_word(p.layer)),
                        _ => format!("{name} {} → {} ({})", say(kind, &p.property, &p.old), say(kind, &p.property, &p.new), layer_word(p.layer)),
                    }
                })
                .collect();
            for p in &tc.patch {
                by.insert((p.property.clone(), p.layer), when.clone());
            }
            steps.push(Step { change: c.seq, when: when.clone(), says: format!("{cause}: {}", if parts.is_empty() { tr("vorm vastgelegd", "shape recorded").to_string() } else { parts.join("; ") }) });
        }
    }
    (steps, by)
}

fn question_of(f: &Finding) -> Option<&'static str> {
    match f {
        Finding::ShapeEdited { ask: true, .. } => Some("shape"),
        Finding::BoundEdited { ask: true, .. } => Some("size"),
        Finding::Removed => Some("gone"),
        Finding::Exploded { .. } => Some("exploded"),
        Finding::InvalidShape { .. } => Some("holes"),
        Finding::Copy { .. } => Some("copy"),
        Finding::Split { .. } => Some("split"),
        _ => None,
    }
}

fn of_a_replaced_number(r: &Record, kind: &Kind, property: &str, layer: Layer) -> Option<String> {
    r.number_replaced_in(kind, property)?;
    let number = property_word(Some(kind), kind.property(property)?.of.as_ref()?);
    Some(if layer == Layer::Supplied {
        format!("{} «{number}» {}", tr("hoort bij", "belongs to"), tr("van de leverancier, niet bij de waarde die nu geldt", "of the supplier, not to the value that counts now"))
    } else {
        format!("{} «{number}» {}", tr("telt niet, want", "does not count, because"), tr("is ontworpen, niet gemeten", "is designed, not measured"))
    })
}

pub fn show(id: Uuid) -> Result<(Json, String), String> {
    let only: HashSet<Uuid> = [id].into();
    show_in(&Drawing::read(Some(&only))?, id)
}

pub fn show_in(d: &Drawing, id: Uuid) -> Result<(Json, String), String> {
    let t = d.thing(&id)?;
    let kind = t.record.as_ref().and_then(|r| d.kind(r).ok());
    let delivery = t.record.as_ref().and_then(|r| r.origin.as_ref()).map(|o| o.delivery);
    let forms = if d.journal.changes.iter().flat_map(|c| &c.things).any(|t| t.id == id && t.patch.iter().any(is_taken_out)) { copies::Drawn::read()?.forms } else { Vec::new() };
    let origin = t.record.as_ref().and_then(|r| r.origin.as_ref());
    let (steps, by) = steps_of(d, &id, kind.as_ref(), super::update::placed_in(&d.journal, &id).or(delivery), &|property| said_taken_out(&forms, origin, property));
    let supplier = steps.first().filter(|_| delivery.is_some()).map(|s| s.when.clone());
    let said = |property: &str, layer: Layer, value: String| {
        let when = by.get(&(property.to_string(), layer)).cloned().or_else(|| (layer == Layer::Supplied).then(|| supplier.clone()).flatten());
        let origin = t.record.as_ref().filter(|r| layer == Layer::Supplied && r.measured(property).is_some()).and_then(|r| r.origin_of(property));
        let belongs_to = t.record.as_ref().zip(kind.as_ref()).and_then(|(r, kind)| of_a_replaced_number(r, kind, property, layer));
        Said { layer, value, when, origin, belongs_to }
    };
    let mut properties = BTreeMap::new();
    let mut status = Vec::new();
    if let Some(r) = &t.record {
        for (name, values) in &r.properties {
            properties.insert(name.clone(), values.iter().map(|(l, v)| said(name, *l, say(kind.as_ref(), name, &Some(v.clone())))).collect::<Vec<_>>());
        }
        status = r.status.iter().map(|(l, s)| said(STATUS, *l, status_word(*s).into())).collect();
    }
    let open: Vec<&str> = t.findings.iter().filter_map(question_of).collect();
    let conflicts = match kind.as_ref().filter(|k| k.kind == super::levels::CHAMBER) {
        Some(_) => {
            let doc = views::drawing(Vec::new())?;
            super::levels::conflicts(&doc, &views::things(&doc), &d.kinds, d.unit_factor).remove(&id).map(|m| m.conflicts).unwrap_or_default()
        }
        None => Vec::new(),
    };
    let mut lines = vec![format!("{} · {}", kind_word(&d.kinds, &t.kind), id)];
    for (role, target) in t.record.iter().flat_map(|r| &r.relations) {
        if let (COPY_OF | BROKEN_OFF, Target::Thing(from)) = (role.as_str(), target) {
            lines.push(format!("{} {from}", property_word(None, role)));
        }
    }
    let each = |values: &[Said]| values.iter().map(|s| format!("{} {}{}{}", layer_word(s.layer), s.value, s.origin.iter().chain(&s.belongs_to).map(|said| format!(" ({said})")).collect::<String>(), s.when.as_ref().filter(|_| s.layer != Layer::Supplied).map(|when| format!(" ({when})")).unwrap_or_default())).collect::<Vec<_>>().join(" · ");
    if let Some(r) = &t.record {
        let told = if status.is_empty() { status_word(place::status_of(r)).to_string() } else { each(&status) };
        lines.push(format!("{}: {told}", property_word(None, STATUS)));
    }
    for (name, values) in &properties {
        lines.push(format!("{}: {}", property_word(kind.as_ref(), name), each(values)));
    }
    let columns: serde_json::Map<_, _> = t.record.iter().flat_map(Record::source_columns).map(|(k, v)| (k.clone(), v.clone())).collect();
    lines.extend(columns.iter().map(|(key, value)| format!("{} · {key} = {}", tr("Bron", "Source"), record::source_label(key, value))));
    lines.extend(conflicts.iter().map(|c| format!("{}: {}", tr("hoogtes spreken elkaar tegen", "levels contradict each other"), c.says())));
    for s in &steps {
        lines.push(format!("{} {} · {}", tr("wijziging", "change"), s.change, s.when).to_string() + " · " + &s.says);
    }
    if !open.is_empty() {
        lines.push(format!("{} GIS_CHANGES", tr("Open vragen over dit object; zie", "Open questions about this object; see")));
    }
    Ok((json!({"thing": id, "kind": t.kind, "rev": t.rev, "status": status, "properties": properties, "source_columns": columns, "history": steps, "questions": open, "levels_conflict": conflicts}), lines.join("\n")))
}

pub enum Set {
    Property(String, String),
    Status(String),
    Supplied(String),
}

pub fn left_out(designed: usize) -> Option<String> {
    (designed > 0).then(|| format!("{} {}", count(designed), tr("niet gewijzigd, want de waarde is ontworpen en niet gemeten; een status van een meting hoort er niet bij", "not changed, because the value is designed, not measured; the status of a measurement does not belong to it")))
}

pub fn set(ids: &HashSet<Uuid>, what: Set, layer: Layer) -> Result<(Json, String), String> {
    if ids.is_empty() {
        return Err(tr("Kies een object: selecteer het in de tekening of geef THING=<id>.", "Choose an object: select it in the drawing or give THING=<id>.").into());
    }
    if layer == Layer::Supplied {
        return Err(tr("Een geleverde waarde verandert alleen met een nieuwe levering. Kies ontwerp of correctie.", "A supplied value changes only with a new delivery. Choose design or correction.").into());
    }
    let d = Drawing::read_with(Some(ids), false)?;
    let mut writes = Vec::new();
    let mut adopted = Vec::new();
    let mut designed: Vec<String> = Vec::new();
    for id in ids {
        let t = d.thing(id)?;
        let mut never_measured = false;
        let written = rewrite(&d, t, |r, kind| {
            Ok(match &what {
                Set::Property(property, raw) => {
                    let value = typed(kind, property, raw, r.datum())?;
                    never_measured = r.never_measured(kind, property);
                    if never_measured {
                        return Err(format!("{property} = {raw} · {}", tr("deze waarde is ontworpen, niet gemeten; een status van een meting hoort er niet bij", "this value is designed, not measured; the status of a measurement does not belong to it")));
                    }
                    let old = r.set(property, layer, value.clone());
                    vec![Patch { property: property.clone(), layer, old, new: Some(value) }]
                }
                Set::Status(word) => {
                    let status = status_named(word)?;
                    let old = set_status(r, layer, Some(status));
                    vec![Patch { property: STATUS.into(), layer, old, new: Some(status_value(status)) }]
                }
                Set::Supplied(property) => [Layer::Designed, Layer::Corrected].into_iter().filter_map(|own| {
                    let old = if property == STATUS { set_status(r, own, None) } else { unset(r, property, own) };
                    old.map(|old| Patch { property: property.clone(), layer: own, old: Some(old), new: None })
                }).collect(),
            })
        });
        match written {
            Err(_) if never_measured && ids.len() > 1 => designed.push(id.to_string()),
            written => {
                writes.push(written?);
                adopted.extend(adoption(t));
            }
        }
    }
    designed.sort();
    let left_out = left_out(designed.len()).map(|says| format!("{says}: {}", designed.join(", ")));
    if writes.is_empty() {
        return Err(left_out.unwrap_or_default());
    }
    labels_apart(&d, &mut writes)?;
    let views: usize = writes.iter().map(|w| w.views).sum::<usize>();
    let n = writes.len();
    let rev = writes.first().and_then(|w| w.record.as_ref()).map(|r| r.rev).filter(|_| n == 1);
    let (seq, followed) = commit(tr("Open Infra: object wijzigen", "Open Infra: change object"), Cause::Edit, writes)?;
    let mut says = format!("{} {} ({} {seq})", tr("Gewijzigd:", "Changed:"), count(n), tr("wijziging", "change"));
    if !adopted.is_empty() {
        says = format!("{}. {says}", adopted_says(&adopted));
    }
    if let Some(left_out) = left_out {
        says = format!("{says}. {left_out}");
    }
    Ok(followed.tell(json!({"things": n, "change": seq, "seq": seq, "rev": rev, "views": views, "adopted": adopted.len(), "left_out": designed}), says))
}

pub fn back(id: Uuid, to: u32) -> Result<(Json, String), String> {
    let only: HashSet<Uuid> = [id].into();
    let d = Drawing::read(Some(&only))?;
    let t = d.thing(&id)?;
    let change = d.journal.changes.iter().find(|c| c.seq == to).ok_or_else(|| format!("{} {to} · {}", tr("wijziging", "change"), tr("bestaat niet", "does not exist")))?;
    let earlier = change.things.iter().find(|c| c.id == id).ok_or_else(|| format!("{} {to} · {}", tr("wijziging", "change"), tr("raakte dit object niet", "did not touch this object")))?.patch.clone();
    let mut skipped = Vec::new();
    let mut not_kept = Vec::new();
    let w = rewrite(&d, t, |r, kind| {
        let mut patch = Vec::new();
        for p in earlier.iter().rev() {
            if p.property == SHAPE {
                skipped.push(SHAPE);
                continue;
            }
            if is_taken_out(p) {
                not_kept.push(property_word(Some(kind), &p.property));
                continue;
            }
            let old = if p.property == STATUS {
                set_status(r, p.layer, status_term(&p.old))
            } else if let Some(role) = p.property.strip_prefix(RELATION) {
                r.supply_relation(role, match &p.old {
                    Some(Value::Text(to)) => Some(to.clone()),
                    _ => None,
                })
                .map(Value::Text)
            } else {
                match &p.old {
                    Some(v) => r.set(&p.property, p.layer, v.clone()),
                    None => unset(r, &p.property, p.layer),
                }
            };
            patch.push(Patch { property: p.property.clone(), layer: p.layer, old, new: p.old.clone() });
        }
        Ok(patch)
    })?;
    let (seq, followed) = commit(tr("Open Infra: waarde terugzetten", "Open Infra: return to a value"), Cause::Edit, vec![w])?;
    let mut says = format!("{} {to} {} ({} {seq})", tr("Teruggezet naar vóór wijziging", "Returned to before change"), tr("als nieuwe wijziging", "as a new change"), tr("wijziging", "change"));
    if !skipped.is_empty() {
        says.push_str(&format!(". {}", tr("De vorm gaat niet vanzelf terug: verplaats hem zelf.", "The shape does not return by itself: move it yourself.")));
    }
    if !not_kept.is_empty() {
        says.push_str(&format!(". {}: {}", tr("Blijft zoals het is, omdat de eerdere waarde iets over een persoon zei en niet is bewaard", "Stays as it is, because the earlier value told of a person and was not kept"), not_kept.join(", ")));
    }
    Ok(followed.tell(json!({"thing": id, "change": seq, "returned_from": to, "not_kept": not_kept}), says))
}

#[derive(Serialize)]
pub struct Question {
    pub question: &'static str,
    pub asks: String,
    pub answers: Vec<(&'static str, String)>,
    pub things: Vec<Json>,
}

fn count(n: usize) -> String {
    match n {
        1 => tr("1 object", "1 object").into(),
        n => format!("{n} {}", tr("objecten", "objects")),
    }
}

fn asks(code: &str, n: usize, detail: &str) -> String {
    let n = count(n);
    match code {
        "shape" => format!("{}: {n}. {}", tr("Buiten Open Infra verschoven of vervormd", "Moved or reshaped outside Open Infra"), tr("Is dat een correctie van de bestaande toestand, of een ontwerp?", "Is that a correction of the existing situation, or a design?")),
        "size" => format!("{} ({detail}): {n}. {}", tr("In de tekening van maat veranderd", "Resized in the drawing"), tr("Is de nieuwe maat een correctie van de bestaande toestand, of een ontwerp?", "Is the new size a correction of the existing situation, or a design?")),
        "gone" => format!("{}: {n}. {}", tr("Niet meer in de tekening", "No longer in the drawing"), tr("Zijn ze in werkelijkheid verwijderd, of hebben ze nooit bestaan? Zijn ze alleen uit de tekening verdwenen, maak het wissen dan ongedaan.", "Were they removed in reality, or did they never exist? If they only went from the drawing, undo the erase.")),
        "copy" => format!("{}: {n}. {}", tr("Gekopieerd", "Copied"), tr("Als nieuw object opnemen, met een eigen identiteit, of loslaten?", "Take them in as new objects, each with its own identity, or let them go?")),
        "split" => format!("{}: {n}. {}", tr("Van een object afgebroken", "Broken off an object"), tr("Elk stuk als nieuw object opnemen, of loslaten?", "Take each piece in as a new object, or let them go?")),
        "exploded" => format!("{}: {n}. {}", tr("Uit elkaar gehaald in losse lijnen", "Exploded into loose lines"), tr("Weer samenvoegen, of loslaten?", "Join them back, or let them go?")),
        _ => format!("{}: {n}. {}", tr("Een gat zonder buitenrand", "A hole without an outer edge"), tr("Loslaten?", "Let them go?")),
    }
}

fn answers(code: &str) -> Vec<(&'static str, String)> {
    let a = |c: &'static str, nl: &str, en: &str| (c, tr(nl, en).to_string());
    match code {
        "shape" | "size" => vec![a("correction", "correctie", "correction"), a("design", "ontwerp", "design")],
        "gone" => vec![a("removed", "verwijderd in werkelijkheid", "removed in reality"), a("never", "heeft nooit bestaan", "never existed"), a("redraw", "opnieuw tekenen", "draw again")],
        "exploded" => vec![a("join", "samenvoegen", "join back"), a("let_go", "loslaten", "let go")],
        "copy" | "split" => vec![a("adopt", "als nieuw object opnemen", "take in as a new object"), a("let_go", "loslaten", "let go")],
        _ => vec![a("let_go", "loslaten", "let go")],
    }
}

fn decided_word(f: &Finding) -> Option<&'static str> {
    Some(match f {
        Finding::ShapeEdited { ask: false, .. } | Finding::BoundEdited { ask: false, .. } => tr("ontwerp gewijzigd in de tekening; telt als ontwerp", "design changed in the drawing; counts as design"),
        Finding::LooseHole { .. } => tr("een gat los gekopieerd; telt niet als object", "a hole copied on its own; not an object"),
        Finding::Unfinished { .. } => tr("een onafgemaakte wijziging; telt als wijziging", "an unfinished change; counts as a change"),
        Finding::Arrived { .. } => tr("uit een andere tekening gekomen", "came from another drawing"),
        Finding::Newer { .. } => tr("van een nieuwere versie; alleen te lezen", "from a newer version; read only"),
        Finding::LevelsConflict { .. } => tr("put met hoogtes die elkaar tegenspreken; de getallen van de leverancier zijn niet veranderd", "manhole with levels that contradict each other; the supplier's numbers are unchanged"),
        Finding::GroundUnderPart => tr("staat op maaiveld dat maar onder een deel ervan bekend is", "stands on ground known under part of it"),
        _ => return None,
    })
}

pub fn open(d: &Drawing) -> (Vec<Question>, BTreeMap<&'static str, usize>) {
    open_of(d.things.iter().map(|t| (t.id, t.kind.as_str(), t.findings.as_slice())), &d.kinds)
}

pub fn open_of<'a>(things: impl Iterator<Item = (Uuid, &'a str, &'a [Finding])>, kinds: &Kinds) -> (Vec<Question>, BTreeMap<&'static str, usize>) {
    let mut grouped: BTreeMap<(&'static str, String), Vec<Json>> = BTreeMap::new();
    let mut decided: BTreeMap<&'static str, usize> = BTreeMap::new();
    for (id, kind, findings) in things {
        for f in findings {
            if let Some(word) = decided_word(f) {
                *decided.entry(word).or_default() += 1;
            }
            let Some(code) = question_of(f) else { continue };
            let (detail, item) = match f {
                Finding::BoundEdited { property, old, new, .. } => (property_word(kinds.get(kind), property), json!({"thing": id, "kind": kind, "property": property, "old": old, "new": new})),
                _ => (String::new(), json!({"thing": id, "kind": kind})),
            };
            grouped.entry((code, detail)).or_default().push(item);
        }
    }
    let questions = grouped.into_iter().map(|((code, detail), things)| Question { question: code, asks: asks(code, things.len(), &detail), answers: answers(code), things }).collect();
    (questions, decided)
}

pub fn list() -> Result<(Json, String), String> {
    let d = Drawing::read(None)?;
    let (questions, decided) = open(&d);
    let mut lines = Vec::new();
    for q in &questions {
        let options: Vec<String> = q.answers.iter().map(|(c, w)| format!("{c} = {w}")).collect();
        lines.push(format!("{} · GIS_CHANGES QUESTION={} ANSWER=… · {}", q.asks, q.question, options.join(", ")));
    }
    for (word, n) in &decided {
        lines.push(format!("{}: {word}", count(*n)));
    }
    if lines.is_empty() {
        lines.push(tr("Geen open vragen: de tekening en Open Infra zijn het eens.", "No open questions: the drawing and Open Infra agree.").into());
    }
    let in_views = open_in_views(&d);
    lines.extend(in_views.iter().cloned());
    let open: usize = questions.iter().map(|q| q.things.len()).sum();
    Ok((json!({"open": open, "questions": questions, "decided": decided, "views": in_views}), lines.join("\n")))
}

fn open_in_views(d: &Drawing) -> Vec<String> {
    let mut out = Vec::new();
    for view in views::stored().unwrap_or_default() {
        let name = view.spec["name"].as_str().unwrap_or_default();
        let title = if view.what == views::section::WHAT { format!("{} {name}", tr("Doorsnede", "Section")) } else { format!("{} {name}", tr("Hoeveelhedenstaat", "Quantity table")) };
        let title = title.trim_end().to_string();
        if view.frozen {
            out.push(format!("{title}: {}", tr("bevroren; volgt de tekening niet", "frozen; does not follow the drawing")));
            continue;
        }
        let Ok(drawn) = views::draw(&view, &d.doc, &d.kinds) else { continue };
        let mut reasons: BTreeMap<String, usize> = BTreeMap::new();
        for listed in drawn.report["listed"].as_array().into_iter().flatten() {
            let reason = listed["reason"].as_str().unwrap_or_default().to_string();
            let reason = if listed["drawn"].as_bool() == Some(false) { format!("{reason}, {}", tr("niet getekend", "not drawn")) } else { reason };
            *reasons.entry(reason).or_default() += 1;
        }
        for row in drawn.report["rows"].as_array().into_iter().flatten() {
            let unknown: Vec<String> = row["unknown"].as_array().into_iter().flatten().filter_map(|p| p.as_str()).map(|p| property_word(row["kind"].as_str().and_then(|k| d.kinds.get(k)), p)).collect();
            if !unknown.is_empty() {
                let kind = kind_word(&d.kinds, row["kind"].as_str().unwrap_or_default()).to_lowercase();
                *reasons.entry(format!("{kind}: {} {}", unknown.join(", "), tr("onbekend", "unknown"))).or_default() += row["count"].as_u64().unwrap_or(0) as usize;
            }
        }
        if !reasons.is_empty() {
            let said: Vec<String> = reasons.into_iter().map(|(reason, n)| format!("{reason} ({})", count(n))).collect();
            out.push(format!("{title}: {}", said.join("; ")));
        }
    }
    out
}

fn chain(lines: &[[[f64; 2]; 2]]) -> Option<(Vec<[f64; 2]>, bool)> {
    let near = |a: [f64; 2], b: [f64; 2]| (a[0] - b[0]).abs() + (a[1] - b[1]).abs() < 1e-6;
    let mut left: Vec<[[f64; 2]; 2]> = lines.to_vec();
    let first = left.remove(0);
    let mut pts = vec![first[0], first[1]];
    while !left.is_empty() {
        let end = *pts.last()?;
        let at = left.iter().position(|l| near(l[0], end) || near(l[1], end))?;
        let l = left.remove(at);
        pts.push(if near(l[0], end) { l[1] } else { l[0] });
    }
    let closed = pts.len() > 2 && near(pts[0], *pts.last()?);
    if closed {
        pts.pop();
    }
    Some((pts, closed))
}

fn join(d: &Drawing, t: &Thing) -> Result<Write, String> {
    let mut by_part: BTreeMap<u32, Vec<&EntityType>> = BTreeMap::new();
    for p in &t.parts {
        if let Some(e) = d.entity(&p.handle) {
            by_part.entry(p.part).or_default().push(e);
        }
    }
    let mut shapes = Vec::new();
    let mut removes = Vec::new();
    let mut adds = Vec::new();
    for (_, pieces) in by_part {
        if pieces.len() == 1 && !shape::is_fragment(pieces[0]) {
            shapes.push(pieces[0].clone());
            continue;
        }
        let lines: Option<Vec<[[f64; 2]; 2]>> = pieces.iter().map(|e| match e {
            EntityType::Line(l) => Some([[l.start.x, l.start.y], [l.end.x, l.end.y]]),
            _ => None,
        }).collect();
        let (pts, closed) = lines.as_deref().and_then(chain).ok_or_else(|| format!("{} · {}", t.id, tr("de stukken sluiten niet op elkaar aan of bevatten bogen; teken de vorm opnieuw", "the pieces do not connect or hold arcs; draw the shape again")))?;
        let first = pieces[0];
        let mut joined = crate::emit::polyline(&pts, closed, false, &first.common().layer, first.common().linetype_scale, None);
        joined.common_mut().extended_data = first.common().extended_data.clone();
        removes.extend(pieces.iter().map(|e| e.common().handle));
        adds.push(joined);
    }
    let mut r = t.record.clone().ok_or_else(|| format!("{} · {}", t.id, tr("dit object kan hier alleen gelezen worden", "this object can only be read here")))?;
    let base_rev = r.rev;
    r.rev += 1;
    r.fp = shape::fingerprint(shapes.iter().chain(adds.iter()));
    let node = r.node(t.id, &d.kind(&r)?)?;
    for e in shapes.iter_mut().chain(adds.iter_mut()) {
        node.onto(e)?;
    }
    let patch = vec![Patch { property: SHAPE.into(), layer: r.layer_of(SHAPE).unwrap_or(Layer::Supplied), old: None, new: Some(Value::Text("joined".into())) }];
    Ok(Write { id: t.id, base_rev, record: Some(r), entities: shapes, adds, removes, layers: Vec::new(), patch, views: 0 })
}

fn let_go(d: &Drawing, t: &Thing) -> Write {
    let mut removes = handles(&t.views);
    let mut base_rev = t.rev;
    if let Some((_, from)) = adoption(t) {
        base_rev = 0;
        let drawn: Vec<(u32, Option<shape::Ring>, EntityType)> = t.parts.iter().filter_map(|p| d.entity(&p.handle).map(|e| (p.part, p.ring, e.clone()))).collect();
        if let Some(placed) = views::plan::placed_of(&drawn) {
            removes.extend(standing_on_the_copy(d, from, &placed));
        }
    }
    let entities = t
        .parts
        .iter()
        .filter_map(|p| d.entity(&p.handle))
        .map(|e| {
            let mut e = e.clone();
            record::take_from(&mut e);
            e.common_mut().extended_data.remove_record(crate::identity::APP);
            e
        })
        .collect();
    Write { id: t.id, base_rev, record: None, entities, adds: Vec::new(), removes, layers: Vec::new(), patch: vec![Patch { property: SHAPE.into(), layer: Layer::Corrected, old: None, new: Some(Value::Text("let_go".into())) }], views: 0 }
}

pub fn answer(question: &str, answer: &str, ids: &HashSet<Uuid>) -> Result<(Json, String), String> {
    if !answers(question).iter().any(|(c, _)| *c == answer) {
        let options: Vec<String> = answers(question).into_iter().map(|(c, w)| format!("{c} ({w})")).collect();
        return Err(format!("ANSWER={answer} · {} {}", tr("kies uit", "choose from"), options.join(", ")));
    }
    if (question, answer) == ("gone", "redraw") && ids.is_empty() {
        return super::update::redraw(ids);
    }
    let d = Drawing::read_with(if ids.is_empty() { None } else { Some(ids) }, false)?;
    let wanted = |t: &&Thing| t.findings.iter().any(|f| question_of(f) == Some(question));
    let things: Vec<&Thing> = d.things.iter().filter(wanted).collect();
    if things.is_empty() {
        return Ok((json!({"answered": 0}), tr("Geen objecten met deze vraag.", "No objects with this question.").into()));
    }
    if (question, answer) == ("gone", "redraw") {
        return super::update::redraw(&things.iter().map(|t| t.id).collect());
    }
    let layer = if answer == "design" { Layer::Designed } else { Layer::Corrected };
    let mut writes = Vec::with_capacity(things.len());
    for t in &things {
        writes.push(match (question, answer) {
            ("shape" | "size", _) => {
                let bound = t.findings.iter().find_map(|f| match f {
                    Finding::BoundEdited { property, new, ask: true, .. } => Some((property.clone(), *new)),
                    _ => None,
                });
                let reshaped = t.findings.iter().any(|f| matches!(f, Finding::ShapeEdited { ask: true, .. }));
                rewrite(&d, t, |r, _| {
                    let mut patch = Vec::new();
                    if reshaped {
                        let old = r.set(SHAPE, layer, Value::Text(EDITED.into()));
                        patch.push(Patch { property: SHAPE.into(), layer, old, new: Some(Value::Text(EDITED.into())) });
                    }
                    if let Some((property, new)) = &bound {
                        let old = r.set(property, layer, Value::Number(*new));
                        patch.push(Patch { property: property.clone(), layer, old, new: Some(Value::Number(*new)) });
                    }
                    Ok(patch)
                })?
            }
            ("gone", _) => {
                let status = if answer == "removed" { "removed" } else { "never_existed" };
                Write { id: t.id, base_rev: d.journal.checkpoint.things.get(&t.id).map_or(0, |(rev, _)| *rev), record: None, entities: Vec::new(), adds: Vec::new(), removes: handles(&t.views), layers: Vec::new(), patch: vec![Patch { property: STATUS.into(), layer: Layer::Corrected, old: None, new: Some(Value::Text(status.into())) }], views: 0 }
            }
            ("exploded", "join") => join(&d, t)?,
            ("copy" | "split", "adopt") => rewrite(&d, t, |_, _| Ok(Vec::new()))?,
            _ => let_go(&d, t),
        });
    }
    labels_apart(&d, &mut writes)?;
    let n = writes.len();
    let (seq, followed) = commit(tr("Open Infra: vraag beantwoorden", "Open Infra: answer a question"), Cause::Answer, writes)?;
    let word = answers(question).into_iter().find(|(c, _)| *c == answer).map(|(_, w)| w).unwrap_or_default();
    Ok(followed.tell(json!({"answered": n, "change": seq}), format!("{} {}: {word} ({} {seq})", tr("Beantwoord voor", "Answered for"), count(n), tr("wijziging", "change"))))
}
