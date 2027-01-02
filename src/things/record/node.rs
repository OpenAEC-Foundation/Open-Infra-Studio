use std::collections::{BTreeMap, HashMap};

use ocs_plugin_api::host::codec::EntityType;
use ocs_plugin_api::host::{ExtendedDataRecord, XDataValue};
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use serde_json::{json, Map, Value as Json};
use uuid::Uuid;

use crate::datum::Datum;
use crate::lang::tr;
use crate::sources::people;
use crate::things::kinds::Kind;
use crate::things::place::hash_of;

use super::{packed, Cell, Elevation, Kept, Layer, Origin, Read, Reason, Record, Status, Target, Value};

pub const APP: &str = "IFCX";
const BUDGET: usize = 7_500;
const ROOM_FOR_EDITS: usize = 1_500;
const GROUP: usize = 250;

const SUBJECT: &str = "openaec::drawing::subject";
const KIND: &str = "openaec::infra::kind";
const REVISION: &str = "openaec::infra::revision";
const FINGERPRINT: &str = "openaec::infra::fingerprint";
const STATUS: &str = "openaec::infra::status";
const ORIGIN: &str = "openaec::infra::origin";
const STATEMENTS: &str = "openaec::infra::statements";
const LINKS: &str = "openaec::links";
const LINKED: &str = "openaec::links::";
const CLASS: &str = "bsi::ifc::class";
const PREDEFINED: &str = "bsi::ifc::prop::PredefinedType";
const CLASSES: &str = "https://identifier.buildingsmart.org/uri/buildingsmart/ifc/4.3/class/";
const NOT_IN_FILE: &str = "not-in-file";
const NO_DATUM: &str = "";
const COLUMNS_LEFT_OUT: &str = "columns_left_out";

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Carried {
    #[serde(skip_serializing_if = "Map::is_empty")]
    attributes: Map<String, Json>,
    #[serde(skip_serializing_if = "Option::is_none")]
    subject: Option<Subject>,
    #[serde(flatten)]
    own: Map<String, Json>,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Subject {
    attributes: Map<String, Json>,
    #[serde(flatten)]
    members: Map<String, Json>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Given<'a> {
    #[serde(borrow)]
    subject: Option<GivenSubject<'a>>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct GivenSubject<'a> {
    #[serde(borrow)]
    attributes: BTreeMap<String, &'a RawValue>,
    #[serde(flatten)]
    members: Map<String, Json>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Class {
    code: String,
    uri: String,
}

impl Class {
    fn of(code: &str) -> Class {
        Class { code: code.into(), uri: format!("{CLASSES}{code}") }
    }
}

#[derive(Serialize, Deserialize)]
struct Source {
    delivery: Uuid,
    form: String,
    layer: String,
    row: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    quality: Option<String>,
    content: String,
    #[serde(flatten)]
    more: Map<String, Json>,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Measured {
    #[serde(skip_serializing_if = "Option::is_none")]
    within: Option<f64>,
}

#[derive(Serialize, Deserialize)]
struct Statement {
    property: String,
    layer: Layer,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    measured: Option<Measured>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    number: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    datum: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    rows: Option<Vec<Vec<Field>>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    none: Option<String>,
    #[serde(flatten)]
    more: Map<String, Json>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Field {
    Number(f64),
    Text(String),
}

fn text_of(r: &ExtendedDataRecord) -> String {
    r.values.iter().filter_map(|v| if let XDataValue::String(s) = v { Some(s.as_str()) } else { None }).collect()
}

fn data(e: &EntityType) -> Option<String> {
    e.common().extended_data.get_record(APP).map(text_of)
}

pub fn carried_by(e: &EntityType) -> bool {
    e.common().extended_data.get_record(packed::APP).is_some() || data(e).is_some_and(|text| text.contains(KIND))
}

pub const STORES: [&str; 2] = [APP, packed::APP];

pub fn drawn_here() -> Result<bool, String> {
    let carrying = |store: &str| crate::bridge::query_page(&serde_json::json!({ "xdata_app": store, "limit": 1 }));
    Ok(STORES.iter().map(|store| carrying(store)).collect::<Result<Vec<_>, _>>()?.iter().any(|page| page.count > 0))
}

pub fn is_store(application: &str) -> bool {
    STORES.contains(&application)
}

pub fn of(e: &EntityType) -> Option<Read> {
    let text = data(e).filter(|text| text.contains(KIND));
    let read = match (text, e.common().extended_data.get_record(packed::APP)) {
        (Some(text), _) => match read(&text) {
            Ok(record) => Read::Thing(record),
            Err(why) => Read::Broken(why),
        },
        (None, Some(old)) => packed::read(old),
        (None, None) => return None,
    };
    Some(match read {
        Read::Thing(mut record) => {
            if let Some(origin) = &mut record.origin {
                origin.source = origin.source.take().map(people::without_address);
            }
            for (_, target) in &mut record.relations {
                if let Target::Source(number) = target {
                    *number = people::without_address(std::mem::take(number));
                }
            }
            Read::Thing(record)
        }
        broken => broken,
    })
}

pub fn take_from(e: &mut EntityType) {
    e.common_mut().extended_data.remove_record(packed::APP);
    let Some(text) = data(e).filter(|text| text.contains(KIND)) else { return };
    let mut carried: Carried = serde_json::from_str(&text).unwrap_or_default();
    carried.attributes.remove(SUBJECT);
    carried.subject = None;
    if carried.attributes.is_empty() && carried.own.is_empty() {
        e.common_mut().extended_data.remove_record(APP);
    } else if let Ok(text) = serde_json::to_string(&carried) {
        e.common_mut().extended_data.upsert_record(groups(&text));
    }
}

fn size(carried: &Carried) -> Result<usize, String> {
    serde_json::to_string(carried).map(|text| text.len()).map_err(|e| e.to_string())
}

fn fitting(carried: &Carried) -> Result<ExtendedDataRecord, String> {
    let text = serde_json::to_string(carried).map_err(|e| e.to_string())?;
    if text.len() > BUDGET {
        return Err(format!("record of {} bytes, more than {BUDGET}", text.len()));
    }
    Ok(groups(&text))
}

fn groups(text: &str) -> ExtendedDataRecord {
    let mut r = ExtendedDataRecord::new(APP);
    let mut rest = text;
    while !rest.is_empty() {
        let mut end = rest.len().min(GROUP);
        while !rest.is_char_boundary(end) {
            end -= 1;
        }
        let (group, after) = rest.split_at(end);
        r.add_value(XDataValue::String(group.into()));
        rest = after;
    }
    r
}

pub struct Node(ExtendedDataRecord);

impl Node {
    pub fn onto(&self, e: &mut EntityType) -> Result<(), String> {
        let own = match data(e).map(|text| (text.contains(KIND), serde_json::from_str::<Carried>(&text))) {
            Some((false, Err(why))) => return Err(format!("{}: {why}", tr("IFCX-inhoud van een ander programma is niet te lezen", "IFCX content of another program cannot be read"))),
            carried => carried.and_then(|(_, carried)| carried.ok()),
        }
        .filter(|c| !c.own.is_empty() || c.attributes.keys().any(|k| k != SUBJECT));
        let x = &mut e.common_mut().extended_data;
        x.remove_record(packed::APP);
        x.upsert_record(match own {
            None => self.0.clone(),
            Some(mut carried) => {
                let node: Carried = serde_json::from_str(&text_of(&self.0)).map_err(|e| e.to_string())?;
                carried.attributes.extend(node.attributes);
                carried.subject = node.subject;
                fitting(&carried)?
            }
        });
        Ok(())
    }
}

fn number(n: f64) -> Result<Json, String> {
    serde_json::Number::from_f64(n).map(Json::Number).ok_or_else(|| format!("{n} is no number to keep"))
}

fn word<T: Serialize>(value: T) -> String {
    serde_json::to_value(value).ok().and_then(|v| v.as_str().map(str::to_string)).unwrap_or_default()
}

fn meant<T: serde::de::DeserializeOwned>(word: &str) -> Result<T, String> {
    serde_json::from_value(Json::String(word.into())).map_err(|e| e.to_string())
}

fn datum_from(text: &str) -> Result<Datum, String> {
    Datum::named(text).ok_or_else(|| format!("datum {text:?}"))
}

fn fields(rows: &[Vec<Cell>]) -> Vec<Vec<Field>> {
    rows.iter()
        .map(|row| {
            row.iter()
                .map(|cell| match cell {
                    Cell::Number(n) => Field::Number(*n),
                    Cell::Text(t) => Field::Text(t.clone()),
                })
                .collect()
        })
        .collect()
}

fn cells(rows: Vec<Vec<Field>>) -> Vec<Vec<Cell>> {
    rows.into_iter()
        .map(|row| {
            row.into_iter()
                .map(|field| match field {
                    Field::Number(n) => Cell::Number(n),
                    Field::Text(t) => Cell::Text(t),
                })
                .collect()
        })
        .collect()
}

impl Statement {
    fn new(property: &str, layer: Layer) -> Statement {
        Statement { property: property.into(), layer, measured: None, number: None, datum: None, text: None, rows: None, none: None, more: Map::new() }
    }

    fn valued(property: &str, layer: Layer, value: &Value) -> Statement {
        let mut s = Statement::new(property, layer);
        match value {
            Value::Number(n) => s.number = Some(*n),
            Value::Elevation(e) => {
                s.number = Some(e.metres);
                s.datum = Some(e.datum.map_or_else(|| NO_DATUM.into(), |d| d.to_string()));
            }
            Value::Text(t) => s.text = Some(t.clone()),
            Value::Table(rows) => s.rows = Some(fields(rows)),
            Value::Unknown(reason) => s.none = Some(word(reason)),
        }
        s
    }

    fn value(self) -> Result<Option<Value>, String> {
        Ok(match self {
            Statement { none: Some(reason), .. } => Some(Value::Unknown(meant::<Reason>(&reason)?)),
            Statement { number: Some(n), datum: Some(datum), .. } if datum == NO_DATUM => Some(Value::Elevation(Elevation::new(n, None))),
            Statement { number: Some(n), datum: Some(datum), .. } => Some(Value::Elevation(Elevation::new(n, Some(datum_from(&datum)?)))),
            Statement { number: Some(n), .. } => Some(Value::Number(n)),
            Statement { text: Some(t), .. } => Some(Value::Text(t)),
            Statement { rows: Some(rows), .. } => Some(Value::Table(cells(rows))),
            _ => None,
        })
    }
}

fn attribute(value: &Value) -> Result<Option<Json>, String> {
    Ok(Some(match value {
        Value::Number(n) => number(*n)?,
        Value::Text(t) => Json::String(t.clone()),
        Value::Elevation(e) => match e.datum {
            Some(datum) => json!({"value": number(e.metres)?, "datum": datum.to_string()}),
            None => json!({"value": number(e.metres)?}),
        },
        Value::Table(rows) => serde_json::to_value(fields(rows)).map_err(|e| e.to_string())?,
        Value::Unknown(_) => return Ok(None),
    }))
}

fn value_of(attribute: &Json) -> Option<Value> {
    match attribute {
        Json::Number(n) => n.as_f64().map(Value::Number),
        Json::String(t) => Some(Value::Text(t.clone())),
        Json::Object(level) => {
            let metres = level.get("value").and_then(Json::as_f64)?;
            let datum = level.get("datum").map(|d| d.as_str().and_then(Datum::named).ok_or(())).transpose().ok()?;
            Some(Value::Elevation(Elevation::new(metres, datum)))
        }
        Json::Array(_) => Vec::<Vec<Field>>::deserialize(attribute).ok().map(|rows| Value::Table(cells(rows))),
        _ => None,
    }
}

fn has_more(attribute: &Json) -> bool {
    attribute.as_object().is_some_and(|level| level.keys().any(|key| key != "value" && key != "datum"))
}

struct Said {
    layer: Layer,
    measured: Option<Measured>,
    kept: Kept,
}

impl Said {
    fn of(statement: &Json) -> Said {
        let whole = |without: &[&str]| -> Map<String, Json> { statement.as_object().into_iter().flatten().filter(|(name, _)| !without.contains(&name.as_str())).map(|(name, v)| (name.clone(), v.clone())).collect() };
        let Ok(mut said) = Statement::deserialize(statement) else {
            let layer = statement.get("layer").and_then(|layer| Layer::deserialize(layer).ok());
            let more = whole(if layer.is_some() { &["property", "layer"] } else { &["property"] });
            return Said { layer: layer.unwrap_or(Layer::Corrected), measured: None, kept: Kept { more, ..Kept::default() } };
        };
        let (layer, measured, more) = (said.layer, said.measured.take(), std::mem::take(&mut said.more));
        let kept = match said.value() {
            Ok(read_as) => Kept { read_as, more, attribute: None },
            Err(_) => Kept { more: whole(&["property", "layer", "measured"]), ..Kept::default() },
        };
        Said { layer, measured, kept }
    }
}

fn kept(out: &mut Map<String, Json>, name: &str) -> Vec<Json> {
    match out.remove(name) {
        Some(Json::Array(theirs)) => theirs,
        _ => Vec::new(),
    }
}

fn mark_of(text: &str) -> String {
    format!("{:016x}", hash_of(text))
}

fn space(kind: &str) -> String {
    format!("openaec::infra::{}::", kind.split('@').next().unwrap_or(kind))
}

impl Record {
    pub fn node(&self, thing: Uuid, kind: &Kind) -> Result<Node, String> {
        fitting(&self.carried(thing, kind)?).map(Node)
    }

    fn carried(&self, thing: Uuid, kind: &Kind) -> Result<Carried, String> {
        let subject = Subject { attributes: self.attributes(kind)?, members: self.members.clone() };
        let mut carried = Carried { subject: Some(subject), ..Carried::default() };
        carried.attributes.insert(SUBJECT.into(), json!(thing));
        Ok(carried)
    }

    pub fn leave_out_columns_that_do_not_fit(&mut self, chosen: &[String], thing: Uuid, kind: &Kind) -> Result<(), String> {
        self.leave_out_columns_above(BUDGET - ROOM_FOR_EDITS, chosen, thing, kind)
    }

    pub fn leave_out_columns_added_to(&mut self, before: &Record, chosen: &[String], thing: Uuid, kind: &Kind) -> Result<(), String> {
        let had: HashMap<&String, &Json> = before.source_columns().collect();
        let brings_more = self.source_columns().any(|(name, value)| had.get(name) != Some(&value));
        self.leave_out_columns_above(if brings_more { BUDGET - ROOM_FOR_EDITS } else { BUDGET }, chosen, thing, kind)
    }

    fn leave_out_columns_above(&mut self, most: usize, chosen: &[String], thing: Uuid, kind: &Kind) -> Result<(), String> {
        while self.source_columns().next().is_some() {
            let Some(excess) = size(&self.carried(thing, kind)?)?.checked_sub(most).filter(|excess| *excess > 0) else { return Ok(()) };
            let mut largest: Vec<(String, String)> = self.source_columns().map(|(name, value)| (name.clone(), value.to_string())).collect();
            largest.sort_by_key(|(name, text)| (chosen.contains(name), std::cmp::Reverse(text.len())));
            let mut freed = 0;
            for (name, text) in largest {
                if freed >= excess { break; }
                freed += text.len();
                self.leave_out_column(name, &text);
            }
        }
        if size(&self.carried(thing, kind)?)? > BUDGET {
            if let Some(origin) = &mut self.origin { origin.more.remove(COLUMNS_LEFT_OUT); }
        }
        Ok(())
    }

    fn leave_out_column(&mut self, name: String, text: &str) {
        let Some(origin) = &mut self.origin else { return };
        for kept in ["columns", "column_dates"] {
            if let Some(columns) = origin.more.get_mut(kept).and_then(Json::as_object_mut) { columns.remove(&name); }
        }
        origin.more.entry(COLUMNS_LEFT_OUT).or_insert_with(|| json!({}))[name] = json!(mark_of(text));
    }

    pub fn replace_source_column(&mut self, name: &str, value: Option<&Json>) {
        let Some(origin) = &mut self.origin else { return };
        for part in ["columns", "column_dates", COLUMNS_LEFT_OUT] {
            let Some(columns) = origin.more.get_mut(part).and_then(Json::as_object_mut) else { continue };
            columns.remove(name);
            if columns.is_empty() { origin.more.remove(part); }
        }
        let Some(value) = value else { return };
        origin.more.entry("columns").or_insert_with(|| json!({}))[name] = value.clone();
        if let Some(date) = super::source_date(name, value) { origin.more.entry("column_dates").or_insert_with(|| json!({}))[name] = json!(date); }
    }

    pub fn columns_left_out(&self) -> impl Iterator<Item = &String> {
        self.marks_of_columns_left_out().map(|(name, _)| name)
    }

    pub fn left_out(&self, column: &str, value: &Json) -> bool {
        self.marks_of_columns_left_out().any(|(name, mark)| name == column && *mark == mark_of(&value.to_string()))
    }

    fn marks_of_columns_left_out(&self) -> impl Iterator<Item = (&String, &Json)> {
        self.origin.iter().filter_map(|o| o.more.get(COLUMNS_LEFT_OUT)?.as_object()).flatten()
    }

    fn attributes(&self, kind: &Kind) -> Result<Map<String, Json>, String> {
        let mut out = self.others.clone();
        let mut statements = Vec::new();
        let (class, predefined) = match &kind.ifc {
            Some(ifc) => {
                out.remove(CLASS);
                out.remove(PREDEFINED);
                (Some(&ifc.class), ifc.predefined.as_ref())
            }
            None => (self.class.as_ref(), self.predefined.as_ref()),
        };
        if let Some(class) = class {
            out.insert(CLASS.into(), json!(Class::of(class)));
        }
        if let Some(predefined) = predefined {
            out.insert(PREDEFINED.into(), json!(predefined));
        }
        out.insert(KIND.into(), json!(self.kind));
        out.insert(REVISION.into(), json!(self.rev));
        out.insert(FINGERPRINT.into(), json!(format!("{:016x}", self.fp)));
        if let Some(o) = &self.origin {
            let source = Source { delivery: o.delivery, form: o.form.clone(), layer: o.layer.clone(), row: o.row, id: o.source.clone(), version: o.version.clone(), quality: o.quality.clone(), content: format!("{:016x}", o.content), more: o.more.clone() };
            out.insert(ORIGIN.into(), serde_json::to_value(source).map_err(|e| e.to_string())?);
        }
        let counting = self.status.iter().map(|(layer, _)| *layer).max();
        for (layer, status) in &self.status {
            if Some(*layer) == counting {
                out.insert(STATUS.into(), json!(status));
                if *layer != Layer::Supplied {
                    statements.push(Statement::new(STATUS, *layer));
                }
            } else {
                statements.push(Statement { text: Some(word(status)), ..Statement::new(STATUS, *layer) });
            }
        }
        let space = space(&self.kind);
        for (name, values) in &self.properties {
            let property = format!("{space}{name}");
            let counting = values.iter().map(|(layer, _)| *layer).max();
            for (layer, value) in values {
                let kept = self.kept(name, *layer);
                let mut statement = Statement::valued(&property, *layer, value);
                if Some(*layer) == counting {
                    if let Some(json) = kept.and_then(|kept| kept.attribute.clone()).map_or_else(|| attribute(value), |json| Ok(Some(json)))? {
                        out.insert(property.clone(), json);
                        statement = Statement::new(&property, *layer);
                    }
                }
                if kept.is_some_and(|kept| kept.read_as.is_none() && kept.attribute.is_none()) {
                    statement = Statement::new(&property, *layer);
                }
                statement.measured = self.measured.get(name).filter(|_| *layer == Layer::Supplied).map(|within| Measured { within: *within });
                statement.more = kept.map(|kept| kept.more.clone()).unwrap_or_default();
                if *layer != Layer::Supplied || Some(*layer) != counting || statement.measured.is_some() || statement.none.is_some() || !statement.more.is_empty() {
                    statements.push(statement);
                }
            }
        }
        let mut links = kept(&mut out, LINKS);
        for (role, target) in &self.relations {
            match target {
                Target::Thing(id) => links.push(json!({"relation": role, "target": id})),
                Target::Source(id) => statements.push(Statement { text: Some(id.clone()), none: Some(NOT_IN_FILE.into()), ..Statement::new(&format!("{LINKED}{role}"), Layer::Supplied) }),
            }
        }
        if !links.is_empty() {
            out.insert(LINKS.into(), Json::Array(links));
        }
        let mut said = statements.iter().map(serde_json::to_value).collect::<Result<Vec<_>, _>>().map_err(|e| e.to_string())?;
        said.extend(kept(&mut out, STATEMENTS));
        if !said.is_empty() {
            out.insert(STATEMENTS.into(), Json::Array(said));
        }
        Ok(out)
    }
}

fn meaning<'a, T: Deserialize<'a>>(name: &str, raw: &'a RawValue) -> Result<T, String> {
    serde_json::from_str(raw.get()).map_err(|e| format!("{name}: {e}"))
}

fn read(text: &str) -> Result<Record, String> {
    let given: Given = serde_json::from_str(text).map_err(|e| e.to_string())?;
    let GivenSubject { mut attributes, members } = given.subject.ok_or("no subject")?;
    let kind: String = attributes.remove(KIND).and_then(|v| meaning(KIND, v).ok()).ok_or("no kind")?;
    let mut record = Record::new(&kind);
    record.members = members;
    if let Some(rev) = attributes.remove(REVISION).and_then(|v| meaning::<u64>(REVISION, v).ok()) {
        record.rev = rev as u32;
    }
    if let Some(fp) = attributes.remove(FINGERPRINT).and_then(|v| meaning::<String>(FINGERPRINT, v).ok()) {
        record.fp = hexadecimal(&fp)?;
    }
    if let Some(origin) = attributes.remove(ORIGIN) {
        let s: Source = meaning(ORIGIN, origin)?;
        record.origin = Some(Origin { form: s.form, layer: s.layer, delivery: s.delivery, row: s.row, content: hexadecimal(&s.content)?, source: s.id, version: s.version, quality: s.quality, more: s.more });
    }
    if let Some(class) = attributes.get(CLASS).and_then(|v| meaning::<Class>(CLASS, v).ok()).filter(|c| c.uri.strip_prefix(CLASSES) == Some(c.code.as_str())) {
        attributes.remove(CLASS);
        record.class = Some(class.code);
    }
    if let Some(predefined) = attributes.get(PREDEFINED).and_then(|v| meaning(PREDEFINED, v).ok()) {
        attributes.remove(PREDEFINED);
        record.predefined = Some(predefined);
    }
    if let Some(links) = attributes.remove(LINKS).and_then(|v| meaning::<Vec<Json>>(LINKS, v).ok()) {
        let (ours, theirs): (Vec<_>, Vec<_>) = links.into_iter().map(|link| (linked(&link), link)).partition(|(ours, _)| ours.is_some());
        record.relations.extend(ours.into_iter().filter_map(|(link, _)| link));
        if !theirs.is_empty() {
            record.others.insert(LINKS.into(), theirs.into_iter().map(|(_, link)| link).collect());
        }
    }
    let space = space(&kind);
    let statements: Vec<Json> = attributes.remove(STATEMENTS).map(|v| meaning(STATEMENTS, v)).transpose()?.unwrap_or_default();
    let mut own: BTreeMap<String, Vec<Json>> = attributes.keys().filter(|key| key.starts_with(&space)).map(|key| (key.clone(), Vec::new())).collect();
    let mut theirs = Vec::new();
    let mut layer_of_status = Layer::Supplied;
    for statement in statements {
        let property = statement.get("property").and_then(Json::as_str).unwrap_or_default();
        if property.starts_with(&space) {
            own.entry(property.into()).or_default().push(statement);
        } else if property == STATUS || property.starts_with(LINKED) {
            let s: Statement = serde_json::from_value(statement).map_err(|e| format!("{STATEMENTS}: {e}"))?;
            if let Some(role) = s.property.strip_prefix(LINKED) {
                record.relations.push((role.into(), Target::Source(s.text.unwrap_or_default())));
                continue;
            }
            let layer = s.layer;
            match s.value()? {
                Some(Value::Text(status)) => record.status.push((layer, meant(&status)?)),
                None => layer_of_status = layer.max(layer_of_status),
                _ => return Err(format!("statement on {STATUS}")),
            }
        } else {
            theirs.push(statement);
        }
    }
    if let Some(status) = attributes.remove(STATUS).and_then(|v| meaning::<String>(STATUS, v).ok()) {
        record.status.push((layer_of_status, meant::<Status>(&status)?));
        record.status.sort_by_key(|(layer, _)| *layer);
    }
    for (key, statements) in own {
        let attribute: Option<Json> = attributes.remove(&key).map(|raw| meaning(&key, raw)).transpose()?;
        let name = &key[space.len()..];
        let mut layers: BTreeMap<Layer, Kept> = BTreeMap::new();
        for statement in statements {
            let said = Said::of(&statement);
            if layers.contains_key(&said.layer) {
                theirs.push(statement);
                continue;
            }
            if let Some(measured) = said.measured {
                record.measured.insert(name.into(), measured.within);
            }
            layers.insert(said.layer, said.kept);
        }
        if let Some(json) = attribute {
            let layer = layers.iter().rev().find(|(_, kept)| kept.read_as.is_none()).map_or(Layer::Supplied, |(layer, _)| *layer);
            let kept = layers.entry(layer).or_default();
            kept.read_as = value_of(&json);
            kept.attribute = (kept.read_as.is_none() || has_more(&json)).then_some(json);
        }
        for (layer, kept) in layers {
            record.set(name, layer, kept.read_as.clone().unwrap_or(Kept::UNREAD));
            if kept.read_as.is_none() || !kept.more.is_empty() || kept.attribute.is_some() {
                record.kept.insert((name.into(), layer), kept);
            }
        }
    }
    if !theirs.is_empty() {
        record.others.insert(STATEMENTS.into(), Json::Array(theirs));
    }
    for (key, raw) in attributes {
        let json = meaning(&key, raw)?;
        record.others.insert(key, json);
    }
    Ok(record)
}

fn linked(link: &Json) -> Option<(String, Target)> {
    Some((link.get("relation")?.as_str()?.into(), Target::Thing(Uuid::parse_str(link.get("target")?.as_str()?).ok()?)))
}

fn hexadecimal(text: &str) -> Result<u64, String> {
    u64::from_str_radix(text, 16).map_err(|e| format!("{text}: {e}"))
}
