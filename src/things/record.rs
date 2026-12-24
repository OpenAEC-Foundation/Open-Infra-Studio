use std::collections::BTreeMap;

use ocs_plugin_api::host::{ExtendedDataRecord, XDataValue};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::datum::Datum;
use crate::lang::tr;

pub const APP: &str = "OPENINFRA_THING";
pub const MARK: &str = "OIT1";
const MARK_WITH_NAMED_DATUM: &str = "OIT2";
pub const BUDGET: usize = 4096;
const CHUNK: usize = 127;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Layer {
    Supplied,
    Corrected,
    Designed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Existing,
    Planned,
    Removed,
    Unknown,
    Disused,
    Temporary,
    UnderConstruction,
}

impl Status {
    pub const ALL: [Status; 7] = [Status::Existing, Status::Planned, Status::Removed, Status::Unknown, Status::Disused, Status::Temporary, Status::UnderConstruction];
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Reason {
    Absent,
    Sentinel,
    DeclaredEmpty,
    Conflict,
    Placeholder,
    Unmapped,
    OutOfRange,
    Unreadable,
    Unproven,
}

impl Reason {
    pub const ALL: [Reason; 9] = [Reason::Absent, Reason::Sentinel, Reason::DeclaredEmpty, Reason::Conflict, Reason::Placeholder, Reason::Unmapped, Reason::OutOfRange, Reason::Unreadable, Reason::Unproven];

    pub fn code(self) -> u8 {
        Reason::ALL.iter().position(|r| *r == self).unwrap_or(0) as u8
    }

    pub fn from_code(n: u8) -> Result<Reason, String> {
        Reason::ALL.get(n as usize).copied().ok_or_else(|| format!("reason {n}"))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct Elevation {
    metres: f64,
    datum: Option<Datum>,
}

impl Elevation {
    pub fn new(metres: f64, datum: Option<Datum>) -> Elevation {
        Elevation { metres, datum }
    }

    pub fn metres(&self) -> f64 {
        self.metres
    }

    pub fn datum(&self) -> Option<Datum> {
        self.datum
    }

    pub fn in_datum(&self, datum: Datum) -> Option<f64> {
        (self.datum == Some(datum)).then_some(self.metres)
    }

    pub fn without_reference(&self) -> Option<f64> {
        self.datum.is_none().then_some(self.metres)
    }
}

impl std::fmt::Display for Elevation {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self.datum {
            Some(datum) => write!(f, "{:.3} m {datum}", self.metres),
            None => write!(f, "{:.3} m {}", self.metres, tr("zonder peil", "without datum")),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "lowercase", tag = "type", content = "value")]
pub enum Cell {
    Number(f64),
    Text(String),
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "lowercase", tag = "type", content = "value")]
pub enum Value {
    Number(f64),
    Elevation(Elevation),
    Text(String),
    Term(String),
    Table(Vec<Vec<Cell>>),
    Unknown(Reason),
}

impl Value {
    pub fn number(&self) -> Option<(f64, Option<Datum>)> {
        match self {
            Value::Number(value) => Some((*value, None)),
            Value::Elevation(e) => Some((e.metres, e.datum)),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "lowercase", tag = "kind", content = "to")]
pub enum Target {
    Thing(Uuid),
    Source(String),
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Origin {
    pub form: String,
    pub layer: String,
    pub delivery: Uuid,
    pub row: u32,
    pub content: u64,
    pub source: Option<String>,
    pub version: Option<String>,
    pub quality: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Record {
    pub kind: String,
    pub rev: u32,
    pub fp: u64,
    pub status: Vec<(Layer, Status)>,
    pub datum: Option<Datum>,
    pub origin: Option<Origin>,
    pub owner: Option<(Uuid, u32)>,
    pub properties: BTreeMap<String, Vec<(Layer, Value)>>,
    pub relations: Vec<(String, Target)>,
    pub measured: BTreeMap<String, Option<f64>>,
}

#[derive(Debug, PartialEq)]
pub enum Read {
    Thing(Record),
    Newer(String),
    Broken(String),
}

impl Record {
    pub fn new(kind: &str) -> Record {
        Record { kind: kind.into(), rev: 1, fp: 0, status: Vec::new(), datum: None, origin: None, owner: None, properties: BTreeMap::new(), relations: Vec::new(), measured: BTreeMap::new() }
    }

    pub fn effective(&self, property: &str) -> Option<&Value> {
        let values = self.properties.get(property)?;
        [Layer::Designed, Layer::Corrected, Layer::Supplied].iter().find_map(|l| values.iter().find(|(at, _)| at == l).map(|(_, v)| v))
    }

    pub fn supplied_relations(&self) -> BTreeMap<String, String> {
        self.relations.iter().filter_map(|(role, target)| if let Target::Source(to) = target { Some((role.clone(), to.clone())) } else { None }).collect()
    }

    pub fn supply_relation(&mut self, role: &str, to: Option<String>) -> Option<String> {
        let old = self.relations.iter().position(|(r, t)| r == role && matches!(t, Target::Source(_))).map(|at| self.relations.remove(at).1);
        if let Some(to) = to {
            self.relations.push((role.to_string(), Target::Source(to)));
        }
        match old {
            Some(Target::Source(s)) => Some(s),
            _ => None,
        }
    }

    pub fn set(&mut self, property: &str, layer: Layer, value: Value) -> Option<Value> {
        let values = self.properties.entry(property.into()).or_default();
        match values.iter_mut().find(|(at, _)| *at == layer) {
            Some((_, old)) => Some(std::mem::replace(old, value)),
            None => {
                values.push((layer, value));
                values.sort_by_key(|(at, _)| *at);
                None
            }
        }
    }

    pub fn value(&self, kind: &crate::things::kinds::Kind, name: &str) -> Value {
        let own = self.effective(name).cloned().unwrap_or(Value::Unknown(Reason::Absent));
        if !matches!(own, Value::Unknown(Reason::Absent | Reason::Sentinel | Reason::DeclaredEmpty)) {
            return own;
        }
        let known = |n: &str| self.effective(n).and_then(Value::number);
        let elevation = kind.property(name).and_then(|p| p.quantity) == Some(crate::things::kinds::Quantity::Elevation);
        kind.resolve(name, &known)
            .map(|(value, datum)| if elevation { Value::Elevation(Elevation::new(value, datum)) } else { Value::Number(value) })
            .unwrap_or(own)
    }

    pub fn measured(&self, property: &str) -> Option<Option<f64>> {
        self.measured.get(property).copied().filter(|_| self.layer_of(property) == Some(Layer::Supplied))
    }

    pub fn origin_of(&self, property: &str) -> Option<String> {
        match self.layer_of(property)? {
            Layer::Supplied => Some(match self.measured(property) {
                Some(Some(metres)) => format!("{}; {} ±{metres} m", crate::lang::tr("waarde van de leverancier, wat ze betekent is gemeten, niet door hem gezegd", "the supplier's value, what it means was measured, not stated by the supplier"), crate::lang::tr("klopt met de meting binnen", "agrees with the measurement within")),
                Some(None) => crate::lang::tr("waarde van de leverancier, wat ze betekent is gemeten, niet door hem gezegd", "the supplier's value, what it means was measured, not stated by the supplier").to_owned(),
                None => crate::lang::tr("door de leverancier gezegd", "stated by the supplier").to_owned(),
            }),
            Layer::Corrected => Some(crate::lang::tr("gecorrigeerd", "corrected").to_owned()),
            Layer::Designed => Some(crate::lang::tr("ontworpen", "designed").to_owned()),
        }
    }

    pub fn layer_of(&self, property: &str) -> Option<Layer> {
        self.properties.get(property)?.iter().map(|(l, _)| *l).max()
    }

    fn names_a_datum(&self) -> bool {
        let elevations = self.properties.values().flatten().filter_map(|(_, v)| if let Value::Elevation(e) = v { e.datum } else { None });
        elevations.chain(self.datum).any(|d| matches!(d, Datum::Named(_)))
    }

    pub fn encode(&self) -> Result<ExtendedDataRecord, String> {
        let mut r = ExtendedDataRecord::new(APP);
        let mut put = |v: XDataValue| r.add_value(v);
        put(XDataValue::String(if self.names_a_datum() { MARK_WITH_NAMED_DATUM } else { MARK }.into()));
        put(text(&self.kind)?);
        put(XDataValue::Integer32(self.rev as i32));
        put(XDataValue::BinaryData(self.fp.to_le_bytes().to_vec()));
        for (layer, status) in &self.status {
            put(XDataValue::String("s".into()));
            put(XDataValue::Integer16(layer_code(*layer) * 16 + status_code(*status)));
        }
        if let Some(datum) = self.datum {
            put(XDataValue::String("z".into()));
            put(datum_value(Some(datum))?);
        }
        if let Some(o) = &self.origin {
            put(XDataValue::String("o".into()));
            put(text(&o.form)?);
            put(text(&o.layer)?);
            put(XDataValue::BinaryData(o.delivery.as_bytes().to_vec()));
            put(XDataValue::Integer32(o.row as i32));
            put(XDataValue::BinaryData(o.content.to_le_bytes().to_vec()));
            if let Some(source) = &o.source {
                put(XDataValue::String("i".into()));
                put(text(source)?);
            }
            if let Some(version) = &o.version {
                put(XDataValue::String("v".into()));
                put(text(version)?);
            }
            if let Some(quality) = &o.quality {
                put(XDataValue::String("q".into()));
                put(text(quality)?);
            }
        }
        if let Some((drawing, rev)) = self.owner {
            put(XDataValue::String("w".into()));
            put(XDataValue::BinaryData(drawing.as_bytes().to_vec()));
            put(XDataValue::Integer32(rev as i32));
        }
        for (name, values) in &self.properties {
            if !is_property(name) {
                return Err(format!("property name {name:?}"));
            }
            put(XDataValue::String(name.clone()));
            for (layer, value) in values {
                let l = layer_code(*layer) * 16;
                match value {
                    Value::Number(n) => {
                        put(XDataValue::Integer16(l));
                        put(XDataValue::Real(*n));
                    }
                    Value::Elevation(e) if e.datum == self.datum => {
                        put(XDataValue::Integer16(l + 4));
                        put(XDataValue::Real(e.metres));
                    }
                    Value::Elevation(e) => {
                        put(XDataValue::Integer16(l + 5));
                        put(XDataValue::Real(e.metres));
                        put(datum_value(e.datum)?);
                    }
                    Value::Text(t) => {
                        put(XDataValue::Integer16(l + 1));
                        put(text(t)?);
                    }
                    Value::Term(t) => {
                        put(XDataValue::Integer16(l + 2));
                        put(text(t)?);
                    }
                    Value::Table(rows) => {
                        put(XDataValue::Integer16(l + 3));
                        let bytes = table_bytes(rows)?;
                        put(XDataValue::Integer32(bytes.len() as i32));
                        for c in bytes.chunks(CHUNK) {
                            put(XDataValue::BinaryData(c.to_vec()));
                        }
                    }
                    Value::Unknown(reason) => put(XDataValue::Integer16(l + 6 + reason.code() as i16)),
                }
            }
        }
        for (name, accuracy) in &self.measured {
            put(XDataValue::String("m".into()));
            put(text(name)?);
            put(XDataValue::Real(accuracy.unwrap_or(-1.0)));
        }
        for (role, target) in &self.relations {
            put(text(&format!("@{role}"))?);
            match target {
                Target::Thing(id) => put(XDataValue::BinaryData(id.as_bytes().to_vec())),
                Target::Source(s) => put(text(s)?),
            }
        }
        let size = bytes(&r);
        if size > BUDGET {
            return Err(format!("record of {size} bytes, more than {BUDGET}"));
        }
        Ok(r)
    }

    pub fn decode(r: &ExtendedDataRecord) -> Read {
        match r.values.first() {
            Some(XDataValue::String(m)) if m == MARK || m == MARK_WITH_NAMED_DATUM => {}
            Some(XDataValue::String(m)) if m.starts_with("OIT") => return Read::Newer(m.clone()),
            _ => return Read::Broken("no mark".into()),
        }
        match decode(&r.values[1..]) {
            Ok(record) => Read::Thing(record),
            Err(e) => Read::Broken(e),
        }
    }
}

fn decode(v: &[XDataValue]) -> Result<Record, String> {
    let mut at = 0;
    let mut next = || {
        let value = v.get(at).ok_or("record ends early")?;
        at += 1;
        Ok::<&XDataValue, String>(value)
    };
    let kind = string(next()?)?;
    let rev = int32(next()?)? as u32;
    let fp = u64::from_le_bytes(binary(next()?)?.try_into().map_err(|_| "fingerprint size")?);
    let mut record = Record::new(&kind);
    record.rev = rev;
    record.fp = fp;
    let mut i = at;
    let peek_string = |i: usize| match v.get(i) {
        Some(XDataValue::String(s)) => Some(s.as_str()),
        _ => None,
    };
    while i < v.len() {
        let key = peek_string(i).ok_or_else(|| format!("value {i} is no key"))?;
        i += 1;
        let get = |i: &mut usize| {
            let value = v.get(*i).ok_or_else(|| format!("{key} ends early"));
            *i += 1;
            value
        };
        match key {
            "s" => {
                let code = int16(get(&mut i)?)?;
                record.status.push((layer_from(code / 16)?, status_from(code % 16)?));
            }
            "z" => record.datum = datum_from(get(&mut i)?)?,
            "o" => {
                let form = string(get(&mut i)?)?;
                let layer = string(get(&mut i)?)?;
                let delivery = uuid(get(&mut i)?)?;
                let row = int32(get(&mut i)?)? as u32;
                let content = u64::from_le_bytes(binary(get(&mut i)?)?.try_into().map_err(|_| "content size")?);
                record.origin = Some(Origin { form, layer, delivery, row, content, source: None, version: None, quality: None });
            }
            "i" | "v" | "q" => {
                let value = string(get(&mut i)?)?;
                let o = record.origin.as_mut().ok_or_else(|| format!("{key} before o"))?;
                match key {
                    "i" => o.source = Some(value),
                    "v" => o.version = Some(value),
                    _ => o.quality = Some(value),
                }
            }
            "m" => {
                let name = string(get(&mut i)?)?;
                let accuracy = real(get(&mut i)?)?;
                record.measured.insert(name, (accuracy >= 0.0).then_some(accuracy));
            }
            "w" => {
                let drawing = uuid(get(&mut i)?)?;
                let rev = int32(get(&mut i)?)? as u32;
                record.owner = Some((drawing, rev));
            }
            role if role.starts_with('@') => {
                let target = match get(&mut i)? {
                    XDataValue::BinaryData(b) => Target::Thing(Uuid::from_slice(b).map_err(|e| e.to_string())?),
                    XDataValue::String(s) => Target::Source(s.clone()),
                    other => return Err(format!("relation {other:?}")),
                };
                record.relations.push((role[1..].to_string(), target));
            }
            name if is_property(name) => {
                let mut values = Vec::new();
                while let Some(XDataValue::Integer16(tag)) = v.get(i) {
                    i += 1;
                    let layer = layer_from(tag / 16)?;
                    let value = match tag % 16 {
                        0 => Value::Number(real(get(&mut i)?)?),
                        1 => Value::Text(string(get(&mut i)?)?),
                        2 => Value::Term(string(get(&mut i)?)?),
                        3 => {
                            let len = int32(get(&mut i)?)? as usize;
                            let mut bytes = Vec::with_capacity(len);
                            while bytes.len() < len {
                                bytes.extend_from_slice(binary(get(&mut i)?)?);
                            }
                            Value::Table(table_from(&bytes)?)
                        }
                        4 => Value::Elevation(Elevation::new(real(get(&mut i)?)?, record.datum)),
                        5 => {
                            let metres = real(get(&mut i)?)?;
                            Value::Elevation(Elevation::new(metres, datum_from(get(&mut i)?)?))
                        }
                        r => Value::Unknown(Reason::from_code((r - 6) as u8)?),
                    };
                    values.push((layer, value));
                }
                record.properties.insert(name.to_string(), values);
            }
            other => return Err(format!("unknown key {other:?}")),
        }
    }
    Ok(record)
}

fn is_property(name: &str) -> bool {
    name.len() >= 2 && name.len() <= 64 && name.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_') && name.starts_with(|c: char| c.is_ascii_lowercase())
}

fn text(s: &str) -> Result<XDataValue, String> {
    if s.len() > 255 {
        return Err(format!("text of {} bytes, more than 255", s.len()));
    }
    Ok(XDataValue::String(s.into()))
}

pub fn bytes(r: &ExtendedDataRecord) -> usize {
    2 + 8 + r.values.iter().map(value_bytes).sum::<usize>()
}

fn value_bytes(v: &XDataValue) -> usize {
    1 + match v {
        XDataValue::String(s) | XDataValue::ControlString(s) | XDataValue::LayerName(s) => 2 + 2 * s.encode_utf16().count(),
        XDataValue::BinaryData(b) => 1 + b.len(),
        XDataValue::Handle(_) => 8,
        XDataValue::Point3D(_) | XDataValue::Position3D(_) | XDataValue::Displacement3D(_) | XDataValue::Direction3D(_) => 24,
        XDataValue::Real(_) | XDataValue::Distance(_) | XDataValue::ScaleFactor(_) => 8,
        XDataValue::Integer16(_) => 2,
        XDataValue::Integer32(_) => 4,
    }
}

fn datum_value(datum: Option<Datum>) -> Result<XDataValue, String> {
    match datum {
        Some(Datum::Named(name)) => text(name),
        Some(Datum::Known(code)) => Ok(XDataValue::Integer32(code as i32)),
        None => Ok(XDataValue::Integer32(0)),
    }
}

fn datum_from(v: &XDataValue) -> Result<Option<Datum>, String> {
    match v {
        XDataValue::String(name) => Datum::named(name).map(Some).ok_or_else(|| "datum without a name".into()),
        other => int32(other).map(|code| (code != 0).then(|| Datum::known(code as u32))),
    }
}

fn string(v: &XDataValue) -> Result<String, String> {
    match v {
        XDataValue::String(s) => Ok(s.clone()),
        other => Err(format!("expected text, found {other:?}")),
    }
}

fn int16(v: &XDataValue) -> Result<i16, String> {
    match v {
        XDataValue::Integer16(n) => Ok(*n),
        other => Err(format!("expected 1070, found {other:?}")),
    }
}

fn int32(v: &XDataValue) -> Result<i32, String> {
    match v {
        XDataValue::Integer32(n) => Ok(*n),
        other => Err(format!("expected 1071, found {other:?}")),
    }
}

fn real(v: &XDataValue) -> Result<f64, String> {
    match v {
        XDataValue::Real(n) | XDataValue::Distance(n) | XDataValue::ScaleFactor(n) => Ok(*n),
        other => Err(format!("expected 1040, found {other:?}")),
    }
}

fn binary(v: &XDataValue) -> Result<&[u8], String> {
    match v {
        XDataValue::BinaryData(b) => Ok(b),
        other => Err(format!("expected 1004, found {other:?}")),
    }
}

fn uuid(v: &XDataValue) -> Result<Uuid, String> {
    Uuid::from_slice(binary(v)?).map_err(|e| e.to_string())
}

fn layer_code(l: Layer) -> i16 {
    match l {
        Layer::Supplied => 0,
        Layer::Corrected => 1,
        Layer::Designed => 2,
    }
}

fn layer_from(n: i16) -> Result<Layer, String> {
    Ok(match n {
        0 => Layer::Supplied,
        1 => Layer::Corrected,
        2 => Layer::Designed,
        _ => return Err(format!("layer {n}")),
    })
}

fn status_code(s: Status) -> i16 {
    match s {
        Status::Existing => 0,
        Status::Planned => 1,
        Status::Removed => 2,
        Status::Unknown => 3,
        Status::Disused => 4,
        Status::Temporary => 5,
        Status::UnderConstruction => 6,
    }
}

fn status_from(n: i16) -> Result<Status, String> {
    Ok(match n {
        0 => Status::Existing,
        1 => Status::Planned,
        2 => Status::Removed,
        3 => Status::Unknown,
        4 => Status::Disused,
        5 => Status::Temporary,
        6 => Status::UnderConstruction,
        _ => return Err(format!("status {n}")),
    })
}

pub(super) fn table_bytes(rows: &[Vec<Cell>]) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    out.extend_from_slice(&(rows.len() as u16).to_le_bytes());
    for row in rows {
        out.extend_from_slice(&(row.len() as u16).to_le_bytes());
        for cell in row {
            match cell {
                Cell::Number(n) => {
                    out.push(0);
                    out.extend_from_slice(&n.to_le_bytes());
                }
                Cell::Text(t) => {
                    out.push(1);
                    let b = t.as_bytes();
                    if b.len() > u16::MAX as usize {
                        return Err("table text too long".into());
                    }
                    out.extend_from_slice(&(b.len() as u16).to_le_bytes());
                    out.extend_from_slice(b);
                }
            }
        }
    }
    Ok(out)
}

pub(super) fn table_from(b: &[u8]) -> Result<Vec<Vec<Cell>>, String> {
    let mut at = 0;
    let mut take = |n: usize| -> Result<&[u8], String> {
        let s = b.get(at..at + n).ok_or("table ends early")?;
        at += n;
        Ok(s)
    };
    let rows = u16::from_le_bytes(take(2)?.try_into().unwrap());
    let mut out = Vec::new();
    for _ in 0..rows {
        let cells = u16::from_le_bytes(take(2)?.try_into().unwrap());
        let mut row = Vec::new();
        for _ in 0..cells {
            match take(1)?[0] {
                0 => row.push(Cell::Number(f64::from_le_bytes(take(8)?.try_into().unwrap()))),
                1 => {
                    let n = u16::from_le_bytes(take(2)?.try_into().unwrap()) as usize;
                    row.push(Cell::Text(String::from_utf8(take(n)?.to_vec()).map_err(|e| e.to_string())?));
                }
                t => return Err(format!("cell type {t}")),
            }
        }
        out.push(row);
    }
    Ok(out)
}
