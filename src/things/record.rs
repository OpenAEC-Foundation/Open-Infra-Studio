mod node;
mod packed;

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value as Json};
use uuid::Uuid;

use crate::datum::Datum;
use crate::lang::tr;

pub use node::{carried_by, drawn_here, is_store, of, take_from, Node, APP, STORES};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Layer {
    Supplied,
    Corrected,
    Designed,
}

impl Layer {
    pub fn word(self) -> &'static str {
        match self {
            Layer::Supplied => "supplied",
            Layer::Corrected => "corrected",
            Layer::Designed => "designed",
        }
    }

    pub fn told(word: &str, language: &str) -> Option<&'static str> {
        match (word, language) {
            ("corrected", "nl") => Some("gecorrigeerd"),
            ("corrected", _) => Some("corrected"),
            ("designed", "nl") => Some("ontwerp"),
            ("designed", _) => Some("design"),
            _ => None,
        }
    }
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

pub(crate) fn source_date(field: &str, value: &Json) -> Option<String> {
    let count = value.as_f64()?;
    if !super::kinds::tokens(field).iter().any(|w| matches!(w.as_str(), "date" | "datum" | "timestamp")) { return None; }
    super::moment::since_1970(count, &super::moment::DateFrom::EpochMs, false)
}

pub(crate) fn source_label(field: &str, value: &Json) -> String {
    if crate::sources::meaning::blank(value) { return tr("onbekend", "unknown").into(); }
    source_date(field, value).map_or_else(|| source_text(value), |date| format!("{date} ({value})"))
}

pub fn source_text(value: &Json) -> String {
    match value {
        Json::Null => tr("leeg", "empty").into(),
        Json::String(text) => text.clone(),
        _ => value.to_string(),
    }
}

impl Cell {
    pub fn from_source(value: &Json) -> Option<Cell> {
        match value {
            Json::Null => None,
            Json::String(text) => Some(Cell::Text(text.clone())),
            Json::Number(n) if n.as_f64().is_some_and(|x| x.abs() < 2f64.powi(53)) => n.as_f64().map(Cell::Number),
            _ => Some(Cell::Text(value.to_string())),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "lowercase", tag = "type", content = "value")]
pub enum Value {
    Number(f64),
    Elevation(Elevation),
    Text(String),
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
    #[serde(skip_serializing_if = "Map::is_empty")]
    pub more: Map<String, Json>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Record {
    pub kind: String,
    pub rev: u32,
    pub fp: u64,
    pub status: Vec<(Layer, Status)>,
    pub origin: Option<Origin>,
    pub properties: BTreeMap<String, Vec<(Layer, Value)>>,
    pub relations: Vec<(String, Target)>,
    pub measured: BTreeMap<String, Option<f64>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub class: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub predefined: Option<String>,
    #[serde(skip_serializing_if = "Map::is_empty")]
    pub others: Map<String, Json>,
    #[serde(skip)]
    pub members: Map<String, Json>,
    #[serde(skip)]
    pub kept: BTreeMap<(String, Layer), Kept>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Kept {
    pub read_as: Option<Value>,
    pub more: Map<String, Json>,
    pub attribute: Option<Json>,
}

impl Kept {
    pub const UNREAD: Value = Value::Unknown(Reason::Unreadable);
}

#[derive(Debug, PartialEq)]
pub enum Read {
    Thing(Record),
    Newer(String),
    Broken(String),
}

impl Record {
    pub fn source_columns(&self) -> impl Iterator<Item = (&String, &Json)> {
        self.origin.iter().filter_map(|o| o.more.get("columns")?.as_object()).flatten()
    }

    pub fn new(kind: &str) -> Record {
        Record { kind: kind.into(), rev: 1, fp: 0, status: Vec::new(), origin: None, properties: BTreeMap::new(), relations: Vec::new(), measured: BTreeMap::new(), class: None, predefined: None, others: Map::new(), members: Map::new(), kept: BTreeMap::new() }
    }

    pub fn datum(&self) -> Option<Datum> {
        let mut count: BTreeMap<Datum, usize> = BTreeMap::new();
        for (_, value) in self.properties.values().flatten() {
            if let Value::Elevation(Elevation { datum: Some(datum), .. }) = value {
                *count.entry(*datum).or_default() += 1;
            }
        }
        count.into_iter().max_by_key(|(_, n)| *n).map(|(datum, _)| datum)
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

    pub fn number_replaced_in(&self, kind: &crate::things::kinds::Kind, name: &str) -> Option<Layer> {
        let number = self.layer_of(kind.property(name)?.of.as_ref()?)?;
        let typed = |layer: &Layer| *layer != Layer::Supplied;
        let own = self.layer_of(name).as_ref().is_some_and(typed) && !self.never_measured(kind, name);
        (typed(&number) && !own).then_some(number)
    }

    pub fn never_measured(&self, kind: &crate::things::kinds::Kind, name: &str) -> bool {
        let of_a_design = |p: &crate::things::kinds::Property| p.of.as_ref().and_then(|number| self.layer_of(number)) == Some(Layer::Designed);
        kind.property(name).is_some_and(|p| p.value_type() == crate::things::kinds::ValueType::Term && of_a_design(p))
    }

    pub fn value(&self, kind: &crate::things::kinds::Kind, name: &str) -> Value {
        if let Some(layer) = self.number_replaced_in(kind, name) {
            let tells = kind.property(name).is_some_and(|p| p.value_type() == crate::things::kinds::ValueType::Term);
            return if tells { Value::Text(layer.word().into()) } else { Value::Unknown(Reason::Absent) };
        }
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

    pub fn kept(&self, property: &str, layer: Layer) -> Option<&Kept> {
        let (_, value) = self.properties.get(property)?.iter().find(|(at, _)| *at == layer)?;
        self.kept.get(&(property.into(), layer)).filter(|kept| *value == *kept.read_as.as_ref().unwrap_or(&Kept::UNREAD))
    }

    pub fn unread(&self, property: &str, layer: Layer) -> bool {
        self.kept(property, layer).is_some_and(|kept| kept.read_as.is_none())
    }

    pub fn layer_of(&self, property: &str) -> Option<Layer> {
        self.properties.get(property)?.iter().map(|(l, _)| *l).max()
    }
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
