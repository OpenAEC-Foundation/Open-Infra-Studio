use std::collections::{BTreeMap, HashMap};

use ocs_plugin_api::host::codec::{CadDocument, EntityType, Handle};
use ocs_plugin_api::host::{ExtendedDataRecord, XDataValue};
use uuid::Uuid;

pub const APP: &str = "OPENINFRA_ID";
pub const VIEW_APP: &str = "OPENINFRA_VIEW";
pub const DRAWING_RECORD: &str = "DRAWING";

const ID: &str = "oi.id";
const PART: &str = "oi.part";
const FROM: &str = "oi.from";
const SRC: &str = "oi.src";
const RING: &str = "oi.ring";
const PATH: &str = "oi.path";
const VIEW: &str = "oi.view";
const VIEW_RECORD: &str = "oi.record";
const AT: &str = "oi.at";
const OF: &str = "oi.of";
const FACTS: &str = "oi.facts";
const WORDS: &str = "oi.words";
const HAND: &str = "oi.hand";
const IFC_SOURCE: &str = "OPENAEC_IFC_SOURCE";
const TERRAIN_ID: &str = "oi.terrain.v1.id";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Identity {
    pub object: Uuid,
    pub part: u32,
    pub state: State,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Stored,
    Legacy,
    Copy(Uuid),
    Derived,
}

impl Identity {
    pub fn element(&self) -> Uuid {
        if self.part == 0 { self.object } else { derive(self.object, &format!("part:{}", self.part)) }
    }

    pub fn record(&self) -> ExtendedDataRecord {
        self.record_from(None)
    }

    fn record_from(&self, source: Option<&str>) -> ExtendedDataRecord {
        let mut r = ExtendedDataRecord::new(APP);
        r.add_value(XDataValue::String(format!("{ID}={}", self.object)));
        if self.part != 0 {
            r.add_value(XDataValue::String(format!("{PART}={}", self.part)));
        }
        if let State::Copy(from) = self.state {
            r.add_value(XDataValue::String(format!("{FROM}={from}")));
        }
        if let Some(source) = source {
            r.add_value(XDataValue::String(format!("{SRC}={source}")));
        }
        r
    }
}

pub fn from_source(source: &str) -> Uuid {
    let s = source.trim();
    let bare = s.strip_prefix("urn:uuid:").unwrap_or(s);
    if let Ok(id) = Uuid::parse_str(bare) {
        return id;
    }
    if let Some(b) = crate::ifc::step::expand(s) {
        return Uuid::from_bytes(b);
    }
    derive(derive(Uuid::nil(), SRC), s)
}

pub fn kept(object: Uuid, source: Option<&str>) -> ExtendedDataRecord {
    Identity { object, part: 0, state: State::Stored }.record_from(source)
}

pub fn thing_part(object: Uuid, part: u32, ring: Option<crate::things::shape::Ring>, path: bool) -> ExtendedDataRecord {
    let mut r = Identity { object, part, state: State::Stored }.record();
    match ring {
        Some(crate::things::shape::Ring::Outer) => r.add_value(XDataValue::String(format!("{RING}=outer"))),
        Some(crate::things::shape::Ring::Hole(of)) => r.add_value(XDataValue::String(format!("{RING}=hole:{of}"))),
        None => {}
    }
    if path {
        r.add_value(XDataValue::String(format!("{PATH}=1")));
    }
    r
}

pub(crate) fn join_ring(e: &mut EntityType, of: Option<(Uuid, u32)>, nth: u32) -> (Uuid, u32) {
    const ADDED_HOLES: u32 = 1000;
    let (object, part) = stored(e).unwrap_or_else(|| match of {
        Some((object, outer)) => (object, (outer + 1) * ADDED_HOLES + nth),
        None => (Uuid::new_v4(), 0),
    });
    if ring_of(e).is_none() {
        let mut r = e.common().extended_data.get_record(APP).cloned().unwrap_or_else(|| Identity { object, part, state: State::Stored }.record());
        let ring = of.map_or_else(|| format!("{RING}=outer"), |(_, outer)| format!("{RING}=hole:{outer}"));
        r.add_value(XDataValue::String(ring));
        e.common_mut().extended_data.upsert_record(r);
    }
    (object, part)
}

pub fn thing_view(object: Uuid, tag: &str, record: Uuid) -> ExtendedDataRecord {
    let mut r = ExtendedDataRecord::new(VIEW_APP);
    r.add_value(XDataValue::String(format!("{ID}={object}")));
    r.add_value(XDataValue::String(format!("{VIEW}={tag}")));
    r.add_value(XDataValue::String(format!("{VIEW_RECORD}={record}")));
    r
}

pub struct Marks {
    pub at: [f64; 2],
    pub of: [f64; 2],
    pub hand: bool,
}

pub fn label_view(object: Uuid, record: Uuid, marks: &Marks) -> ExtendedDataRecord {
    let mut r = thing_view(object, "label", record);
    r.add_value(XDataValue::String(format!("{AT}={},{}", marks.at[0], marks.at[1])));
    r.add_value(XDataValue::String(format!("{OF}={},{}", marks.of[0], marks.of[1])));
    if marks.hand {
        r.add_value(XDataValue::String(format!("{HAND}=1")));
    }
    r
}

fn view_tie(e: &EntityType) -> Option<&ExtendedDataRecord> {
    let data = &e.common().extended_data;
    data.get_record(VIEW_APP).or_else(|| data.get_record(APP).filter(|r| field(r, VIEW).is_some()))
}

pub fn view_says<'a>(e: &'a EntityType, key: &str) -> Option<&'a str> {
    field(view_tie(e)?, key)
}

pub fn view_says_now(e: &mut EntityType, key: &str, told: &str) {
    let Some(mut tie) = view_tie(e).cloned() else { return };
    let of_key = |v: &XDataValue| matches!(v, XDataValue::String(s) if s.split_once('=').is_some_and(|(k, _)| k == key));
    tie.values.retain(|v| !of_key(v));
    tie.add_value(XDataValue::String(format!("{key}={told}")));
    e.common_mut().extended_data.upsert_record(tie);
}

pub fn dress_as_view(e: &mut EntityType, made: &EntityType) {
    if let Some(tie) = view_tie(made) {
        e.common_mut().extended_data.upsert_record(tie.clone());
    }
}

pub fn marks_of(e: &EntityType) -> Option<Marks> {
    let r = view_tie(e)?;
    let point = |key: &str| -> Option<[f64; 2]> {
        let (x, y) = field(r, key)?.split_once(',')?;
        Some([x.parse().ok()?, y.parse().ok()?])
    };
    Some(Marks { at: point(AT)?, of: point(OF)?, hand: field(r, HAND) == Some("1") })
}

pub fn renamed(e: &mut EntityType, object: Uuid) {
    for app in [APP, VIEW_APP] {
        let Some(r) = e.common().extended_data.get_record(app) else { continue };
        let mut n = ExtendedDataRecord::new(app);
        for v in &r.values {
            match v {
                XDataValue::String(s) if s.starts_with(&format!("{FROM}=")) => {}
                XDataValue::String(s) if s.starts_with(&format!("{ID}=")) => n.add_value(XDataValue::String(format!("{ID}={object}"))),
                v => n.add_value(v.clone()),
            }
        }
        e.common_mut().extended_data.upsert_record(n);
    }
}

pub fn copied_from(e: &EntityType) -> Option<Uuid> {
    Uuid::parse_str(field(e.common().extended_data.get_record(APP)?, FROM)?).ok()
}

pub fn print(e: &EntityType) -> u64 {
    hash(&view_tie(e).or_else(|| e.common().extended_data.get_record(APP)).map(|r| format!("{:?}", r.values)).unwrap_or_default())
}

pub fn hash(text: &str) -> u64 {
    text.bytes().fold(0xcbf2_9ce4_8422_2325, |h, b| (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3))
}

fn state(e: &mut EntityType, what: &str, print: u64) {
    let Some(mut r) = view_tie(e).cloned() else { return };
    r.add_value(XDataValue::String(format!("{what}={print:016x}")));
    e.common_mut().extended_data.upsert_record(r);
}

fn stated(e: &EntityType, what: &str) -> Option<u64> {
    u64::from_str_radix(field(view_tie(e)?, what)?, 16).ok()
}

pub fn state_facts(e: &mut EntityType, facts: u64) {
    state(e, FACTS, facts);
}

pub fn facts_of(e: &EntityType) -> Option<u64> {
    stated(e, FACTS)
}

pub fn state_words(e: &mut EntityType, words: u64) {
    state(e, WORDS, words);
}

pub fn words_of(e: &EntityType) -> Option<u64> {
    stated(e, WORDS)
}

pub fn mark_copied(e: &mut EntityType, from: Uuid) {
    let Some(r) = e.common().extended_data.get_record(APP) else { return };
    let mut n = r.clone();
    n.add_value(XDataValue::String(format!("{FROM}={from}")));
    e.common_mut().extended_data.upsert_record(n);
}

pub fn view_record_of(e: &EntityType) -> Option<Uuid> {
    Uuid::parse_str(field(view_tie(e)?, VIEW_RECORD)?).ok()
}

fn field<'a>(r: &'a ExtendedDataRecord, key: &str) -> Option<&'a str> {
    r.values.iter().find_map(|v| match v {
        XDataValue::String(s) => s.split_once('=').filter(|(k, _)| *k == key).map(|(_, v)| v.trim()),
        _ => None,
    })
}

pub fn ring_of(e: &EntityType) -> Option<crate::things::shape::Ring> {
    let v = field(e.common().extended_data.get_record(APP)?, RING)?;
    match v.split_once(':') {
        None if v == "outer" => Some(crate::things::shape::Ring::Outer),
        Some(("hole", of)) => of.parse().ok().map(crate::things::shape::Ring::Hole),
        _ => None,
    }
}

pub fn view_of(e: &EntityType) -> Option<(Uuid, String)> {
    let r = view_tie(e)?;
    let tag = field(r, VIEW)?;
    Some((Uuid::parse_str(field(r, ID)?).ok()?, tag.to_string()))
}

pub fn part_of(e: &EntityType) -> Option<(Uuid, u32)> {
    stored(e)
}

fn fragment(e: &EntityType) -> bool {
    crate::things::shape::is_fragment(e) && crate::things::record::carried_by(e) && e.common().extended_data.get_record(APP).is_some_and(|r| field(r, RING).is_some() || field(r, PATH).is_some())
}

pub fn imported(object: Uuid, part: u32, source: Option<&str>) -> ExtendedDataRecord {
    Identity { object, part, state: State::Stored }.record_from(source.map(str::trim))
}

pub struct Identities {
    drawing: Uuid,
    of: HashMap<Handle, (Identity, usize)>,
    instances: Vec<Vec<Handle>>,
    made: std::collections::HashSet<Handle>,
    sources: HashMap<Uuid, String>,
    exploded: std::collections::HashSet<Handle>,
}

impl Identities {
    pub fn read(doc: &CadDocument, drawing: Uuid) -> Self {
        let mut by_id: HashMap<Uuid, Vec<(Handle, Option<u32>, bool)>> = HashMap::new();
        let mut made = std::collections::HashSet::new();
        let mut plain = Vec::new();
        let mut sources = HashMap::new();
        let mut fragments: HashMap<(Uuid, u32), Vec<Handle>> = HashMap::new();
        for e in doc.entities() {
            let h = e.common().handle;
            if h.is_null() {
                continue;
            }
            if let Some(source) = source_of(e) {
                let id = from_source(&source);
                if stored(e).is_none_or(|(own, _)| own == id) {
                    sources.entry(id).or_insert(source);
                }
            }
            let data = e.common().extended_data.get_record(crate::bridge::XDATA_APP).is_some();
            match stored(e).map(|(id, part)| (id, Some(part), true)).or_else(|| legacy(e, drawing).map(|(id, part)| (id, part, false))) {
                Some((id, part, own)) => {
                    made.insert(h);
                    if let (true, Some(p)) = (own && fragment(e), part) {
                        let pieces = fragments.entry((id, p)).or_default();
                        pieces.push(h);
                        if pieces.len() > 1 {
                            continue;
                        }
                    }
                    by_id.entry(id).or_default().push((h, part, own));
                }
                None => {
                    if data {
                        made.insert(h);
                    }
                    plain.push(h);
                }
            }
        }
        let imported = crate::bridge::drawn_by_an_import(doc);
        let mut of = HashMap::new();
        let mut instances: Vec<Vec<Handle>> = Vec::new();
        for (id, mut members) in by_id {
            members.sort_by_key(|m| (!imported.contains(&m.0), m.0.value()));
            let members: Vec<(Handle, u32, bool)> = members.iter().enumerate().map(|(rank, (h, part, own))| (*h, part.unwrap_or(rank as u32), *own)).collect();
            let of_the_import = members.partition_point(|m| imported.contains(&m.0));
            let copied = {
                let (drawn, others) = members.split_at(of_the_import);
                others.iter().any(|m| drawn.iter().any(|own| own.1 == m.1)).then_some(of_the_import)
            };
            let mut runs: Vec<Vec<(Handle, u32, bool)>> = Vec::new();
            let mut parts = std::collections::HashSet::new();
            for (at, m) in members.into_iter().enumerate() {
                match runs.last_mut() {
                    Some(run) if copied != Some(at) && parts.insert(m.1) => run.push(m),
                    _ => {
                        parts = std::collections::HashSet::from([m.1]);
                        runs.push(vec![m]);
                    }
                }
            }
            let original: HashMap<u32, [f64; 3]> = runs.first().into_iter().flatten().filter_map(|m| Some((m.1, anchor(doc.get_entity(m.0)?)))).collect();
            let mut split = runs.drain(..1.min(runs.len())).collect::<Vec<_>>();
            for run in runs {
                let mut copies: Vec<Vec<(Handle, u32, bool)>> = Vec::new();
                for m in run {
                    let at = |m: &(Handle, u32, bool)| Some((original.get(&m.1).copied()?, anchor(doc.get_entity(m.0)?)));
                    let fits = |copy: &Vec<(Handle, u32, bool)>| {
                        copy.iter().all(|c| match (at(&m), at(c)) {
                            (Some((p, q)), Some((pc, qc))) => {
                                let (before, after) = (dist(p, pc), dist(q, qc));
                                (before - after).abs() <= 1e-6 * before.max(1.0) || touch(doc, m.0, c.0)
                            }
                            _ => true,
                        })
                    };
                    match copies.iter_mut().find(|c| fits(c)) {
                        Some(copy) => copy.push(m),
                        None => copies.push(vec![m]),
                    }
                }
                split.extend(copies);
            }
            for (n, run) in split.into_iter().enumerate() {
                let first = n == 0;
                let object = if first { id } else { copy_of(id, run[0].0) };
                let at = instances.len();
                for &(h, part, own) in &run {
                    let state = match (first, own) {
                        (true, true) => State::Stored,
                        (true, false) => State::Legacy,
                        (false, _) => State::Copy(id),
                    };
                    of.insert(h, (Identity { object, part, state }, at));
                }
                instances.push(run.iter().map(|m| m.0).collect());
            }
        }
        let mut exploded = std::collections::HashSet::new();
        for pieces in fragments.into_values() {
            exploded.extend(pieces.iter().copied());
            let Some(&(identity, at)) = of.get(&pieces[0]) else { continue };
            for &h in &pieces[1..] {
                of.insert(h, (identity, at));
                instances[at].push(h);
            }
        }
        for h in plain {
            of.insert(h, (derived(drawing, h), instances.len()));
            instances.push(vec![h]);
        }
        Identities { drawing, of, instances, made, sources, exploded }
    }

    pub fn exploded(&self, h: Handle) -> bool {
        self.exploded.contains(&h)
    }

    pub fn instance(&self, h: Handle) -> &[Handle] {
        self.of.get(&h).map(|(_, at)| self.instances[*at].as_slice()).unwrap_or_default()
    }

    pub fn drawing(&self) -> Uuid {
        self.drawing
    }

    pub fn adopt(&mut self, h: Handle, object: Uuid) {
        if let Some((id, _)) = self.of.get_mut(&h) {
            if id.state == State::Derived {
                *id = Identity { object, part: h.value() as u32, state: State::Derived };
            }
        }
    }

    pub fn source(&self, h: Handle) -> Option<&str> {
        let id = self.get(h);
        matches!(id.state, State::Stored | State::Legacy).then(|| self.sources.get(&id.object).map(String::as_str)).flatten()
    }

    pub fn holders(&self) -> HashMap<Uuid, Vec<Handle>> {
        let mut out: HashMap<Uuid, Vec<Handle>> = HashMap::new();
        for (h, (id, _)) in &self.of {
            if matches!(id.state, State::Stored | State::Legacy) {
                out.entry(id.object).or_default().push(*h);
            }
        }
        out
    }

    pub fn get(&self, h: Handle) -> Identity {
        self.of.get(&h).map(|(id, _)| *id).unwrap_or_else(|| derived(self.drawing, h))
    }

    pub fn stamps(&self, handles: impl IntoIterator<Item = Handle>) -> Vec<(Handle, ExtendedDataRecord)> {
        let mut out = BTreeMap::new();
        for h in handles {
            let Some((id, at)) = self.of.get(&h) else { continue };
            if id.state == State::Stored {
                continue;
            }
            for m in &self.instances[*at] {
                if self.made.contains(m) {
                    out.entry(m.value()).or_insert_with(|| (*m, self.get(*m).record()));
                }
            }
        }
        out.into_values().collect()
    }
}

fn anchor(e: &EntityType) -> [f64; 3] {
    if let EntityType::Mesh(m) = e {
        if !m.vertices.is_empty() {
            let n = m.vertices.len() as f64;
            let s = m.vertices.iter().fold([0.0; 3], |s, v| [s[0] + v.x, s[1] + v.y, s[2] + v.z]);
            return s.map(|c| c / n);
        }
    }
    let b = e.as_entity().bounding_box();
    [(b.min.x + b.max.x) / 2.0, (b.min.y + b.max.y) / 2.0, (b.min.z + b.max.z) / 2.0]
}

fn touch(doc: &CadDocument, a: Handle, b: Handle) -> bool {
    let bounds = |h: Handle| doc.get_entity(h).map(|e| e.as_entity().bounding_box());
    bounds(a).zip(bounds(b)).is_some_and(|(a, b)| a.min.x <= b.max.x && b.min.x <= a.max.x && a.min.y <= b.max.y && b.min.y <= a.max.y)
}

fn dist(a: [f64; 3], b: [f64; 3]) -> f64 {
    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt()
}

fn derived(drawing: Uuid, h: Handle) -> Identity {
    Identity { object: derive(drawing, &handle_text(h)), part: 0, state: State::Derived }
}

pub(crate) fn copy_of(object: Uuid, first: Handle) -> Uuid {
    derive(object, &handle_text(first))
}

fn handle_text(h: Handle) -> String {
    format!("{:X}", h.value())
}

pub(crate) fn stored_id(e: &EntityType) -> Option<Uuid> {
    stored(e).map(|(id, _)| id)
}

fn stored(e: &EntityType) -> Option<(Uuid, u32)> {
    if view_tie(e).is_some() {
        return None;
    }
    stored_in(e.common().extended_data.get_record(APP)?)
}

fn stored_in(r: &ExtendedDataRecord) -> Option<(Uuid, u32)> {
    if field(r, VIEW).is_some() {
        return None;
    }
    let mut id = None;
    let mut part = 0;
    for v in &r.values {
        let XDataValue::String(s) = v else { continue };
        match s.split_once('=') {
            Some((ID, v)) => id = Uuid::parse_str(v.trim()).ok(),
            Some((PART, v)) => part = v.trim().parse().unwrap_or(0),
            _ => {}
        }
    }
    id.map(|id| (id, part))
}

fn source_in(r: &ExtendedDataRecord) -> Option<String> {
    r.values.iter().find_map(|v| match v {
        XDataValue::String(s) => s.strip_prefix(SRC).and_then(|v| v.strip_prefix('=')).map(|v| v.trim().to_string()).filter(|v| !v.is_empty()),
        _ => None,
    })
}

pub(crate) fn source_of(e: &EntityType) -> Option<String> {
    let data = &e.common().extended_data;
    if let Some(source) = data.get_record(APP).and_then(source_in) {
        return Some(source);
    }
    let r = data.get_record(IFC_SOURCE)?;
    let mut strings = r.values.iter().filter_map(|v| match v {
        XDataValue::String(s) => Some(s.as_str()),
        _ => None,
    });
    if strings.next() != Some("v1") {
        return None;
    }
    let ids: Vec<&str> = strings.filter_map(|s| s.strip_prefix("ifc=")).filter_map(|v| v.splitn(3, '|').nth(2)).collect();
    match ids.as_slice() {
        [id] if crate::ifc::step::expand(id).is_some() => Some(id.to_string()),
        _ => None,
    }
}

fn legacy(e: &EntityType, drawing: Uuid) -> Option<(Uuid, Option<u32>)> {
    if let Some(id) = crate::object_data::value(e, TERRAIN_ID).and_then(|v| Uuid::parse_str(v.trim()).ok()) {
        return Some((id, None));
    }
    if e.common().extended_data.get_record(APP).is_none() {
        if let Some(source) = source_of(e) {
            return Some((from_source(&source), None));
        }
    }
    let instance = crate::object_data::value(e, "infra_instance")?;
    let part = crate::object_data::value(e, "infra_part").and_then(|p| p.trim().parse().ok());
    Some((derive(drawing, &format!("infra_instance:{instance}")), part))
}

pub fn derive(namespace: Uuid, name: &str) -> Uuid {
    let mut ctx = ring::digest::Context::new(&ring::digest::SHA1_FOR_LEGACY_USE_ONLY);
    ctx.update(namespace.as_bytes());
    ctx.update(name.as_bytes());
    let digest = ctx.finish();
    let mut b = [0u8; 16];
    b.copy_from_slice(&digest.as_ref()[..16]);
    b[6] = (b[6] & 0x0f) | 0x50;
    b[8] = (b[8] & 0x3f) | 0x80;
    Uuid::from_bytes(b)
}

pub fn drawing_of(doc: &CadDocument) -> Option<Uuid> {
    use ocs_plugin_api::host::codec::objects::{ObjectType, XRecordValue};
    doc.objects.values().find_map(|o| match o {
        ObjectType::XRecord(x) if x.name == DRAWING_RECORD => x.entries.iter().find_map(|e| match &e.value {
            XRecordValue::String(s) => Uuid::parse_str(s.trim()).ok(),
            _ => None,
        }),
        _ => None,
    })
}

fn one_object(data: &ExtendedDataRecord) -> (Option<Uuid>, Described, String) {
    let field = |key: &str| {
        data.values.iter().rev().find_map(|v| match v {
            XDataValue::String(s) => s.split_once('=').filter(|(k, _)| *k == key).map(|(_, v)| v.trim().to_string()),
            _ => None,
        })
    };
    let terrain = field(TERRAIN_ID).and_then(|v| Uuid::parse_str(&v).ok());
    let what = Described::of(data);
    let key = match (terrain, field("infra_instance")) {
        (Some(t), _) => format!("terrain:{t}"),
        (None, Some(instance)) => format!("infra:{instance}"),
        (None, None) => what.record.clone(),
    };
    (terrain, what, key)
}

pub fn join_standing<'a>(entities: &mut [EntityType], standing: &[Option<&EntityType>], in_drawing: impl Iterator<Item = &'a EntityType>) {
    let key = |e: &EntityType| {
        let data = e.common().extended_data.get_record(crate::bridge::XDATA_APP)?;
        crate::bridge::object_key(data)?;
        Some(one_object(data).2)
    };
    let object_of: HashMap<String, Uuid> = entities.iter().zip(standing).filter_map(|(e, now)| Some((key(e)?, stored_id((*now)?)?))).collect();
    let mut last_part: HashMap<Uuid, u32> = HashMap::new();
    for (object, part) in in_drawing.filter_map(stored) {
        last_part.entry(object).and_modify(|last| *last = part.max(*last)).or_insert(part);
    }
    for e in entities.iter_mut().zip(standing).filter(|(e, now)| now.is_none() && e.common().extended_data.get_record(APP).is_none()).map(|(e, _)| e) {
        let Some(object) = key(e).and_then(|key| object_of.get(&key).copied()) else { continue };
        let part = last_part.entry(object).and_modify(|last| *last += 1).or_insert(1);
        e.common_mut().extended_data.add_record(Identity { object, part: *part, state: State::Stored }.record());
    }
}

pub fn stamp_new(entities: &mut [EntityType]) -> Stamped {
    let mut keys: HashMap<String, usize> = HashMap::new();
    let mut objects: Vec<(Option<Uuid>, Described, Vec<usize>)> = Vec::new();
    let mut carried = Vec::new();
    for (i, e) in entities.iter().enumerate() {
        if let Some(record) = e.common().extended_data.get_record(APP) {
            if let Some((id, part)) = stored_in(record) {
                carried.push((id, i, part));
            }
            continue;
        }
        let Some(data) = e.common().extended_data.get_record(crate::bridge::XDATA_APP) else { continue };
        let (terrain, what, key) = one_object(data);
        let at = *keys.entry(key).or_insert_with(|| {
            objects.push((terrain, what, Vec::new()));
            objects.len() - 1
        });
        objects[at].2.push(i);
    }
    let continued = LINEAGE.with(|l| {
        let mut l = l.borrow_mut();
        let Some(l) = l.as_mut() else { return HashMap::new() };
        l.taken.extend(carried.iter().map(|c| c.0).chain(objects.iter().filter_map(|o| o.0)));
        l.retired.retain(|r| !l.taken.contains(&r.id));
        let open: Vec<usize> = (0..objects.len()).filter(|&o| objects[o].0.is_none()).collect();
        let new: Vec<&Described> = open.iter().map(|&o| &objects[o].1).collect();
        let pairs = pair(&l.retired, &new);
        let ids: Vec<(usize, (Uuid, Option<String>))> = pairs.iter().map(|&(n, o)| (open[n], (l.retired[o].id, l.retired[o].source.clone()))).collect();
        l.taken.extend(ids.iter().map(|x| x.1 .0));
        drop_at(&mut l.retired, pairs.iter().map(|p| p.1));
        ids.into_iter().collect()
    });
    let mut stamped = Stamped { fresh: Vec::new(), continued: carried };
    for (o, (terrain, what, members)) in objects.into_iter().enumerate() {
        let (object, source) = match (terrain, continued.get(&o)) {
            (Some(t), _) => (t, None),
            (None, Some((id, source))) => (*id, source.as_deref()),
            (None, None) => (Uuid::new_v4(), None),
        };
        let mut parts = Vec::with_capacity(members.len());
        for (part, &i) in members.iter().enumerate() {
            let identity = Identity { object, part: part as u32, state: State::Stored };
            let record = identity.record_from(source);
            entities[i].common_mut().extended_data.add_record(record);
            parts.push((i, part as u32));
        }
        if terrain.is_some() || continued.contains_key(&o) {
            stamped.continued.extend(parts.into_iter().map(|(i, part)| (object, i, part)));
        } else {
            stamped.fresh.push((what, parts));
        }
    }
    stamped
}

pub struct Stamped {
    fresh: Vec<(Described, Vec<(usize, u32)>)>,
    continued: Vec<(Uuid, usize, u32)>,
}

impl Stamped {
    pub fn written(self, handles: &[Handle]) {
        LINEAGE.with(|l| {
            if let Some(l) = l.borrow_mut().as_mut() {
                for (id, i, part) in self.continued {
                    if let (Some(copies), Some(&h)) = (l.lent.get_mut(&id), handles.get(i)) {
                        copies.push((h, part));
                    }
                }
                for (what, parts) in self.fresh {
                    let parts: Vec<(Handle, u32)> = parts.into_iter().filter_map(|(i, part)| handles.get(i).map(|h| (*h, part))).collect();
                    if !parts.is_empty() {
                        l.fresh.push(Fresh { what, parts });
                    }
                }
            }
        });
    }
}

pub fn register(handle: Handle, record: ExtendedDataRecord) {
    if !handle.is_null() {
        crate::bridge::register_object_data(handle, record);
    }
}

const NAMING: &[&str] = &["rol", "deel", "onderdeel", "oppervlak", "put", "van", "naar", "lijnnummer", "puntnummer", "naam"];

#[derive(Clone, Debug, PartialEq, Eq)]
struct Described {
    record: String,
    name: String,
    naming: String,
    key: Option<crate::bridge::ObjectKey>,
    ids: Vec<(&'static str, String)>,
}

impl Described {
    fn of(data: &ExtendedDataRecord) -> Described {
        let object = match data.values.first() {
            Some(XDataValue::String(s)) => s.split_once('=').map_or("", |(k, _)| k),
            _ => "",
        };
        let values: Vec<String> = data
            .values
            .iter()
            .map(|v| match v {
                XDataValue::String(s) => match s.split_once('=') {
                    Some((k, v)) => format!("{k}={}", crate::lang::stored_name(object, k, v)),
                    None => s.clone(),
                },
                other => format!("{other:?}"),
            })
            .collect();
        let names = |v: &&String| v.split_once('=').is_some_and(|(k, _)| NAMING.contains(&k) && (object, k) != ("grading", "naar"));
        let together = |told: Vec<&String>| told.into_iter().map(String::as_str).collect::<Vec<_>>().join("\u{1f}");
        Described {
            name: together(values.iter().take(1).chain(values.iter().skip(1).filter(names)).collect()),
            naming: together(values.iter().filter(names).collect()),
            record: values.join("\u{1f}"),
            key: crate::bridge::object_key(data),
            ids: crate::bridge::object_ids(data),
        }
    }

    fn has_an_id_of(&self, other: &Described) -> bool {
        self.ids.iter().find_map(|(key, id)| other.ids.iter().find(|(theirs, _)| theirs == key).map(|(_, theirs)| theirs == id)).unwrap_or(true)
    }
}

fn pair(old: &[Retired], new: &[&Described]) -> Vec<(usize, usize)> {
    type Called<'a> = (Option<&'a crate::bridge::ObjectKey>, &'a str);
    let mut by_record: HashMap<&str, std::collections::VecDeque<usize>> = HashMap::new();
    for (o, r) in old.iter().enumerate() {
        by_record.entry(r.what.record.as_str()).or_default().push_back(o);
    }
    let mut old_free = vec![true; old.len()];
    let mut new_free = vec![true; new.len()];
    let mut out = Vec::new();
    for n in 0..new.len() {
        if let Some(o) = by_record.get_mut(new[n].record.as_str()).and_then(|q| q.pop_front()) {
            old_free[o] = false;
            new_free[n] = false;
            out.push((n, o));
        }
    }
    let by_the_source: fn(&Described) -> Option<Called> = |what| Some((Some(what.key.as_ref()?), ""));
    let by_the_source_and_name: fn(&Described) -> Option<Called> = |what| Some((Some(what.key.as_ref()?), what.naming.as_str()));
    let by_name: fn(&Described) -> Option<Called> = |what| Some((None, what.name.as_str()));
    for called in [by_the_source, by_the_source_and_name, by_name] {
        let mut olds: HashMap<Called, Vec<usize>> = HashMap::new();
        for (name, o) in (0..old.len()).filter(|&o| old_free[o] && old[o].gone).filter_map(|o| Some((called(&old[o].what)?, o))) {
            olds.entry(name).or_default().push(o);
        }
        let mut news: HashMap<Called, Vec<usize>> = HashMap::new();
        for (name, n) in (0..new.len()).filter(|&n| new_free[n]).filter_map(|n| Some((called(new[n])?, n))) {
            news.entry(name).or_default().push(n);
        }
        for (name, news) in news {
            let ([n], Some([o])) = (news.as_slice(), olds.get(&name).map(Vec::as_slice)) else { continue };
            if new[*n].has_an_id_of(&old[*o].what) {
                (old_free[*o], new_free[*n]) = (false, false);
                out.push((*n, *o));
            }
        }
    }
    out
}

fn drop_at<T>(items: &mut Vec<T>, at: impl IntoIterator<Item = usize>) {
    let gone: std::collections::HashSet<usize> = at.into_iter().collect();
    let mut i = 0;
    items.retain(|_| {
        i += 1;
        !gone.contains(&(i - 1))
    });
}

#[derive(Default)]
struct Lineage {
    retired: Vec<Retired>,
    fresh: Vec<Fresh>,
    taken: std::collections::HashSet<Uuid>,
    lent: HashMap<Uuid, Vec<(Handle, u32)>>,
}

struct Fresh {
    what: Described,
    parts: Vec<(Handle, u32)>,
}

struct Retired {
    id: Uuid,
    source: Option<String>,
    what: Described,
    gone: bool,
}

thread_local! {
    static LINEAGE: std::cell::RefCell<Option<Lineage>> = const { std::cell::RefCell::new(None) };
}

pub fn in_command<R>(f: impl FnOnce() -> R) -> R {
    struct Restore(Option<Option<Lineage>>);
    impl Drop for Restore {
        fn drop(&mut self) {
            let outer = self.0.take().flatten();
            LINEAGE.with(|l| *l.borrow_mut() = outer);
        }
    }
    let outer = LINEAGE.with(|l| l.replace(Some(Lineage::default())));
    let _restore = Restore(Some(outer));
    f()
}

pub fn taken_back(handles: &[Handle]) {
    LINEAGE.with(|l| {
        let mut l = l.borrow_mut();
        let Some(l) = l.as_mut() else { return };
        let gone: std::collections::HashSet<Handle> = handles.iter().copied().collect();
        l.lent.values_mut().chain(l.fresh.iter_mut().map(|f| &mut f.parts)).for_each(|parts| parts.retain(|(h, _)| !gone.contains(h)));
        l.fresh.retain(|f| !f.parts.is_empty());
    });
}

pub struct Retiring(Vec<Leaving>);

impl Retiring {
    pub fn read(handles: &[Handle]) -> Retiring {
        if handles.is_empty() || LINEAGE.with(|l| l.borrow().is_none()) {
            return Retiring(Vec::new());
        }
        let mut out = Vec::new();
        for (&h, records) in handles.iter().zip(records_of(handles)) {
            let Some((identity, data)) = records else { continue };
            out.extend(leaving(h, &identity, data.as_ref()));
        }
        Retiring(out)
    }

    pub fn of(entities: &[EntityType]) -> Retiring {
        let records = |e: &EntityType| {
            let c = e.common();
            leaving(c.handle, c.extended_data.get_record(APP)?, c.extended_data.get_record(crate::bridge::XDATA_APP))
        };
        Retiring(entities.iter().filter_map(records).collect())
    }

    pub fn announce(&self) {
        self.lend(true);
    }

    pub fn announce_same_only(&self) {
        self.lend(false);
    }

    fn lend(&self, gone: bool) {
        LINEAGE.with(|l| {
            if let Some(l) = l.borrow_mut().as_mut() {
                for (_, id, ..) in &self.0 {
                    l.lent.entry(*id).or_default();
                }
                retire(l, self.0.iter(), gone);
            }
        });
    }

    pub fn done(self, removed: impl IntoIterator<Item = Handle>) {
        if self.0.is_empty() {
            return;
        }
        let removed: std::collections::HashSet<Handle> = removed.into_iter().collect();
        let mut rewrites = Vec::new();
        LINEAGE.with(|l| {
            let mut l = l.borrow_mut();
            let Some(l) = l.as_mut() else { return };
            let surviving: std::collections::HashSet<Uuid> = self.0.iter().filter(|r| !removed.contains(&r.0)).map(|r| r.1).collect();
            for (_, id, ..) in &self.0 {
                let Some(copies) = l.lent.remove(id) else { continue };
                if !surviving.contains(id) {
                    continue;
                }
                let object = Uuid::new_v4();
                rewrites.extend(copies.into_iter().map(|(h, part)| (h, Identity { object, part, state: State::Stored }.record_from(None))));
            }
            l.retired.retain(|r| !surviving.contains(&r.id));
            retire(l, self.0.iter().filter(|r| !surviving.contains(&r.1)), true);
            let new: Vec<&Described> = l.fresh.iter().map(|f| &f.what).collect();
            let pairs = pair(&l.retired, &new);
            for &(n, o) in &pairs {
                let (id, source) = (l.retired[o].id, l.retired[o].source.clone());
                l.taken.insert(id);
                for &(h, part) in &l.fresh[n].parts {
                    rewrites.push((h, Identity { object: id, part, state: State::Stored }.record_from(source.as_deref())));
                }
            }
            drop_at(&mut l.retired, pairs.iter().map(|p| p.1));
            drop_at(&mut l.fresh, pairs.iter().map(|p| p.0));
        });
        for (handle, record) in rewrites {
            crate::bridge::register_object_data(handle, record);
        }
    }
}

type Leaving = (Handle, Uuid, u32, Option<String>, Option<Described>);

fn leaving(handle: Handle, identity: &ExtendedDataRecord, data: Option<&ExtendedDataRecord>) -> Option<Leaving> {
    let (id, part) = stored_in(identity)?;
    let source = source_in(identity).filter(|s| from_source(s) == id);
    Some((handle, id, part, source, data.map(Described::of)))
}

fn retire<'a>(l: &mut Lineage, leaving: impl Iterator<Item = &'a Leaving>, gone: bool) {
    let mut known: HashMap<Uuid, &mut bool> = l.retired.iter_mut().map(|r| (r.id, &mut r.gone)).collect();
    let mut objects: BTreeMap<Uuid, (u32, Option<String>, Described)> = BTreeMap::new();
    for (_, id, part, source, what) in leaving {
        if let Some(known) = known.get_mut(id) {
            **known |= gone;
            continue;
        }
        let Some(what) = what else { continue };
        if l.taken.contains(id) || objects.get(id).is_some_and(|(p, ..)| p <= part) {
            continue;
        }
        objects.insert(*id, (*part, source.clone(), what.clone()));
    }
    l.retired.extend(objects.into_iter().map(|(id, (_, source, what))| Retired { id, source, what, gone }));
}

fn records_of(handles: &[Handle]) -> Vec<Option<(ExtendedDataRecord, Option<ExtendedDataRecord>)>> {
    use ocs_plugin_api::ipc::protocol::{PluginRequest, PluginResponse};
    let read = |handle: Handle, app: &str| match crate::bridge::request(PluginRequest::ReadRecord { handle, app_name: app.into() }) {
        Ok(PluginResponse::Record(r)) => r,
        _ => None,
    };
    match crate::bridge::view_of(handles) {
        Some(found) => handles
            .iter()
            .zip(found)
            .map(|(&h, e)| match e {
                Some(e) => Some((e.common().extended_data.get_record(APP)?.clone(), e.common().extended_data.get_record(crate::bridge::XDATA_APP).cloned())),
                None => Some((read(h, APP)?, read(h, crate::bridge::XDATA_APP))),
            })
            .collect(),
        None => handles.iter().map(|&h| Some((read(h, APP)?, read(h, crate::bridge::XDATA_APP)))).collect(),
    }
}

pub struct DrawingId {
    pub id: Uuid,
    kept: bool,
}

impl DrawingId {
    pub fn read() -> DrawingId {
        match crate::bridge::json_record_read(DRAWING_RECORD).and_then(|s| Uuid::parse_str(s.trim()).ok()).filter(|id| !id.is_nil()) {
            Some(id) => DrawingId { id, kept: true },
            None => DrawingId { id: Uuid::new_v4(), kept: false },
        }
    }

    pub fn stored(&self) -> Option<Uuid> {
        self.kept.then_some(self.id)
    }

    pub fn keep(&self) -> Result<bool, String> {
        if self.kept {
            return Ok(false);
        }
        crate::bridge::json_record_write(DRAWING_RECORD, &self.id.to_string())?;
        match crate::bridge::json_record_read(DRAWING_RECORD).and_then(|s| Uuid::parse_str(s.trim()).ok()) {
            Some(stored) if stored == self.id => Ok(true),
            _ => Err(crate::lang::tr("OCS kon de identiteit van de tekening niet opslaan", "OCS could not store the drawing's identity").into()),
        }
    }

    pub fn forget(&self) {
        let _ = crate::bridge::json_record_delete(DRAWING_RECORD);
    }
}

pub fn file_drawing(name: &str) -> Uuid {
    derive(Uuid::nil(), &format!("file:{name}"))
}

#[derive(Debug, Default)]
pub struct Stored {
    pub objects: usize,
    pub refused: usize,
    pub why: Option<String>,
}

pub fn store(stamps: &[(Handle, String, ExtendedDataRecord)]) -> Stored {
    fn objects<'a>(records: impl Iterator<Item = &'a ExtendedDataRecord>) -> std::collections::HashSet<Uuid> {
        records.filter_map(|r| stored_in(r).map(|s| s.0)).collect()
    }
    if stamps.is_empty() {
        return Stored::default();
    }
    match crate::bridge::write_records(crate::lang::tr("Open Infra: identiteiten", "Open Infra: identities"), stamps) {
        Ok(written) => {
            let refused = objects(stamps.iter().zip(&written).filter(|(_, ok)| !**ok).map(|(s, _)| &s.2));
            let stored = objects(stamps.iter().zip(&written).filter(|(_, ok)| **ok).map(|(s, _)| &s.2));
            Stored {
                objects: stored.difference(&refused).count(),
                refused: refused.len(),
                why: (!refused.is_empty()).then(|| crate::lang::tr("OCS weigerde het record", "OCS refused the record").to_string()),
            }
        }
        Err(why) => Stored { objects: 0, refused: objects(stamps.iter().map(|s| &s.2)).len(), why: Some(why) },
    }
}
