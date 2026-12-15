//! The persistent identity of the objects Open Infra draws.
//!
//! An object keeps one UUID through a rename, a revision and a save under
//! another name. It sits in XDATA application `OPENINFRA_ID` on every
//! entity of the object, as plain strings (group 1000), so any DWG editor
//! keeps it:
//!
//! ```text
//! oi.id=<uuid>     the object (the same on all its entities)
//! oi.part=<n>      the entity's part number, when not 0
//! oi.from=<uuid>   the object it was copied from, once a copy is stamped
//! oi.src=<id>      the id the file it came from gave the object
//! ```
//!
//! An object read from a file that names its objects (a GWSW IRI, a PDOK
//! GWSW `uri`, an IFC GlobalId) keeps that name as its source id, and its
//! UUID comes from it ([`from_source`]): the same file read into another
//! drawing gives the same object the same UUID, and an export writes the
//! name back ([`Identities::source`]). Open CAD Studio's IFC import marks
//! what it draws with the GlobalId (`OPENAEC_IFC_SOURCE`); an entity with
//! that mark and no `oi.id` takes it as its source id.
//!
//! A CAD copy duplicates the record. Inside one drawing a copy always gets
//! a higher handle than its original, so [`Identities::read`] keeps the
//! stored id for the lowest-handle instance and gives every later instance
//! an id derived from the stored id and the copy's first handle. An entity
//! without a stored id derives its id from the drawing's own UUID
//! (`OPENINFRA/DRAWING` in the named object dictionary) and its handle.
//! Reading never writes. Open Infra writes the record when it draws an
//! object ([`stamp_new`]) and when an export issues it ([`Identities::stamps`]).

use std::collections::{BTreeMap, HashMap};

use ocs_plugin_api::host::codec::{CadDocument, EntityType, Handle};
use ocs_plugin_api::host::{ExtendedDataRecord, XDataValue};
use uuid::Uuid;

/// The XDATA application of the identity record.
pub const APP: &str = "OPENINFRA_ID";
/// The XRecord in the drawing's `OPENINFRA` dictionary that holds its UUID.
pub const DRAWING_RECORD: &str = "DRAWING";

const ID: &str = "oi.id";
const PART: &str = "oi.part";
const FROM: &str = "oi.from";
const SRC: &str = "oi.src";
/// The XDATA application Open CAD Studio's IFC import marks its entities
/// with: `v1`, `file=<name>`, `ifc=<step id>|<class>|<GlobalId>`.
const IFC_SOURCE: &str = "OPENAEC_IFC_SOURCE";
/// The delivery id terrain carried before `oi.id` (`civiel::terrein`).
const TERRAIN_ID: &str = "oi.terrain.v1.id";

/// One entity's identity.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Identity {
    /// The object the entity belongs to.
    pub object: Uuid,
    /// The entity's part of the object (0 for the first or only one).
    pub part: u32,
    pub state: State,
}

/// Where an identity comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    /// `oi.id` on the original instance.
    Stored,
    /// A per-kind id from before `oi.id` (`oi.terrain.v1.id`, `infra_instance`).
    Legacy,
    /// A later instance of a stored or legacy id: a CAD copy of that object.
    Copy(Uuid),
    /// No id: the drawing's UUID and the handle.
    Derived,
}

impl Identity {
    /// The id of this entity as an IFC product: the object itself for part
    /// 0, a stable id per part for the others.
    pub fn element(&self) -> Uuid {
        if self.part == 0 { self.object } else { derive(self.object, &format!("part:{}", self.part)) }
    }

    /// The `OPENINFRA_ID` record that stores this identity.
    pub fn record(&self) -> ExtendedDataRecord {
        self.record_from(None)
    }

    /// [`Identity::record`] of an object that keeps the id its file gave it.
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

/// The UUID of an object its file names `source`: the UUID itself for a
/// `urn:uuid:` IRI (what Open Infra writes) or an IFC GlobalId, else one
/// derived from the name. The same name gives the same UUID in any drawing.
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

/// The identity record of an object drawn anew that stays `object`, with
/// the id its file gave it.
pub fn kept(object: Uuid, source: Option<&str>) -> ExtendedDataRecord {
    Identity { object, part: 0, state: State::Stored }.record_from(source)
}

/// The identity record of part `part` of an object its file names `source`.
pub fn from_file(source: &str, part: u32) -> ExtendedDataRecord {
    Identity { object: from_source(source), part, state: State::Stored }.record_from(Some(source.trim()))
}

/// The identity of every entity of a drawing, read in one pass.
pub struct Identities {
    drawing: Uuid,
    of: HashMap<Handle, (Identity, usize)>,
    /// The handles of each instance, so a copy is stamped as a whole.
    instances: Vec<Vec<Handle>>,
    /// Entities Open Infra drew (they carry its object data or an identity).
    made: std::collections::HashSet<Handle>,
    /// The id its file gave an object that keeps it, by the object's UUID.
    sources: HashMap<Uuid, String>,
}

impl Identities {
    pub fn read(doc: &CadDocument, drawing: Uuid) -> Self {
        // Per stored id: (handle, part if known, stored in oi.id).
        let mut by_id: HashMap<Uuid, Vec<(Handle, Option<u32>, bool)>> = HashMap::new();
        let mut made = std::collections::HashSet::new();
        let mut plain = Vec::new();
        let mut sources = HashMap::new();
        for e in doc.entities() {
            let h = e.common().handle;
            if h.is_null() {
                continue;
            }
            // The object keeps its file's id while its UUID is the one that
            // id gives: a copy, or an object drawn anew, has another.
            if let Some(source) = source_of(e) {
                let id = from_source(&source);
                if stored(e).is_none_or(|(own, _)| own == id) {
                    sources.entry(id).or_insert(source);
                }
            }
            let data = e.common().extended_data.get_record(crate::bridge::XDATA_APP).is_some();
            match stored(e).map(|(id, part)| (id, Some(part), true)).or_else(|| legacy(e, drawing).map(|(id, part)| (id, part, false))) {
                Some((id, part, own)) => {
                    by_id.entry(id).or_default().push((h, part, own));
                    made.insert(h);
                }
                None => {
                    if data {
                        made.insert(h);
                    }
                    plain.push(h);
                }
            }
        }
        let mut of = HashMap::new();
        let mut instances = Vec::new();
        for (id, mut members) in by_id {
            members.sort_by_key(|m| m.0.value());
            // A legacy terrain tile has no part number: its rank among
            // all entities with this id, so stamping some keeps the rest.
            let members: Vec<(Handle, u32, bool)> = members.iter().enumerate().map(|(rank, (h, part, own))| (*h, part.unwrap_or(rank as u32), *own)).collect();
            // In handle order, a part seen before starts the next instance.
            let mut runs: Vec<Vec<(Handle, u32, bool)>> = Vec::new();
            for m in members {
                match runs.last_mut() {
                    Some(run) if !run.iter().any(|c| c.1 == m.1) => run.push(m),
                    _ => runs.push(vec![m]),
                }
            }
            // A copy holds the parts that were copied together: they lie as
            // the original's do, moved and turned as one. Parts copied one
            // by one, each to its own place, are copies of their own.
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
                                (before - after).abs() <= 1e-6 * before.max(1.0)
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
                let object = if first { id } else { derive(id, &handle_text(run[0].0)) };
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
        for h in plain {
            of.insert(h, (derived(drawing, h), instances.len()));
            instances.push(vec![h]);
        }
        Identities { drawing, of, instances, made, sources }
    }

    /// The drawing's UUID.
    pub fn drawing(&self) -> Uuid {
        self.drawing
    }

    /// Make an entity without an identity of its own a part of `object`,
    /// the product an export puts it in with others. Its part number is its
    /// handle: unique in the object, and the same in every export, so an
    /// export of some of the product's entities and one of all of them stamp
    /// and read them alike. An entity with an identity stays as it is.
    pub fn adopt(&mut self, h: Handle, object: Uuid) {
        if let Some((id, _)) = self.of.get_mut(&h) {
            if id.state == State::Derived {
                *id = Identity { object, part: h.value() as u32, state: State::Derived };
            }
        }
    }

    /// The id its file gave the object of `h`, when the object keeps it:
    /// not on a copy, which is another object.
    pub fn source(&self, h: Handle) -> Option<&str> {
        let id = self.get(h);
        matches!(id.state, State::Stored | State::Legacy).then(|| self.sources.get(&id.object).map(String::as_str)).flatten()
    }

    /// The objects in the drawing: the UUID of every original instance.
    pub fn objects(&self) -> std::collections::HashSet<Uuid> {
        self.of.values().filter(|(id, _)| matches!(id.state, State::Stored | State::Legacy)).map(|(id, _)| id.object).collect()
    }

    pub fn get(&self, h: Handle) -> Identity {
        self.of.get(&h).map(|(id, _)| *id).unwrap_or_else(|| derived(self.drawing, h))
    }

    /// The records that make the identities of `handles` independent of
    /// handles: every instance with an exported entity whose identity is not
    /// stored yet, as a whole. Entities Open Infra did not draw stay as they
    /// are. The reader answers the same before and after they are written.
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

/// Where an entity lies, as a point that moves and turns with it: the
/// mean of a mesh's vertices, else the middle of its extent.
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

fn dist(a: [f64; 3], b: [f64; 3]) -> f64 {
    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt()
}

fn derived(drawing: Uuid, h: Handle) -> Identity {
    Identity { object: derive(drawing, &handle_text(h)), part: 0, state: State::Derived }
}

fn handle_text(h: Handle) -> String {
    format!("{:X}", h.value())
}

/// The identity an entity stores (`oi.id`), if any.
pub(crate) fn stored_id(e: &EntityType) -> Option<Uuid> {
    stored(e).map(|(id, _)| id)
}

/// `oi.id` and `oi.part` of an entity's identity record.
fn stored(e: &EntityType) -> Option<(Uuid, u32)> {
    stored_in(e.common().extended_data.get_record(APP)?)
}

/// `oi.id` and `oi.part` of an identity record.
fn stored_in(r: &ExtendedDataRecord) -> Option<(Uuid, u32)> {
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

/// `oi.src` of an identity record.
fn source_in(r: &ExtendedDataRecord) -> Option<String> {
    r.values.iter().find_map(|v| match v {
        XDataValue::String(s) => s.strip_prefix(SRC).and_then(|v| v.strip_prefix('=')).map(|v| v.trim().to_string()).filter(|v| !v.is_empty()),
        _ => None,
    })
}

/// The id the file an entity came from gave its object: `oi.src`, else the
/// GlobalId Open CAD Studio's IFC import marked it with (one element only).
fn source_of(e: &EntityType) -> Option<String> {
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

/// The id an object carried before `oi.id`: a terrain delivery, a library
/// instance with its part number, or the GlobalId of an IFC import.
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

/// A name-based UUID (RFC 9562 version 5: SHA-1 of the namespace and the
/// name), so the same object and role always give the same id.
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

/// The drawing's UUID as a saved DWG holds it (`OPENINFRA/DRAWING`), for
/// reading a file without Open CAD Studio.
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

/// Give the objects among `entities`, about to be drawn, their identity:
/// one UUID per object, a part number per entity. Entities with the same
/// object data in one write are one object (a terrain's tiles and outline,
/// a symbol and its label); a library instance is one object; a terrain
/// keeps its delivery UUID. An object that continues one this command
/// removed takes that object's UUID ([`Lineage`]); any other gets a new
/// one. Entities without object data and entities that already carry an
/// identity are left as they are. Call [`Stamped::written`] with the new
/// handles once the entities are in the drawing.
pub fn stamp_new(entities: &mut [EntityType]) -> Stamped {
    // Per object, in the order first drawn: its key, entities and description.
    let mut keys: HashMap<String, usize> = HashMap::new();
    let mut objects: Vec<(Option<Uuid>, Described, Vec<usize>)> = Vec::new();
    let mut carried = Vec::new();
    // The first entity with a record, to register the application with.
    let mut first: Option<(usize, ExtendedDataRecord)> = None;
    for (i, e) in entities.iter().enumerate() {
        if let Some(record) = e.common().extended_data.get_record(APP) {
            carried.extend(stored(e).map(|s| s.0));
            first.get_or_insert_with(|| (i, record.clone()));
            continue;
        }
        let Some(data) = e.common().extended_data.get_record(crate::bridge::XDATA_APP) else { continue };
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
        let at = *keys.entry(key).or_insert_with(|| {
            objects.push((terrain, what, Vec::new()));
            objects.len() - 1
        });
        objects[at].2.push(i);
    }
    // Which objects continue one this command removed.
    let continued = LINEAGE.with(|l| {
        let mut l = l.borrow_mut();
        let Some(l) = l.as_mut() else { return HashMap::new() };
        l.taken.extend(carried.iter().copied().chain(objects.iter().filter_map(|o| o.0)));
        l.retired.retain(|r| !l.taken.contains(&r.id));
        let open: Vec<usize> = (0..objects.len()).filter(|&o| objects[o].0.is_none()).collect();
        let new: Vec<&Described> = open.iter().map(|&o| &objects[o].1).collect();
        let old: Vec<&Described> = l.retired.iter().map(|r| &r.what).collect();
        let pairs = pair(&old, &new);
        let ids: Vec<(usize, (Uuid, Option<String>))> = pairs.iter().map(|&(n, o)| (open[n], (l.retired[o].id, l.retired[o].source.clone()))).collect();
        l.taken.extend(ids.iter().map(|x| x.1 .0));
        let mut gone: Vec<usize> = pairs.iter().map(|p| p.1).collect();
        gone.sort_unstable();
        for o in gone.into_iter().rev() {
            l.retired.remove(o);
        }
        ids.into_iter().collect()
    });
    let mut stamped = Stamped { first, fresh: Vec::new() };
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
            entities[i].common_mut().extended_data.add_record(record.clone());
            parts.push((i, part as u32));
            if stamped.first.as_ref().is_none_or(|(at, _)| i < *at) {
                stamped.first = Some((i, record));
            }
        }
        if terrain.is_none() && !continued.contains_key(&o) {
            stamped.fresh.push((what, parts));
        }
    }
    stamped
}

/// The identities [`stamp_new`] gave, until the entities are drawn.
pub struct Stamped {
    /// The first stamped entity's position and record, to register the
    /// application with.
    first: Option<(usize, ExtendedDataRecord)>,
    /// The objects that got a new UUID, with each entity's position and part.
    fresh: Vec<(Described, Vec<(usize, u32)>)>,
}

impl Stamped {
    /// The entities are in the drawing as `handles` (in the order stamped):
    /// register the application, and remember the new objects so that a
    /// removal later in this command can still hand them its identity.
    pub fn written(self, handles: &[Handle]) {
        if let Some((i, record)) = self.first {
            if let Some(&h) = handles.get(i) {
                register(h, record);
            }
        }
        LINEAGE.with(|l| {
            if let Some(l) = l.borrow_mut().as_mut() {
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

/// The host registers an XDATA application only through a record write:
/// rewrite one stamped entity's record so the drawing carries `OPENINFRA_ID`.
pub fn register(handle: Handle, record: ExtendedDataRecord) {
    if !handle.is_null() {
        crate::bridge::register_object_data(handle, record);
    }
}

// ── An object redrawn keeps its identity ────────────────────────────────────
//
// A command that recomputes an object (CIV_SEWER_UPDATE, a profile, code
// linework, the design surface of the gradings) removes its entities and
// draws new ones. Within one command an object it removed and an object it
// drew are one object when their object data say so: the same record, else
// the same name ([`Described::name`]) where exactly one removed and one drawn
// object carry it. The drawn object then takes the removed one's UUID,
// whichever came first: an object drawn after the removal gets it when it is
// stamped, one drawn before when the removal is done (its record is
// rewritten). Only what was removed hands its identity on, so a removal that
// fails leaves no two objects with one id. What is left over is new or gone.

/// The fields of an object data record that say which object it is, after
/// its first field (the kind and name of what Open Infra drew: `riool=…`,
/// `grading=…`, `terrein=…`, `code=…`): its role in that whole (`rol`,
/// `deel`, `onderdeel`, `oppervlak`) and its own name there (a manhole's
/// `put`, a pipe's `van` and `naar`, a code line's `lijnnummer`, a symbol's
/// `puntnummer`, a `naam`). The other fields are what it measures.
const NAMING: &[&str] = &["rol", "deel", "onderdeel", "oppervlak", "put", "van", "naar", "lijnnummer", "puntnummer", "naam"];

/// An object as its object data describe it.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Described {
    /// All values, as one key.
    record: String,
    /// The first field and the [`NAMING`] fields.
    name: String,
}

impl Described {
    fn of(data: &ExtendedDataRecord) -> Described {
        let values: Vec<String> = data
            .values
            .iter()
            .map(|v| match v {
                XDataValue::String(s) => s.clone(),
                other => format!("{other:?}"),
            })
            .collect();
        let name = values
            .iter()
            .enumerate()
            .filter(|(i, v)| *i == 0 || v.split_once('=').is_some_and(|(k, _)| NAMING.contains(&k)))
            .map(|(_, v)| v.as_str())
            .collect::<Vec<_>>()
            .join("\u{1f}");
        Described { record: values.join("\u{1f}"), name }
    }
}

/// Which of `new` continue which of `old`, as (new, old) positions: the
/// same record first, then the same name when exactly one object on each
/// side still carries it.
fn pair(old: &[&Described], new: &[&Described]) -> Vec<(usize, usize)> {
    let mut old_free = vec![true; old.len()];
    let mut new_free = vec![true; new.len()];
    let mut out = Vec::new();
    for n in 0..new.len() {
        if let Some(o) = (0..old.len()).find(|&o| old_free[o] && old[o].record == new[n].record) {
            old_free[o] = false;
            new_free[n] = false;
            out.push((n, o));
        }
    }
    for n in 0..new.len() {
        if !new_free[n] {
            continue;
        }
        let name = &new[n].name;
        let olds: Vec<usize> = (0..old.len()).filter(|&o| old_free[o] && old[o].name == *name).collect();
        let news = (0..new.len()).filter(|&m| new_free[m] && new[m].name == *name).count();
        if let ([o], 1) = (olds.as_slice(), news) {
            old_free[*o] = false;
            new_free[n] = false;
            out.push((n, *o));
        }
    }
    out
}

/// What one command removed and drew, for [`stamp_new`] and [`Retiring`].
#[derive(Default)]
struct Lineage {
    /// Removed objects whose identity nothing drawn has taken yet.
    retired: Vec<Retired>,
    /// Objects drawn with a new UUID that no removal has continued yet.
    fresh: Vec<Fresh>,
    /// Identities in the drawing from this command: never handed on again.
    taken: std::collections::HashSet<Uuid>,
}

struct Fresh {
    what: Described,
    parts: Vec<(Handle, u32)>,
}

/// A removed object: its UUID, the id its file gave it, what it was.
struct Retired {
    id: Uuid,
    source: Option<String>,
    what: Described,
}

thread_local! {
    static LINEAGE: std::cell::RefCell<Option<Lineage>> = const { std::cell::RefCell::new(None) };
}

/// Run one command: what it removes can hand its identity to what it draws.
/// Outside a command every object drawn is new.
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

/// The identities of entities about to be removed: read before the
/// removal, handed on by [`Retiring::done`] for what was removed.
pub struct Retiring(Vec<(Handle, Uuid, u32, Option<String>, Described)>);

impl Retiring {
    /// Read the stored identity and object data of `handles`. Outside a
    /// command nothing is read.
    pub fn read(handles: &[Handle]) -> Retiring {
        use ocs_plugin_api::ipc::protocol::{PluginRequest, PluginResponse};
        if LINEAGE.with(|l| l.borrow().is_none()) {
            return Retiring(Vec::new());
        }
        let read = |handle: Handle, app: &str| match crate::bridge::request(PluginRequest::ReadRecord { handle, app_name: app.into() }) {
            Ok(PluginResponse::Record(r)) => r,
            _ => None,
        };
        let mut out = Vec::new();
        for &h in handles {
            let Some(identity) = read(h, APP) else { continue };
            let Some((id, part)) = stored_in(&identity) else { continue };
            let Some(data) = read(h, crate::bridge::XDATA_APP) else { continue };
            let source = source_in(&identity).filter(|s| from_source(s) == id);
            out.push((h, id, part, source, Described::of(&data)));
        }
        Retiring(out)
    }

    /// `removed` are gone: their objects hand their identity to an object
    /// this command drew before, or keep it for one it draws next.
    pub fn done(self, removed: impl IntoIterator<Item = Handle>) {
        let removed: std::collections::HashSet<Handle> = removed.into_iter().collect();
        let mut rewrites = Vec::new();
        LINEAGE.with(|l| {
            let mut l = l.borrow_mut();
            let Some(l) = l.as_mut() else { return };
            // One description per object: that of its lowest part.
            let mut objects: BTreeMap<Uuid, (u32, Option<String>, Described)> = BTreeMap::new();
            for (h, id, part, source, what) in self.0 {
                if removed.contains(&h) && !l.taken.contains(&id) && !l.retired.iter().any(|r| r.id == id) {
                    match objects.get(&id) {
                        Some((p, ..)) if *p <= part => {}
                        _ => {
                            objects.insert(id, (part, source, what));
                        }
                    }
                }
            }
            l.retired.extend(objects.into_iter().map(|(id, (_, source, what))| Retired { id, source, what }));
            let old: Vec<&Described> = l.retired.iter().map(|r| &r.what).collect();
            let new: Vec<&Described> = l.fresh.iter().map(|f| &f.what).collect();
            let pairs = pair(&old, &new);
            let mut handed: Vec<(usize, usize)> = pairs.clone();
            for &(n, o) in &pairs {
                let (id, source) = (l.retired[o].id, l.retired[o].source.clone());
                l.taken.insert(id);
                for &(h, part) in &l.fresh[n].parts {
                    rewrites.push((h, Identity { object: id, part, state: State::Stored }.record_from(source.as_deref())));
                }
            }
            handed.sort_unstable_by_key(|p| std::cmp::Reverse(p.1));
            for (_, o) in &handed {
                l.retired.remove(*o);
            }
            handed.sort_unstable_by_key(|p| std::cmp::Reverse(p.0));
            for (n, _) in handed {
                l.fresh.remove(n);
            }
        });
        // The drawn object takes the identity: its records are rewritten.
        for (handle, record) in rewrites {
            crate::bridge::register_object_data(handle, record);
        }
    }
}

/// The drawing's UUID (`OPENINFRA/DRAWING`): made once and kept in the
/// drawing itself, never derived from its path or name, never nil.
pub struct DrawingId {
    pub id: Uuid,
    /// Whether the drawing keeps it already.
    kept: bool,
}

impl DrawingId {
    /// The UUID the drawing keeps, or a new one that it does not keep yet
    /// ([`DrawingId::keep`]). Reading changes nothing.
    pub fn read() -> DrawingId {
        match crate::bridge::json_record_read(DRAWING_RECORD).and_then(|s| Uuid::parse_str(s.trim()).ok()).filter(|id| !id.is_nil()) {
            Some(id) => DrawingId { id, kept: true },
            None => DrawingId { id: Uuid::new_v4(), kept: false },
        }
    }

    /// The UUID, when the drawing keeps it.
    pub fn stored(&self) -> Option<Uuid> {
        self.kept.then_some(self.id)
    }

    /// Store a new UUID in the drawing. Returns whether this call stored it,
    /// for [`DrawingId::forget`].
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

    /// Take back a UUID that [`DrawingId::keep`] stored.
    pub fn forget(&self) {
        let _ = crate::bridge::json_record_delete(DRAWING_RECORD);
    }
}

/// The UUID of a drawing read from its file without Open CAD Studio that
/// has none (`OPENINFRA/DRAWING` is written by the first IFC export in Open
/// CAD Studio): one from the file name, as GlobalIds were seeded before
/// drawings had an identity. Unrelated files stay apart; a copy under
/// another name counts as another drawing until Open CAD Studio gives it
/// its own UUID.
pub fn file_drawing(name: &str) -> Uuid {
    derive(Uuid::nil(), &format!("file:{name}"))
}

/// What [`store`] did with the identities an export issued, per object.
#[derive(Debug, Default)]
pub struct Stored {
    /// Objects whose identity is now in the drawing.
    pub objects: usize,
    /// Objects whose identity could not be written, and why.
    pub refused: usize,
    pub why: Option<String>,
}

/// Write the identities an export issued ([`Identities::stamps`], each with
/// its entity's layer) as one undo step, also on a locked layer.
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
