use std::collections::{BTreeMap, HashSet};

use ocs_plugin_api::host::codec::{EntityType, Handle};
use ocs_plugin_api::host::XRecordEntry;
use uuid::Uuid;

use super::kinds::Kinds;
use super::record::Record;
use super::{copies, journal, originals, place};
use crate::bridge;
use crate::first_look::content_of;
use crate::lang::tr;
use crate::sources::near;

#[derive(Clone, Debug, Default)]
pub struct Present {
    pub form: String,
    pub name: String,
    pub attribution: String,
    pub added: &'static str,
    pub updated: String,
    pub reads_from: Vec<String>,
    pub count: usize,
    pub when: Option<String>,
    pub incomplete: usize,
    pub deliveries: Vec<Uuid>,
    pub changed: Vec<String>,
    pub bbox: Option<[f64; 4]>,
    pub left_out: BTreeMap<String, Vec<String>>,
    things: Vec<Uuid>,
    handles: Vec<Handle>,
}

fn path(parts: &[&str]) -> Vec<String> {
    parts.iter().map(|s| s.to_string()).collect()
}

fn language() -> &'static str {
    if crate::lang::current() == crate::lang::Lang::Nl { "nl" } else { "en" }
}

pub(crate) fn grow(bbox: &mut Option<[f64; 4]>, e: &EntityType) {
    let b = e.as_entity().bounding_box();
    if ![b.min.x, b.min.y, b.max.x, b.max.y].iter().all(|v| v.is_finite()) {
        return;
    }
    *bbox = Some(match *bbox {
        Some([a, c, d, f]) => [a.min(b.min.x), c.min(b.min.y), d.max(b.max.x), f.max(b.max.y)],
        None => [b.min.x, b.min.y, b.max.x, b.max.y],
    });
}

pub(super) fn delivery_list() -> Result<Vec<Uuid>, String> {
    Ok(bridge::xrecords_list(&path(place::DELIVERY_PATH))?
        .into_iter()
        .filter(|(n, _)| n.eq_ignore_ascii_case("LIST"))
        .flat_map(|(_, e)| e.into_iter().filter_map(|e| e.value.as_string().and_then(|s| Uuid::parse_str(s).ok())))
        .collect())
}

fn thing_name(kinds: &Kinds, r: &Record) -> String {
    let kind = kinds.get(&r.kind).map(|k| k.name.get(language()).or_else(|| k.name.get("en")).cloned().unwrap_or_else(|| k.kind.clone())).unwrap_or_else(|| r.kind.clone());
    match r.origin.as_ref().and_then(|o| o.source.clone()) {
        Some(source) => format!("{kind} {source}"),
        None => kind,
    }
}

pub struct Each {
    pub id: Uuid,
    pub form: String,
    pub name: String,
    pub changed: bool,
    pub bbox: Option<[f64; 4]>,
    pub handles: Vec<Handle>,
}

pub fn each_of(t: &super::reconcile::Thing, doc: &ocs_plugin_api::host::codec::CadDocument, kinds: &Kinds) -> Option<Each> {
    let r = t.record.as_ref()?;
    let form = r.origin.as_ref()?.form.split('@').next().unwrap_or_default().to_owned();
    let handle = |text: &String| u64::from_str_radix(text, 16).ok().map(Handle::from);
    let mut bbox = None;
    let mut handles = Vec::new();
    for h in t.parts.iter().filter_map(|p| handle(&p.handle)) {
        if let Some(e) = doc.get_entity(h) {
            grow(&mut bbox, e);
        }
        handles.push(h);
    }
    handles.extend(t.views.iter().filter_map(handle));
    Some(Each { id: t.id, form, name: thing_name(kinds, r), changed: super::update::the_users_work(t, r), bbox, handles })
}

pub fn grouped<'a>(all: impl Iterator<Item = &'a Each>) -> BTreeMap<String, Present> {
    let mut found: BTreeMap<String, Present> = BTreeMap::new();
    let mut changed: Vec<(&str, Uuid, &str)> = Vec::new();
    for each in all {
        let present = found.entry(each.form.clone()).or_insert_with(|| Present { form: each.form.clone(), ..Present::default() });
        present.handles.extend(&each.handles);
        present.things.push(each.id);
        if let Some([a, b, c, d]) = each.bbox {
            present.bbox = Some(match present.bbox {
                Some([x0, y0, x1, y1]) => [x0.min(a), y0.min(b), x1.max(c), y1.max(d)],
                None => [a, b, c, d],
            });
        }
        if each.changed {
            changed.push((&each.form, each.id, &each.name));
        }
    }
    changed.sort();
    for (form, _, name) in changed {
        if let Some(present) = found.get_mut(form) {
            present.changed.push(name.to_string());
        }
    }
    found
}

pub fn named(mut found: BTreeMap<String, Present>, kinds: &Kinds) -> Result<Vec<Present>, String> {
    for d in delivery_list()? {
        let Some(header) = bridge::xrecords_read(&originals::path(&d), &["HEADER"])?.into_iter().next().and_then(|(_, e)| originals::read_header(&e)) else { continue };
        let Some(present) = found.get_mut(header.form.split('@').next().unwrap_or_default()) else { continue };
        present.deliveries.push(d);
        if !header.complete {
            present.incomplete += 1;
        }
        if !header.left_out.is_empty() {
            let lines = present.left_out.entry(header.time.clone()).or_default();
            for line in &header.left_out {
                if !lines.contains(line) {
                    lines.push(line.clone());
                }
            }
        }
        if present.when.as_ref().is_none_or(|w| *w < header.time) {
            present.attribution = header.credit();
            present.updated = header.updated;
            present.when = Some(header.time);
        }
    }
    let mut out: Vec<Present> = found.into_values().collect();
    for present in &mut out {
        present.count = present.things.len();
        let form = copies::form_here(&present.form, kinds)?;
        present.name = form.as_ref().map_or_else(|| present.form.clone(), |f| f.called(language()).to_owned());
        if let Some(personal) = form.as_ref().filter(|f| f.personal) {
            present.added = if near::routes(personal).reader.is_some_and(|r| r.made_here) {
                tr("Door jou toegevoegd, niet door ons gecontroleerd.", "Added by you, not checked by us.")
            } else {
                tr("Niet uit onze lijst, niet door ons gecontroleerd.", "Not from our list, not checked by us.")
            };
            if personal.attribution.trim().is_empty() {
                present.attribution.clear();
            }
        }
        present.reads_from = form.filter(near::is_from_somebody_else).map(|form| near::hosts(&form).into_iter().collect()).unwrap_or_default();
    }
    out.sort_by(|a, b| b.when.cmp(&a.when).then_with(|| a.name.cmp(&b.name)));
    Ok(out)
}

pub fn zoom(present: &Present) -> Result<(), String> {
    zoom_to(present.bbox.ok_or_else(|| tr("geen vorm om op in te zoomen", "no shape to zoom to").to_string())?)
}

pub fn zoom_to([x0, y0, x1, y1]: [f64; 4]) -> Result<(), String> {
    let margin = ((x1 - x0).max(y1 - y0) * 0.05).max(1.0);
    bridge::zoom_window([x0 - margin, y0 - margin], [x1 + margin, y1 + margin])
}

impl Present {
    pub fn content(&self) -> Result<u64, String> {
        let mut things = self.things.clone();
        things.sort();
        content_of(&(&self.form, things, &self.deliveries, &self.changed))
    }
}

pub fn remove(present: &Present) -> Result<usize, String> {
    let label = tr("Open Infra: bron weghalen", "Open Infra: remove source");
    bridge::as_one_step(label, || {
        let removed = bridge::remove_entities(label, &present.handles)?;
        let gone: HashSet<&Uuid> = present.things.iter().collect();
        let mut j = journal::read(&bridge::xrecords_list(&path(journal::PATH))?)?;
        j.checkpoint.things.retain(|id, _| !gone.contains(id));
        let mut puts: Vec<(Vec<String>, String, Vec<XRecordEntry>)> = journal::buckets(&j.checkpoint, &present.things).into_iter().map(|(name, entries)| (path(journal::PATH), name, entries)).collect();
        let kept: Vec<XRecordEntry> = delivery_list()?.into_iter().filter(|d| !present.deliveries.contains(d)).map(|d| XRecordEntry::string(1, d.to_string())).collect();
        puts.push((path(place::DELIVERY_PATH), "LIST".into(), kept));
        bridge::xrecords_put(puts)?;
        for d in &present.deliveries {
            let store = originals::path(d);
            bridge::xrecords_delete(&store, &bridge::xrecord_names(&store))?;
        }
        Ok(removed)
    })
}
