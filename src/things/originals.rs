use std::collections::{BTreeMap, HashMap};
use std::io::{Read, Write};

use ocs_plugin_api::host::{XRecordEntry, XRecordValue};
use serde::Serialize;
use uuid::Uuid;

use super::journal::Named;
use super::record::{Layer, Reason, Record, Value};
use super::store::Store;
use crate::bridge;
use crate::lang::tr;

pub const ROWS: usize = 5000;
const CHUNK: usize = 127;

pub fn path(delivery: &Uuid) -> Vec<String> {
    vec!["OPENINFRA".into(), "DELIVERY".into(), delivery.simple().to_string().to_uppercase()]
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Header {
    pub form: String,
    pub address: String,
    pub area: String,
    pub time: String,
    pub count: u32,
    pub licence: String,
    pub attribution: String,
    pub complete: bool,
    pub fields: Vec<(String, String)>,
    pub crs: String,
    pub quality: Vec<String>,
    pub position: String,
    pub routes_without_grid: Vec<String>,
    pub updated: String,
    pub said: Vec<Said>,
    pub layer: String,
    pub project_area: String,
    #[serde(skip)]
    pub file_modified: Option<u128>,
    #[serde(skip)]
    pub left_out: Vec<String>,
}

const STARTS_A_LINE: char = '-';
const GOES_ON: char = '+';
const LEFT_OUT: i32 = 309;

fn left_out(lines: &[String]) -> Vec<XRecordEntry> {
    lines.iter().flat_map(|line| {
        let letters: Vec<char> = line.chars().collect();
        letters.chunks(240).enumerate().map(|(n, part)| {
            let mark = if n == 0 { STARTS_A_LINE } else { GOES_ON };
            XRecordEntry::string(LEFT_OUT, std::iter::once(mark).chain(part.iter().copied()).collect::<String>())
        }).collect::<Vec<_>>()
    }).collect()
}

fn read_left_out(entries: &[XRecordEntry]) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    for part in entries.iter().filter(|e| e.code == LEFT_OUT).filter_map(|e| e.value.as_string()) {
        match (part.strip_prefix(GOES_ON), lines.last_mut()) {
            (Some(more), Some(line)) => line.push_str(more),
            _ => lines.push(part.strip_prefix(STARTS_A_LINE).unwrap_or(part).to_owned()),
        }
    }
    lines
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Said {
    pub property: String,
    pub field: String,
    pub unit: String,
}

impl Header {
    pub fn credit(&self) -> String {
        if self.attribution.trim().is_empty() {
            return String::new();
        }
        match (self.updated.is_empty(), self.time.get(..10)) {
            (false, _) => format!("{} · {} {}", self.attribution, tr("bijgewerkt", "updated"), self.updated),
            (true, Some(fetched)) => format!("{} · {} {fetched}", self.attribution, tr("opgehaald", "fetched")),
            (true, None) => self.attribution.clone(),
        }
    }
}

pub const THINGS: &str = "THINGS";

pub fn header(h: &Header) -> Named {
    let mut e = vec![
        XRecordEntry::string(1, h.form.clone()),
        XRecordEntry::string(1, h.address.clone()),
        XRecordEntry::string(1, h.area.clone()),
        XRecordEntry::string(1, h.time.clone()),
        XRecordEntry::new(90, XRecordValue::Int32(h.count as i32)),
        XRecordEntry::string(1, h.licence.clone()),
        XRecordEntry::string(1, h.attribution.clone()),
        XRecordEntry::new(290, XRecordValue::Bool(h.complete)),
    ];
    e.extend(h.fields.iter().map(|(name, ty)| XRecordEntry::string(300, format!("{name}\t{ty}"))));
    if !h.crs.is_empty() {
        e.push(XRecordEntry::string(2, h.crs.clone()));
    }
    e.extend(h.quality.iter().map(|q| XRecordEntry::string(302, q.chars().take(250).collect::<String>())));
    if !h.position.is_empty() {
        e.push(XRecordEntry::string(3, h.position.clone()));
    }
    e.extend(h.routes_without_grid.iter().map(|route| XRecordEntry::string(306, route.clone())));
    if !h.updated.is_empty() {
        e.push(XRecordEntry::string(303, h.updated.clone()));
    }
    e.extend(h.said.iter().map(|s| XRecordEntry::string(304, format!("{}\t{}\t{}", s.property, s.field, s.unit))));
    if !h.layer.is_empty() {
        e.push(XRecordEntry::string(305, h.layer.clone()));
    }
    if !h.project_area.is_empty() {
        e.push(XRecordEntry::string(307, h.project_area.clone()));
    }
    if let Some(time) = h.file_modified {
        e.push(XRecordEntry::string(308, time.to_string()));
    }
    e.extend(left_out(&h.left_out));
    ("HEADER".into(), e)
}

pub fn read_header(entries: &[XRecordEntry]) -> Option<Header> {
    let s = |i: usize| entries.get(i).and_then(|e| e.value.as_string()).map(str::to_string);
    Some(Header {
        form: s(0)?,
        address: s(1)?,
        area: s(2)?,
        time: s(3)?,
        count: entries.get(4)?.value.as_i32()? as u32,
        licence: s(5)?,
        attribution: s(6)?,
        complete: entries.get(7)?.value.as_bool()?,
        fields: entries[8..].iter().filter(|e| e.code == 300).filter_map(|e| e.value.as_string()?.split_once('\t').map(|(a, b)| (a.to_string(), b.to_string()))).collect(),
        crs: entries[8..].iter().find(|e| e.code == 2).and_then(|e| e.value.as_string()).unwrap_or_default().to_string(),
        quality: entries[8..].iter().filter(|e| e.code == 302).filter_map(|e| e.value.as_string().map(str::to_string)).collect(),
        position: entries[8..].iter().find(|e| e.code == 3).and_then(|e| e.value.as_string()).unwrap_or_default().to_string(),
        routes_without_grid: entries[8..].iter().filter(|e| e.code == 306).filter_map(|e| e.value.as_string().map(str::to_string)).collect(),
        updated: entries[8..].iter().find(|e| e.code == 303).and_then(|e| e.value.as_string()).unwrap_or_default().to_string(),
        layer: entries[8..].iter().find(|e| e.code == 305).and_then(|e| e.value.as_string()).unwrap_or_default().to_string(),
        project_area: entries[8..].iter().find(|e| e.code == 307).and_then(|e| e.value.as_string()).unwrap_or_default().to_string(),
        file_modified: entries[8..].iter().find(|e| e.code == 308).and_then(|e| e.value.as_string()?.parse().ok()),
        left_out: read_left_out(&entries[8..]),
        said: entries[8..]
            .iter()
            .filter(|e| e.code == 304)
            .filter_map(|e| {
                let mut parts = e.value.as_string()?.splitn(3, '\t');
                Some(Said { property: parts.next()?.to_string(), field: parts.next()?.to_string(), unit: parts.next().unwrap_or_default().to_string() })
            })
            .collect(),
    })
}

pub fn things(ids: impl IntoIterator<Item = Uuid>) -> Named {
    let bytes: Vec<u8> = ids.into_iter().flat_map(|id| *id.as_bytes()).collect();
    (THINGS.into(), bytes.chunks(16 * 7).map(|c| XRecordEntry::new(310, XRecordValue::Chunk(c.to_vec()))).collect())
}

pub fn read_things(entries: &[XRecordEntry]) -> Vec<Uuid> {
    let bytes: Vec<u8> = entries.iter().filter_map(|e| if let XRecordValue::Chunk(c) = &e.value { Some(c.clone()) } else { None }).flatten().collect();
    bytes.chunks_exact(16).filter_map(|c| Uuid::from_slice(c).ok()).collect()
}

pub fn row_name(row: u32) -> String {
    format!("R{row:05}")
}

pub fn row(row: u32, objects: &[(Option<String>, String)]) -> Result<Named, String> {
    let mut text = String::new();
    for (source, properties) in objects {
        text.push_str(&serde_json::to_string(source).map_err(|e| e.to_string())?);
        text.push('\t');
        text.push_str(properties);
        text.push('\n');
    }
    let packed = deflate(text.as_bytes())?;
    let mut e = vec![
        XRecordEntry::new(90, XRecordValue::Int32(row as i32)),
        XRecordEntry::new(91, XRecordValue::Int32(objects.len() as i32)),
        XRecordEntry::new(92, XRecordValue::Int32(packed.len() as i32)),
    ];
    e.extend(packed.chunks(CHUNK).map(|c| XRecordEntry::new(310, XRecordValue::Chunk(c.to_vec()))));
    Ok((row_name(row), e))
}

pub fn row_of(at: u32) -> u32 {
    at / ROWS as u32
}

pub fn features<T>(delivery: &Uuid, wanted: impl IntoIterator<Item = (T, u32)>) -> Result<Vec<(T, String)>, String> {
    let mut by_row: BTreeMap<u32, Vec<(T, u32)>> = BTreeMap::new();
    for (what, at) in wanted {
        by_row.entry(row_of(at)).or_default().push((what, at));
    }
    let mut out = Vec::new();
    for (row, wanted) in by_row {
        let Some((_, entries)) = bridge::xrecords_read(&path(delivery), &[&row_name(row)])?.into_iter().next() else { continue };
        let rows = read_row(&entries)?;
        out.extend(wanted.into_iter().filter_map(|(what, at)| Some((what, rows.get(at as usize % ROWS)?.1.clone()))));
    }
    Ok(out)
}

pub fn read_row(entries: &[XRecordEntry]) -> Result<Vec<(Option<String>, String)>, String> {
    let len = entries.get(2).and_then(|e| e.value.as_i32()).ok_or("row without size")? as usize;
    let mut packed = Vec::with_capacity(len);
    for e in &entries[3..] {
        if let XRecordValue::Chunk(c) = &e.value {
            packed.extend_from_slice(c);
        }
    }
    if packed.len() != len {
        return Err(format!("row holds {} of {len} bytes", packed.len()));
    }
    let text = String::from_utf8(inflate(&packed)?).map_err(|e| e.to_string())?;
    text.lines()
        .map(|l| {
            let (source, properties) = l.split_once('\t').ok_or("row line without tab")?;
            Ok((serde_json::from_str::<Option<String>>(source).map_err(|e| e.to_string())?, properties.to_string()))
        })
        .collect()
}

impl Said {
    pub fn of(meaning: Option<&crate::sources::form::Meaning>) -> Vec<Said> {
        meaning
            .into_iter()
            .flat_map(|m| &m.properties)
            .filter(|(_, s)| s.template.is_none() && s.value.is_none())
            .filter_map(|(name, s)| {
                let unit = s.unit.as_ref().map(ToString::to_string).unwrap_or_default();
                Some(Said { property: name.clone(), field: s.from.clone()?, unit })
            })
            .collect()
    }
}

pub struct Sayings<'a> {
    store: &'a dyn Store,
    headers: HashMap<Uuid, Option<Header>>,
    rows: HashMap<(Uuid, u32), Vec<(Option<String>, String)>>,
}

impl<'a> Sayings<'a> {
    pub fn new(store: &'a dyn Store) -> Sayings<'a> {
        Sayings { store, headers: HashMap::new(), rows: HashMap::new() }
    }

    pub fn of(&mut self, r: &Record) -> BTreeMap<String, String> {
        let mut out = BTreeMap::new();
        let Some(o) = &r.origin else { return out };
        let unknown: Vec<&String> = r
            .properties
            .keys()
            .filter(|name| r.layer_of(name) == Some(Layer::Supplied) && matches!(r.effective(name), Some(Value::Unknown(reason)) if *reason != Reason::Absent))
            .collect();
        if unknown.is_empty() {
            return out;
        }
        let Some(header) = self.header(&o.delivery) else { return out };
        let Some(row) = self.row(&o.delivery, o.row) else { return out };
        let Ok(feature) = serde_json::from_str::<serde_json::Value>(&row) else { return out };
        let field = |name: &str| ["properties", "attributes"].iter().find_map(|inner| feature.get(inner)?.get(name)).or_else(|| feature.get(name));
        for name in unknown {
            let Some(said) = header.said.iter().find(|s| &s.property == name) else { continue };
            let text = match field(&said.field) {
                None | Some(serde_json::Value::Null) => continue,
                Some(serde_json::Value::String(s)) if s.trim().is_empty() => continue,
                Some(serde_json::Value::String(s)) => s.trim().to_string(),
                Some(other) => other.to_string(),
            };
            out.insert(name.clone(), if said.unit.is_empty() { text } else { format!("{text} {}", said.unit) });
        }
        out
    }

    fn header(&mut self, delivery: &Uuid) -> Option<Header> {
        let store = self.store;
        self.headers
            .entry(*delivery)
            .or_insert_with(|| {
                let path = path(delivery);
                let parts: Vec<&str> = path.iter().map(String::as_str).collect();
                store.read(&parts, &["HEADER"]).ok()?.into_iter().next().and_then(|(_, e)| read_header(&e))
            })
            .clone()
    }

    fn row(&mut self, delivery: &Uuid, at: u32) -> Option<String> {
        let key = (*delivery, row_of(at));
        if !self.rows.contains_key(&key) {
            let path = path(delivery);
            let parts: Vec<&str> = path.iter().map(String::as_str).collect();
            let name = row_name(key.1);
            let read = self.store.read(&parts, &[name.as_str()]).ok().and_then(|found| found.into_iter().next()).and_then(|(_, e)| read_row(&e).ok()).unwrap_or_default();
            self.rows.insert(key, read);
        }
        self.rows.get(&key)?.get(at as usize % ROWS).map(|(_, p)| p.clone())
    }
}

pub fn find(entries: &[XRecordEntry], at: u32) -> Result<Option<String>, String> {
    Ok(read_row(entries)?.into_iter().nth(at as usize % ROWS).map(|(_, p)| p))
}

fn deflate(data: &[u8]) -> Result<Vec<u8>, String> {
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let options = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    zip.start_file("r", options).map_err(|e| e.to_string())?;
    zip.write_all(data).map_err(|e| e.to_string())?;
    Ok(zip.finish().map_err(|e| e.to_string())?.into_inner())
}

fn inflate(packed: &[u8]) -> Result<Vec<u8>, String> {
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(packed)).map_err(|e| e.to_string())?;
    let mut out = Vec::new();
    zip.by_index(0).map_err(|e| e.to_string())?.read_to_end(&mut out).map_err(|e| e.to_string())?;
    Ok(out)
}
