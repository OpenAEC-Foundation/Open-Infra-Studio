use std::collections::{BTreeMap, HashMap};

use ocs_plugin_api::host::codec::objects::{Dictionary, ObjectType, XRecord};
use ocs_plugin_api::host::codec::{CadDocument, Handle};
use ocs_plugin_api::host::{XRecordEntry, XRecordValue};
use serde::Serialize;
use uuid::Uuid;

use super::record::{Layer, Value};
use crate::datum::Datum;
use crate::lang::tr;

pub const PATH: &[&str] = &["OPENINFRA", "JOURNAL"];
const ROW: usize = 21;
const PER_CHUNK: usize = 6;
const CHUNK: usize = 127;

pub type Named = (String, Vec<XRecordEntry>);
pub type Listed = (u32, u16);

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Checkpoint {
    pub kinds: Vec<String>,
    pub things: HashMap<Uuid, Listed>,
}

impl Checkpoint {
    pub fn kind(&mut self, kind: &str) -> u16 {
        match self.kinds.iter().position(|k| k == kind) {
            Some(i) => i as u16,
            None => {
                self.kinds.push(kind.into());
                (self.kinds.len() - 1) as u16
            }
        }
    }

    pub fn set(&mut self, id: Uuid, rev: u32, kind: &str) {
        let k = self.kind(kind);
        self.things.insert(id, (rev, k));
    }

    pub fn kind_of(&self, id: &Uuid) -> Option<&str> {
        self.things.get(id).and_then(|(_, k)| self.kinds.get(*k as usize)).map(String::as_str)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "lowercase", tag = "cause", content = "of")]
pub enum Cause {
    Import(Uuid),
    Edit,
    Outside,
    Update(Option<Uuid>),
    Answer,
    Proposal,
    Takeover(Uuid, u32),
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Patch {
    pub property: String,
    pub layer: Layer,
    pub old: Option<Value>,
    pub new: Option<Value>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ThingChange {
    pub id: Uuid,
    pub base_rev: u32,
    pub rev: u32,
    pub patch: Vec<Patch>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Change {
    pub seq: u32,
    pub time: String,
    pub person: u16,
    pub cause: Cause,
    pub count: u32,
    pub things: Vec<ThingChange>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Journal {
    pub next: u32,
    pub reader_needed: i32,
    pub checkpoint: Checkpoint,
    pub changes: Vec<Change>,
}

fn bucket(id: &Uuid) -> u8 {
    id.as_bytes()[0] >> 4
}

fn bucket_name(bucket: u8) -> String {
    format!("B{bucket:02X}")
}

pub fn bucket_of(id: &Uuid) -> String {
    bucket_name(bucket(id))
}

pub fn bucket_names() -> impl Iterator<Item = String> {
    (0..16).map(bucket_name)
}

const THIS_READER: i32 = 2;

pub fn head(next: u32, reader_needed: i32) -> Named {
    ("HEAD".into(), vec![XRecordEntry::new(90, XRecordValue::Int32(next as i32)), XRecordEntry::new(90, XRecordValue::Int32(reader_needed))])
}

pub fn kinds(cp: &Checkpoint) -> Named {
    ("KINDS".into(), cp.kinds.iter().map(|k| XRecordEntry::string(1, k.clone())).collect())
}

pub fn buckets<'a>(cp: &Checkpoint, touched: impl IntoIterator<Item = &'a Uuid>) -> Vec<Named> {
    let wanted: std::collections::BTreeSet<u8> = touched.into_iter().map(bucket).collect();
    let mut rows: BTreeMap<u8, Vec<(&Uuid, &Listed)>> = wanted.iter().map(|b| (*b, Vec::new())).collect();
    for (id, v) in &cp.things {
        if let Some(r) = rows.get_mut(&bucket(id)) {
            r.push((id, v));
        }
    }
    rows.into_iter()
        .map(|(b, mut members)| {
            members.sort_by_key(|(id, _)| **id);
            let mut bytes = Vec::with_capacity(members.len() * ROW);
            for (id, (rev, kind)) in members {
                bytes.extend_from_slice(id.as_bytes());
                bytes.extend_from_slice(&rev.to_le_bytes());
                bytes.push(*kind as u8);
            }
            (bucket_name(b), bytes.chunks(ROW * PER_CHUNK).map(|c| XRecordEntry::new(310, XRecordValue::Chunk(c.to_vec()))).collect())
        })
        .collect()
}

pub fn all_buckets(cp: &Checkpoint) -> Vec<Named> {
    let ids: Vec<Uuid> = cp.things.keys().copied().collect();
    buckets(cp, &ids)
}

pub fn change_name(seq: u32) -> String {
    format!("C{seq:08}")
}

pub fn change_record(c: &Change) -> Result<Named, String> {
    let mut e = vec![
        XRecordEntry::new(90, XRecordValue::Int32(c.seq as i32)),
        XRecordEntry::string(1, c.time.clone()),
        XRecordEntry::new(70, XRecordValue::Int16(c.person as i16)),
    ];
    let (name, of) = match &c.cause {
        Cause::Import(d) => ("import", Some((*d, None))),
        Cause::Edit => ("edit", None),
        Cause::Outside => ("outside", None),
        Cause::Update(d) => ("update", Some((d.unwrap_or_default(), None))),
        Cause::Answer => ("answer", None),
        Cause::Proposal => ("proposal", None),
        Cause::Takeover(d, seq) => ("takeover", Some((*d, Some(*seq)))),
    };
    e.push(XRecordEntry::string(1, name));
    if let Some((id, seq)) = of {
        e.push(XRecordEntry::new(310, XRecordValue::Chunk(id.as_bytes().to_vec())));
        if let Some(seq) = seq {
            e.push(XRecordEntry::new(91, XRecordValue::Int32(seq as i32)));
        }
    }
    e.push(XRecordEntry::new(92, XRecordValue::Int32(c.count as i32)));
    let mut blob = Vec::new();
    for t in &c.things {
        blob.extend_from_slice(t.id.as_bytes());
        blob.extend_from_slice(&t.base_rev.to_le_bytes());
        blob.extend_from_slice(&t.rev.to_le_bytes());
        blob.extend_from_slice(&(t.patch.len() as u16).to_le_bytes());
        for p in &t.patch {
            let name = p.property.as_bytes();
            blob.push(name.len() as u8);
            blob.extend_from_slice(name);
            blob.push(p.layer as u8);
            value_bytes(&p.old, &mut blob)?;
            value_bytes(&p.new, &mut blob)?;
        }
    }
    e.push(XRecordEntry::new(93, XRecordValue::Int32(blob.len() as i32)));
    e.extend(blob.chunks(CHUNK).map(|c| XRecordEntry::new(311, XRecordValue::Chunk(c.to_vec()))));
    Ok((change_name(c.seq), e))
}

fn value_bytes(v: &Option<Value>, out: &mut Vec<u8>) -> Result<(), String> {
    let text = |out: &mut Vec<u8>, tag: u8, t: &str| {
        out.push(tag);
        out.extend_from_slice(&(t.len() as u16).to_le_bytes());
        out.extend_from_slice(t.as_bytes());
    };
    match v {
        None => out.push(0),
        Some(Value::Number(n)) => {
            out.push(1);
            out.extend_from_slice(&n.to_le_bytes());
        }
        Some(Value::Text(t)) => text(out, 2, t),
        Some(Value::Table(rows)) => {
            let b = super::record::table_bytes(rows)?;
            out.push(4);
            out.extend_from_slice(&(b.len() as u32).to_le_bytes());
            out.extend_from_slice(&b);
        }
        Some(Value::Unknown(r)) => {
            out.push(5);
            out.push(r.code());
        }
        Some(Value::Elevation(e)) => {
            let metres = e.metres().to_le_bytes();
            match e.datum() {
                Some(Datum::Named(name)) => {
                    text(out, 7, name);
                    out.extend_from_slice(&metres);
                }
                known => {
                    out.push(6);
                    out.extend_from_slice(&metres);
                    out.extend_from_slice(&known.and_then(Datum::code).unwrap_or(0).to_le_bytes());
                }
            }
        }
    }
    Ok(())
}

struct Cursor<'a> {
    b: &'a [u8],
    at: usize,
}

impl<'a> Cursor<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], String> {
        let s = self.b.get(self.at..self.at + n).ok_or("change ends early")?;
        self.at += n;
        Ok(s)
    }
    fn u8(&mut self) -> Result<u8, String> {
        Ok(self.take(1)?[0])
    }
    fn u16(&mut self) -> Result<u16, String> {
        Ok(u16::from_le_bytes(self.take(2)?.try_into().unwrap()))
    }
    fn u32(&mut self) -> Result<u32, String> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }
    fn text(&mut self) -> Result<String, String> {
        let n = self.u16()? as usize;
        String::from_utf8(self.take(n)?.to_vec()).map_err(|e| e.to_string())
    }
    fn value(&mut self) -> Result<Option<Value>, String> {
        Ok(match self.u8()? {
            0 => None,
            1 => Some(Value::Number(f64::from_le_bytes(self.take(8)?.try_into().unwrap()))),
            2 | 3 => Some(Value::Text(self.text()?)),
            4 => {
                let n = self.u32()? as usize;
                Some(Value::Table(super::record::table_from(self.take(n)?)?))
            }
            5 => Some(Value::Unknown(super::record::Reason::from_code(self.u8()?)?)),
            6 => {
                let metres = f64::from_le_bytes(self.take(8)?.try_into().unwrap());
                let datum = self.u32()?;
                Some(Value::Elevation(super::record::Elevation::new(metres, (datum != 0).then(|| Datum::known(datum)))))
            }
            7 => {
                let name = self.text()?;
                let datum = Datum::named(&name).ok_or_else(|| format!("datum {name:?}"))?;
                Some(Value::Elevation(super::record::Elevation::new(f64::from_le_bytes(self.take(8)?.try_into().unwrap()), Some(datum))))
            }
            t => return Err(format!("value tag {t}")),
        })
    }
}

fn layer(n: u8) -> Result<Layer, String> {
    Ok(match n {
        0 => Layer::Supplied,
        1 => Layer::Corrected,
        2 => Layer::Designed,
        _ => return Err(format!("layer {n}")),
    })
}

fn read_change(entries: &[XRecordEntry]) -> Result<Change, String> {
    let mut it = entries.iter();
    let mut next = || it.next().map(|e| &e.value).ok_or("change ends early");
    let int = |v: &XRecordValue| v.as_i32().ok_or_else(|| format!("expected a number, found {v:?}"));
    let seq = int(next()?)? as u32;
    let time = next()?.as_string().ok_or("time")?.to_string();
    let person = int(next()?)? as u16;
    let cause_name = next()?.as_string().ok_or("cause")?.to_string();
    let uuid = |v: &XRecordValue| match v {
        XRecordValue::Chunk(b) => Uuid::from_slice(b).map_err(|e| e.to_string()),
        other => Err(format!("expected an id, found {other:?}")),
    };
    let cause = match cause_name.as_str() {
        "import" => Cause::Import(uuid(next()?)?),
        "edit" => Cause::Edit,
        "outside" => Cause::Outside,
        "update" => Cause::Update(Some(uuid(next()?)?).filter(|d| !d.is_nil())),
        "answer" => Cause::Answer,
        "proposal" => Cause::Proposal,
        "takeover" => {
            let d = uuid(next()?)?;
            Cause::Takeover(d, int(next()?)? as u32)
        }
        other => return Err(format!("cause {other}")),
    };
    let count = int(next()?)? as u32;
    let len = int(next()?)? as usize;
    let mut blob = Vec::with_capacity(len);
    while blob.len() < len {
        match next()? {
            XRecordValue::Chunk(c) => blob.extend_from_slice(c),
            other => return Err(format!("expected a chunk, found {other:?}")),
        }
    }
    let mut c = Cursor { b: &blob, at: 0 };
    let mut things = Vec::new();
    while c.at < blob.len() {
        let id = Uuid::from_slice(c.take(16)?).map_err(|e| e.to_string())?;
        let base_rev = c.u32()?;
        let rev = c.u32()?;
        let n = c.u16()?;
        let mut patch = Vec::new();
        for _ in 0..n {
            let len = c.u8()? as usize;
            let property = String::from_utf8(c.take(len)?.to_vec()).map_err(|e| e.to_string())?;
            let layer = layer(c.u8()?)?;
            let old = c.value()?;
            let new = c.value()?;
            patch.push(Patch { property, layer, old, new });
        }
        things.push(ThingChange { id, base_rev, rev, patch });
    }
    Ok(Change { seq, time, person, cause, count, things })
}

pub fn read(records: &[Named]) -> Result<Journal, String> {
    let mut j = Journal::default();
    for (name, entries) in records {
        if name == "HEAD" {
            j.reader_needed = entries.get(1).and_then(|needed| needed.value.as_i32()).unwrap_or_default();
            if j.reader_needed > THIS_READER {
                return Err(tr("Deze tekening is bewaard door een nieuwere Open Infra Studio, die objecten anders bijhoudt. Werk het programma bij; er is niets veranderd.", "This drawing was saved by a newer Open Infra Studio, which keeps objects in another way. Update the program; nothing was changed.").into());
            }
            j.next = entries.first().and_then(|e| e.value.as_i32()).unwrap_or(0) as u32;
        } else if name == "KINDS" {
            j.checkpoint.kinds = entries.iter().filter_map(|e| e.value.as_string().map(str::to_string)).collect();
        }
    }
    for (name, entries) in records {
        if name.len() == 3 && name.starts_with('B') {
            let mut bytes = Vec::new();
            for e in entries {
                if let XRecordValue::Chunk(c) = &e.value {
                    bytes.extend_from_slice(c);
                }
            }
            if bytes.len() % ROW != 0 {
                return Err(format!("bucket {name} holds {} bytes", bytes.len()));
            }
            for row in bytes.chunks(ROW) {
                let id = Uuid::from_slice(&row[..16]).map_err(|e| e.to_string())?;
                let rev = u32::from_le_bytes(row[16..20].try_into().unwrap());
                j.checkpoint.things.insert(id, (rev, u16::from(row[20])));
            }
        } else if name.starts_with('C') && name.len() == 9 {
            j.changes.push(read_change(entries).map_err(|e| format!("{name}: {e}"))?);
        }
    }
    j.changes.sort_by_key(|c| c.seq);
    if let Some(last) = j.changes.last() {
        j.next = j.next.max(last.seq + 1);
    }
    Ok(j)
}

fn root(doc: &CadDocument) -> Option<Handle> {
    let h = doc.header.named_objects_dict_handle;
    matches!(doc.objects.get(&h), Some(ObjectType::Dictionary(_))).then_some(h)
}

fn child(doc: &CadDocument, dict: Handle, name: &str) -> Option<Handle> {
    match doc.objects.get(&dict)? {
        ObjectType::Dictionary(d) => d.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, h)| h),
        _ => None,
    }
}

pub fn dictionary(doc: &CadDocument, path: &[&str]) -> Option<Handle> {
    path.iter().try_fold(root(doc)?, |at, name| child(doc, at, name))
}

pub fn records_in(doc: &CadDocument, path: &[&str]) -> Vec<Named> {
    let Some(at) = dictionary(doc, path) else { return Vec::new() };
    let Some(ObjectType::Dictionary(d)) = doc.objects.get(&at) else { return Vec::new() };
    d.iter()
        .filter_map(|(name, h)| match doc.objects.get(&h) {
            Some(ObjectType::XRecord(x)) => Some((name.to_string(), x.entries.clone())),
            _ => None,
        })
        .collect()
}

pub fn names_in(doc: &CadDocument, path: &[&str]) -> Vec<String> {
    let Some(at) = dictionary(doc, path) else { return Vec::new() };
    let Some(ObjectType::Dictionary(d)) = doc.objects.get(&at) else { return Vec::new() };
    d.keys().map(str::to_string).collect()
}

pub fn put_in(doc: &mut CadDocument, path: &[&str], records: Vec<Named>) -> Result<(), String> {
    let mut at = root(doc).ok_or("the drawing has no named object dictionary")?;
    for name in path {
        at = match child(doc, at, name) {
            Some(h) => h,
            None => {
                let h = doc.allocate_handle();
                let mut d = Dictionary::new();
                d.handle = h;
                d.owner = at;
                doc.objects.insert(h, ObjectType::Dictionary(d));
                if let Some(ObjectType::Dictionary(parent)) = doc.objects.get_mut(&at) {
                    parent.add_entry(*name, h);
                }
                h
            }
        };
    }
    for (name, entries) in records {
        match child(doc, at, &name) {
            Some(h) => match doc.objects.get_mut(&h) {
                Some(ObjectType::XRecord(x)) => x.entries = entries,
                _ => return Err(format!("{name} is no XRecord")),
            },
            None => {
                let h = doc.allocate_handle();
                let mut x = XRecord::named(name.clone());
                x.handle = h;
                x.owner = at;
                x.entries = entries;
                doc.objects.insert(h, ObjectType::XRecord(x));
                if let Some(ObjectType::Dictionary(d)) = doc.objects.get_mut(&at) {
                    d.add_entry(name, h);
                }
            }
        }
    }
    Ok(())
}
