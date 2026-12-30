use std::collections::{BTreeMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

use ocs_plugin_api::host::codec::Handle;
use serde_json::Value as Json;
use uuid::Uuid;

use super::{redraw, Panel, Part, PANEL};
use crate::bridge;
use crate::lang::tr;
use crate::sources::draft;
use crate::things::kinds::{Kind, Property, ValueType};
use crate::things::record::{Layer, Record, Status, Value};
use crate::things::{change, copies, follow, originals, record, views};

const MOST: usize = 20_000;
const STATUSES: [(&str, Status); 7] = [("existing", Status::Existing), ("planned", Status::Planned), ("under_construction", Status::UnderConstruction), ("temporary", Status::Temporary), ("disused", Status::Disused), ("removed", Status::Removed), ("unknown", Status::Unknown)];

#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub property: String,
    pub name: String,
    pub value: String,
    pub by: String,
    pub why: String,
    pub detail: String,
    pub raw: String,
    pub supplied: Option<String>,
    pub own: bool,
    pub terms: Vec<(String, String)>,
    pub editable: bool,
    pub number: bool,
    pub unit: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Step {
    pub change: u32,
    pub line: String,
    pub mine: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Chosen {
    pub ids: Vec<Uuid>,
    pub title: String,
    pub rows: Vec<Row>,
    pub history: Vec<Step>,
    pub asked: bool,
    pub more: usize,
    pub quality: Vec<String>,
}

static LATEST: Mutex<Option<Vec<Handle>>> = Mutex::new(None);
static READING: AtomicBool = AtomicBool::new(false);

pub fn follow(handles: Vec<Handle>) {
    *LATEST.lock().unwrap() = Some(handles);
    if READING.swap(true, Ordering::SeqCst) {
        return;
    }
    std::thread::spawn(|| loop {
        while let Some(handles) = LATEST.lock().unwrap().take() {
            reread(&handles);
        }
        READING.store(false, Ordering::SeqCst);
        if LATEST.lock().unwrap().is_none() || READING.swap(true, Ordering::SeqCst) {
            break;
        }
    });
}

pub fn again() {
    std::thread::spawn(|| follow(bridge::selection().unwrap_or_default()));
}

fn reread(handles: &[Handle]) {
    let read = match bridge::target() {
        Some(target) => bridge::with_command_context(target, bridge::site(), None, || bridge::keeping_reads(|| read(handles))),
        None => Ok(None),
    };
    {
        let mut panel = PANEL.lock().unwrap();
        match read {
            Ok(chosen) => {
                let same = panel.chosen.as_ref().map(|c| &c.ids) == chosen.as_ref().map(|c| &c.ids);
                if !same {
                    panel.row = 0;
                    panel.typed.clear();
                    panel.whole_history = false;
                    if panel.part == Part::Thing {
                        panel.message = None;
                    }
                }
                panel.chosen = chosen;
                if let Some(row) = panel.row.checked_sub(1).and_then(|r| panel.chosen.as_ref().and_then(|c| c.rows.get(r))) {
                    if !same {
                        panel.typed = row.raw.clone();
                    }
                } else {
                    panel.row = 0;
                }
            }
            Err(e) => {
                panel.chosen = None;
                panel.part = Part::Thing;
                panel.message = Some((ocs_plugin_api::dialog::TextStyle::Warning, e));
            }
        }
    }
    redraw(None);
}

fn kind_name(kind: &Kind) -> String {
    kind.name.get(draft::language()).or_else(|| kind.name.get("en")).cloned().unwrap_or_else(|| kind.kind.clone())
}

fn status_word(s: Status) -> String {
    views::Looks::new(crate::localisation::Region::International, 1.0, 1.0).status_word(s).to_string()
}

fn layer_word(l: Layer) -> &'static str {
    match l {
        Layer::Supplied => tr("bron", "source"),
        Layer::Corrected => tr("correctie", "correction"),
        Layer::Designed => tr("ontwerp", "design"),
    }
}

fn plain(v: &Value, property: Option<&Property>) -> String {
    match v {
        Value::Number(n) => draft::exact(property.map_or(*n, |p| p.for_people(*n))),
        Value::Elevation(e) => draft::number(e.datum().and_then(|d| e.in_datum(d)).or_else(|| e.without_reference()).unwrap_or_else(|| e.metres())),
        Value::Text(t) => t.clone(),
        _ => String::new(),
    }
}

fn empty(v: Option<&Value>) -> bool {
    matches!(v, None | Some(Value::Unknown(record::Reason::Absent | record::Reason::Sentinel | record::Reason::DeclaredEmpty)))
}

struct Said {
    value: String,
    by: String,
    why: String,
    raw: String,
    own: bool,
}

fn unsaid(given: bool, reason: &record::Reason) -> (String, String) {
    let (short, long) = match reason {
        record::Reason::Absent if !given => (tr("niet in de bron", "not in the source"), tr("de bron geeft deze eigenschap niet", "the source does not give this property")),
        record::Reason::Unproven => (tr("onbewezen", "unproven"), draft::reason(reason)),
        _ => (draft::reason(reason), draft::reason(reason)),
    };
    (short.into(), long.into())
}

fn unknown(given: bool, reason: &record::Reason, own: bool) -> Said {
    let (by, why) = unsaid(given, reason);
    Said { value: tr("onbekend", "unknown").into(), by, why, raw: String::new(), own }
}

fn known(value: String, by: String, raw: String, own: bool) -> Said {
    Said { value, why: by.clone(), by, raw, own }
}

fn said(kind: &Kind, r: &Record, property: &str, given: bool) -> Said {
    let p = kind.property(property);
    let own = r.properties.get(property).is_some_and(|values| values.iter().any(|(l, _)| *l != Layer::Supplied));
    let effective = r.effective(property);
    if empty(effective) {
        let derived = r.value(kind, property);
        if derived.number().is_some() {
            return known(draft::says(&derived, p), tr("berekend", "calculated").into(), plain(&derived, p), own);
        }
    }
    match effective {
        Some(Value::Unknown(reason)) => unknown(given, reason, own),
        None => unknown(given, &record::Reason::Absent, own),
        Some(v) => known(draft::says(v, p), r.measured(property).and_then(|_| r.origin_of(property)).unwrap_or_else(|| layer_word(r.layer_of(property).unwrap_or(Layer::Supplied)).into()), plain(v, p), own),
    }
}

fn status_of(r: &Record) -> (Status, Option<Layer>) {
    r.status.iter().max_by_key(|(l, _)| *l).map_or((Status::Unknown, None), |(l, s)| (*s, Some(*l)))
}

fn same(texts: Vec<String>) -> Option<String> {
    texts.first().filter(|first| texts.iter().all(|t| t == *first)).cloned()
}

fn differ() -> String {
    tr("verschilt", "differs").into()
}

fn status_row(records: &[&Record]) -> Row {
    let statuses: Vec<(Status, Option<Layer>)> = records.iter().map(|r| status_of(r)).collect();
    let status_text = same(statuses.iter().map(|(s, _)| status_word(*s)).collect());
    let status_by = same(statuses.iter().map(|(_, l)| l.map_or_else(|| tr("niet gezegd", "not stated").to_string(), |l| layer_word(l).to_string())).collect());
    let status_code = statuses.first().map(|(s, _)| *s).filter(|_| status_text.is_some()).and_then(|s| STATUSES.iter().find(|(_, x)| *x == s).map(|(c, _)| c.to_string())).unwrap_or_default();
    Row {
        property: change::STATUS.into(),
        name: tr("Status", "Status").into(),
        value: status_text.unwrap_or_else(differ),
        why: status_by.clone().unwrap_or_default(),
        by: status_by.unwrap_or_default(),
        detail: String::new(),
        raw: status_code,
        supplied: None,
        own: records.iter().any(|r| r.status.iter().any(|(l, _)| *l != Layer::Supplied)),
        terms: STATUSES.iter().map(|(c, s)| (c.to_string(), status_word(*s))).collect(),
        editable: true,
        number: false,
        unit: String::new(),
    }
}

fn rows_of(kind: &Kind, records: &[&Record], given: &dyn Fn(&str) -> bool) -> Vec<Row> {
    let mut rows = vec![status_row(records)];
    let mut named: Vec<(String, &String)> = kind.properties.keys().map(|p| (kind.property_name(p, draft::language()), p)).collect();
    named.sort();
    for (name, property) in named {
        let p = &kind.properties[property];
        let saids: Vec<Said> = records.iter().map(|r| said(kind, r, property, given(property))).collect();
        let value = same(saids.iter().map(|s| s.value.clone()).collect());
        let terms = match p.value_type() {
            ValueType::Term => p.terms.iter().map(|t| (t.clone(), p.term_name(t, draft::language()))).collect(),
            _ => Vec::new(),
        };
        rows.push(Row {
            property: property.clone(),
            name,
            value: value.clone().unwrap_or_else(differ),
            by: same(saids.iter().map(|s| s.by.clone()).collect()).unwrap_or_default(),
            why: same(saids.iter().map(|s| s.why.clone()).collect()).unwrap_or_default(),
            detail: String::new(),
            raw: value.and(saids.first().map(|s| s.raw.clone())).unwrap_or_default(),
            supplied: same(records.iter().map(|r| r.properties.get(property).and_then(|vs| vs.iter().find(|(l, _)| *l == Layer::Supplied)).map_or_else(String::new, |(_, v)| draft::says(v, Some(p)))).collect()).filter(|v| !v.is_empty()),
            own: saids.iter().any(|s| s.own),
            terms,
            editable: p.value_type() != ValueType::Table,
            number: p.value_type() == ValueType::Number,
            unit: p.unit_for_people().to_owned(),
        });
    }
    let mut columns = BTreeMap::new();
    for record in records {
        for (name, value) in record.source_columns() {
            columns.entry(name).or_insert_with(Vec::new).push(value.as_str().map_or_else(|| value.to_string(), str::to_owned));
        }
    }
    for (name, values) in columns {
        let value = if values.len() == records.len() { same(values).unwrap_or_else(differ) } else { differ() };
        rows.push(Row {
            property: format!("source:{name}"), name: name.clone(), value,
            by: layer_word(Layer::Supplied).into(), why: tr("Kolom van de bron", "Source column").into(),
            detail: String::new(), raw: String::new(), supplied: None, own: false, terms: Vec::new(),
            editable: false, number: false, unit: String::new(),
        });
    }
    rows
}

fn day(text: &str) -> String {
    match chrono::NaiveDateTime::parse_from_str(text, "%Y-%m-%d %H:%M") {
        Ok(t) if draft::language() == "nl" => t.format("%d-%m-%Y %H:%M").to_string(),
        _ => text.to_string(),
    }
}

fn details(rows: &mut [Row], shown: &Json, kind: &Kind, r: &Record, source: &str) {
    for row in rows.iter_mut() {
        let said = if row.property == change::STATUS { &shown["status"] } else { &shown["properties"][&row.property] };
        let mut parts: Vec<String> = Vec::new();
        for s in said.as_array().into_iter().flatten() {
            let layer = [Layer::Supplied, Layer::Corrected, Layer::Designed].into_iter().find(|l| serde_json::to_value(l).ok().as_ref() == Some(&s["layer"]));
            let value = match (layer, row.property.as_str()) {
                (_, change::STATUS) => s["value"].as_str().unwrap_or_default().to_string(),
                (Some(l), p) => r.properties.get(p).and_then(|vs| vs.iter().find(|(at, _)| *at == l)).map(|(_, v)| draft::says(v, kind.property(p))).unwrap_or_default(),
                (None, _) => continue,
            };
            let who = if layer == Some(Layer::Supplied) { Some(source.to_string()).filter(|s| !s.is_empty()) } else { s["who"].as_str().map(str::to_string) };
            let said: Vec<String> = [who, s["when"].as_str().map(day)].into_iter().flatten().collect();
            let by = layer.map_or("", layer_word);
            parts.push(if said.is_empty() { format!("{by} {value}") } else { format!("{by} {value} ({})", said.join(", ")) });
        }
        row.detail = parts.join(" · ");
    }
}

fn history(shown: &Json) -> Vec<Step> {
    let mut steps: Vec<Step> = shown["history"].as_array().into_iter().flatten().map(|s| Step {
        change: s["change"].as_u64().unwrap_or(0) as u32,
        line: format!("{} · {} · {}", day(s["when"].as_str().unwrap_or_default()), s["who"].as_str().unwrap_or_default(), s["says"].as_str().unwrap_or_default()),
        mine: !s["says"].as_str().unwrap_or_default().starts_with(tr("geplaatst uit de bron", "placed from the source")),
    }).collect();
    steps.reverse();
    steps
}

fn quality_of(r: &Record) -> Result<Vec<String>, String> {
    let Some(origin) = &r.origin else { return Ok(Vec::new()) };
    let delivery = bridge::xrecords_read(&originals::path(&origin.delivery), &["HEADER"])?.into_iter().next().and_then(|(_, e)| originals::read_header(&e)).map(|h| h.quality).unwrap_or_default();
    let word = origin.quality.iter().filter(|w| !w.trim().is_empty()).map(|w| format!("{}: {w}", tr("Kwaliteit volgens leverancier", "Quality by the supplier")));
    let whole = (!delivery.is_empty()).then(|| format!("{}: {}", tr("Leverancier over de hele levering", "The supplier on the whole delivery"), delivery.join(" · ")));
    Ok(word.chain(whole).collect())
}

fn read(handles: &[Handle]) -> Result<Option<Chosen>, String> {
    if handles.is_empty() {
        return Ok(None);
    }
    let found = follow::things_at(&handles[..handles.len().min(MOST)])?;
    if found.is_empty() {
        return Ok(None);
    }
    let d = change::Drawing::read_with(Some(&found), found.len() == 1)?;
    let mut ids: Vec<Uuid> = found.into_iter().filter(|id| d.record(id).is_some()).collect();
    ids.sort();
    if ids.is_empty() {
        return Ok(None);
    }
    let kinds = d.kinds();
    let mut by_kind: BTreeMap<String, Vec<&Record>> = BTreeMap::new();
    for r in ids.iter().filter_map(|id| d.record(id)) {
        by_kind.entry(r.kind.clone()).or_default().push(r);
    }
    let named = |k: &str| kinds.get(k).map_or_else(|| k.to_string(), kind_name);
    let more = handles.len().saturating_sub(MOST);
    if let [(kind, list)] = by_kind.iter().collect::<Vec<_>>().as_slice() {
        let Some(k) = kinds.get(kind) else { return Ok(None) };
        if let ([id], [r]) = (ids.as_slice(), list.as_slice()) {
            let (shown, _) = change::show_in(&d, *id)?;
            let form = r.origin.as_ref().map(|o| o.form.split('@').next().unwrap_or_default().to_string()).unwrap_or_default();
            let here = r.origin.as_ref().and_then(|o| copies::form_here(&o.form, kinds).ok().flatten());
            let meaning = here.as_ref().zip(r.origin.as_ref()).and_then(|(f, o)| f.meaning(&o.layer));
            let mut rows = rows_of(k, list, &|p| meaning.is_none_or(|m| m.properties.contains_key(p)));
            let known = PANEL.lock().unwrap().present.iter().find(|p| p.form == form).map(|p| p.name.clone());
            let source = known.or_else(|| here.as_ref().map(|f| f.called(draft::language()).to_owned())).unwrap_or_default();
            details(&mut rows, &shown, k, r, &source);
            let quality = quality_of(r)?;
            let source = r.origin.as_ref().and_then(|o| o.source.clone()).unwrap_or_default();
            let title = format!("{} {source}", kind_name(k)).trim().to_string();
            let asked = shown["questions"].as_array().is_some_and(|q| !q.is_empty());
            return Ok(Some(Chosen { ids, title, rows, history: history(&shown), asked, more, quality }));
        }
        let title = format!("{} × {}", list.len(), kind_name(k));
        return Ok(Some(Chosen { ids, title, rows: rows_of(k, list, &|_| true), history: Vec::new(), asked: false, more, quality: Vec::new() }));
    }
    let title = by_kind.iter().map(|(k, list)| format!("{} × {}", list.len(), named(k))).collect::<Vec<_>>().join(", ");
    let all: Vec<&Record> = by_kind.values().flatten().copied().collect();
    Ok(Some(Chosen { ids, title, rows: vec![status_row(&all)], history: Vec::new(), asked: false, more, quality: Vec::new() }))
}

pub fn expect(panel: &mut Panel, property: &str, value: String, layer: Layer) {
    let Some(row) = panel.chosen.as_mut().and_then(|c| c.rows.iter_mut().find(|r| r.property == property)) else { return };
    row.value = value;
    row.by = layer_word(layer).into();
    row.why = row.by.clone();
    row.detail.clear();
    row.own = layer != Layer::Supplied;
}

pub fn ids(panel: &Panel) -> HashSet<Uuid> {
    panel.chosen.as_ref().map(|c| c.ids.iter().copied().collect()).unwrap_or_default()
}

pub fn row(panel: &Panel) -> Option<&Row> {
    panel.row.checked_sub(1).and_then(|r| panel.chosen.as_ref()?.rows.get(r))
}

pub fn raw_of(row: &Row, typed: &str) -> String {
    let typed = typed.trim();
    if !row.number {
        return typed.to_string();
    }
    let bare = typed.strip_suffix(row.unit.as_str()).filter(|_| !row.unit.is_empty()).unwrap_or(typed).trim();
    bare.replace(',', ".")
}
