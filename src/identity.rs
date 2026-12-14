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
//! ```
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
        let mut r = ExtendedDataRecord::new(APP);
        r.add_value(XDataValue::String(format!("{ID}={}", self.object)));
        if self.part != 0 {
            r.add_value(XDataValue::String(format!("{PART}={}", self.part)));
        }
        if let State::Copy(from) = self.state {
            r.add_value(XDataValue::String(format!("{FROM}={from}")));
        }
        r
    }
}

/// The identity of every entity of a drawing, read in one pass.
pub struct Identities {
    drawing: Uuid,
    of: HashMap<Handle, (Identity, usize)>,
    /// The handles of each instance, so a copy is stamped as a whole.
    instances: Vec<Vec<Handle>>,
    /// Entities Open Infra drew (they carry its object data or an identity).
    made: std::collections::HashSet<Handle>,
}

impl Identities {
    pub fn read(doc: &CadDocument, drawing: Uuid) -> Self {
        // Per stored id: (handle, part if known, stored in oi.id).
        let mut by_id: HashMap<Uuid, Vec<(Handle, Option<u32>, bool)>> = HashMap::new();
        let mut made = std::collections::HashSet::new();
        let mut plain = Vec::new();
        for e in doc.entities() {
            let h = e.common().handle;
            if h.is_null() {
                continue;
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
            let mut current: Vec<(Handle, u32, bool)> = Vec::new();
            let mut first = true;
            let mut flush = |current: &mut Vec<(Handle, u32, bool)>, first: &mut bool| {
                if current.is_empty() {
                    return;
                }
                let object = if *first { id } else { derive(id, &handle_text(current[0].0)) };
                let at = instances.len();
                for &(h, part, own) in current.iter() {
                    let state = match (*first, own) {
                        (true, true) => State::Stored,
                        (true, false) => State::Legacy,
                        (false, _) => State::Copy(id),
                    };
                    of.insert(h, (Identity { object, part, state }, at));
                }
                instances.push(current.iter().map(|m| m.0).collect());
                current.clear();
                *first = false;
            };
            for m in members {
                if current.iter().any(|c| c.1 == m.1) {
                    flush(&mut current, &mut first);
                }
                current.push(m);
            }
            flush(&mut current, &mut first);
        }
        for h in plain {
            of.insert(h, (derived(drawing, h), instances.len()));
            instances.push(vec![h]);
        }
        Identities { drawing, of, instances, made }
    }

    /// The drawing's UUID.
    pub fn drawing(&self) -> Uuid {
        self.drawing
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

fn derived(drawing: Uuid, h: Handle) -> Identity {
    Identity { object: derive(drawing, &handle_text(h)), part: 0, state: State::Derived }
}

fn handle_text(h: Handle) -> String {
    format!("{:X}", h.value())
}

/// `oi.id` and `oi.part` of an entity's identity record.
fn stored(e: &EntityType) -> Option<(Uuid, u32)> {
    let r = e.common().extended_data.get_record(APP)?;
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

/// The id an object carried before `oi.id`: a terrain delivery, or a
/// library instance with its part number.
fn legacy(e: &EntityType, drawing: Uuid) -> Option<(Uuid, Option<u32>)> {
    if let Some(id) = crate::object_data::value(e, TERRAIN_ID).and_then(|v| Uuid::parse_str(v.trim()).ok()) {
        return Some((id, None));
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
/// one new UUID per object, a part number per entity. Entities with the
/// same object data in one write are one object (a terrain's tiles and
/// outline, a symbol and its label); a library instance is one object; a
/// terrain keeps its delivery UUID. Entities without object data and
/// entities that already carry an identity are left as they are. Returns
/// the first stamped entity's position and record, to register the
/// application with once the entities are in the drawing ([`register`]).
pub fn stamp_new(entities: &mut [EntityType]) -> Option<(usize, ExtendedDataRecord)> {
    let mut objects: HashMap<String, (Uuid, u32)> = HashMap::new();
    let mut first = None;
    for (i, e) in entities.iter_mut().enumerate() {
        let c = e.common_mut();
        if c.extended_data.get_record(APP).is_some() {
            continue;
        }
        let Some(data) = c.extended_data.get_record(crate::bridge::XDATA_APP) else { continue };
        let field = |key: &str| {
            data.values.iter().rev().find_map(|v| match v {
                XDataValue::String(s) => s.split_once('=').filter(|(k, _)| *k == key).map(|(_, v)| v.trim().to_string()),
                _ => None,
            })
        };
        let terrain = field(TERRAIN_ID).and_then(|v| Uuid::parse_str(&v).ok());
        let key = match (terrain, field("infra_instance")) {
            (Some(t), _) => format!("terrain:{t}"),
            (None, Some(instance)) => format!("infra:{instance}"),
            (None, None) => data
                .values
                .iter()
                .map(|v| match v {
                    XDataValue::String(s) => s.clone(),
                    other => format!("{other:?}"),
                })
                .collect::<Vec<_>>()
                .join("\u{1f}"),
        };
        let (object, next) = objects.entry(key).or_insert_with(|| (terrain.unwrap_or_else(Uuid::new_v4), 0));
        let identity = Identity { object: *object, part: *next, state: State::Stored };
        *next += 1;
        let record = identity.record();
        c.extended_data.add_record(record.clone());
        first.get_or_insert((i, record));
    }
    first
}

/// The host registers an XDATA application only through a record write:
/// rewrite one stamped entity's record so the drawing carries `OPENINFRA_ID`.
pub fn register(handle: Handle, record: ExtendedDataRecord) {
    if !handle.is_null() {
        crate::bridge::register_object_data(handle, record);
    }
}

/// The drawing's UUID, made once and kept in the drawing itself
/// (`OPENINFRA/DRAWING`): never derived from its path or name.
pub fn drawing_id() -> Result<Uuid, String> {
    let read = || crate::bridge::json_record_read(DRAWING_RECORD).and_then(|s| Uuid::parse_str(s.trim()).ok());
    if let Some(id) = read() {
        return Ok(id);
    }
    let id = Uuid::new_v4();
    crate::bridge::json_record_write(DRAWING_RECORD, &id.to_string())?;
    match read() {
        Some(stored) if stored == id => Ok(id),
        _ => Err(crate::lang::tr("OCS kon de identiteit van de tekening niet opslaan", "OCS could not store the drawing's identity").into()),
    }
}

/// Write the identities an export issued ([`Identities::stamps`]) as one
/// undo step. Returns how many were written; an entity on a locked layer
/// keeps its derived identity.
pub fn store(stamps: &[(Handle, ExtendedDataRecord)]) -> Result<usize, String> {
    use ocs_plugin_api::ipc::protocol::{PluginRequest, PluginResponse};
    if stamps.is_empty() {
        return Ok(0);
    }
    crate::bridge::with_import_undo(crate::lang::tr("Open Infra: identiteiten", "Open Infra: identities"), || {
        let mut written = 0;
        for (handle, record) in stamps {
            if matches!(crate::bridge::request(PluginRequest::WriteRecord { handle: *handle, record: record.clone() }), Ok(PluginResponse::Bool(true))) {
                written += 1;
            }
        }
        Ok(written)
    })
}
