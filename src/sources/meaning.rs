use std::collections::{BTreeMap, BTreeSet};
use std::f64::consts::TAU;

use serde_json::{json, Map, Value as Json};

use crate::datum::Datum;
use crate::gis::crs;
use crate::lang::{tr, tr_format};
use crate::sources::apart;
use crate::sources::form::{self, Check, Direction, Expectation, Form, LineStart, Meaning, Missing, PropertySource, Sign, StartAt, StatusSource, Zero};

pub const STATUS: &str = "status";
pub const POSITION: &str = "position";
use crate::sources::city;
use crate::sources::fetch::Field;
use crate::sources::{columns, draft, people, propose};
use crate::things::body::Body;
use crate::things::kinds::{tokens, Kind, Kinds, LineEnd, Property, Quantity, Shape, ValueType};
use crate::things::units::Unit;
use crate::things::moment::{self, DateFrom};
use crate::things::record::{Elevation, Reason, Status, Value};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Vertex {
    pub x: f64,
    pub y: f64,
    pub z: Option<f64>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Geometry {
    Point(Vertex),
    Line(Vec<Vertex>),
    Ring(Vec<Vertex>),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Part {
    pub geometry: Geometry,
    pub hole_of: Option<usize>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Thing {
    pub row: usize,
    pub kind: String,
    pub identifier: Option<String>,
    pub version: Option<String>,
    pub quality: Option<String>,
    pub status: Status,
    pub properties: BTreeMap<String, Value>,
    pub relations: BTreeMap<String, String>,
    pub parts: Vec<Part>,
    pub measured: BTreeMap<String, Option<f64>>,
    pub body: Option<Body>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Refused {
    pub row: usize,
    pub identifier: Option<String>,
    pub shown_name: Option<String>,
    pub reason: String,
    pub cause: String,
    pub word: Option<String>,
    pub supplier_fault: bool,
}

struct Refusal {
    reason: String,
    cause: String,
    word: Option<String>,
}

impl From<String> for Refusal {
    fn from(reason: String) -> Self {
        Refusal { cause: reason.clone(), reason, word: None }
    }
}

impl From<&str> for Refusal {
    fn from(reason: &str) -> Self {
        reason.to_owned().into()
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Outcome {
    pub things: Vec<Thing>,
    pub refused: Vec<Refused>,
    pub absent_fields: BTreeSet<String>,
    pub own_ids: bool,
    pub unmapped: BTreeMap<String, BTreeMap<String, usize>>,
    pub unreadable: BTreeMap<String, BTreeMap<String, usize>>,
    pub unproven: Vec<String>,
    pub copies: usize,
    pub apart_by_number: usize,
    pub no_start: BTreeMap<usize, NoStart>,
    pub repeated: BTreeSet<String>,
    pub without_area: Vec<WithoutArea>,
    pub markers: Vec<Marker>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Marker {
    form: String,
    property: String,
    field: String,
    value: f32,
    rows: usize,
}

impl Marker {
    fn answer(&self) -> String {
        format!("QUESTION=properties.{}.missing.{} ANSWER=no", self.property, self.value)
    }

    fn is_said_in(&self, left_out: &[String]) -> bool {
        left_out.iter().any(|line| line.contains(&self.answer()))
    }

    fn says(&self, kind: &Kind) -> String {
        let Marker { form, property, field, value, rows } = self;
        let (title, answer) = (draft::property_name(kind, property), self.answer());
        let objects = if *rows == 1 { tr("object", "object") } else { tr("objecten", "objects") };
        tr_format!(
            "{title} onbekend bij {rows} {objects}: «{field}» is daar {value}, en dat betekent meestal niet gemeten. Is het een echte meting, geef dan >GIS_FORM_SAVE FORM={form} {answer} en werk de bron bij.",
            "{title} unknown for {rows} {objects}: «{field}» is {value} there, which usually means not measured. If it is a real measurement, give >GIS_FORM_SAVE FORM={form} {answer} and update the source."
        )
    }
}

fn with_its_markers_missing(form: &Form, meaning: &Meaning, features: &[Json], is_a_marker: &dyn Fn(&Marker) -> bool) -> (Meaning, Vec<Marker>) {
    let (mut meaning, mut found) = (meaning.clone(), Vec::new());
    for (name, source) in meaning.properties.iter_mut().filter(|(_, source)| source.unit.is_some() && source.classes.is_empty()) {
        let Some(field) = source.from.clone() else { continue };
        let written: Vec<(&Json, f32)> = features.iter().filter_map(|feature| {
            let raw = &feature["properties"][&field];
            let plain = source.decimal.zip(raw.as_str()).and_then(|(decimal, text)| decimal.plain(text)).map(Json::from);
            Some((raw, figures(plain.as_ref().unwrap_or(raw))?.0 as f32))
        }).collect();
        let numbers: Vec<f32> = written.iter().map(|(_, number)| *number).collect();
        for (value, _) in crate::gis::terrain::likely_empty(&numbers) {
            if value == 0.0 || source.measured.iter().any(|measured| *measured as f32 == value) {
                continue;
            }
            let explained = |raw: &Json| source.missing.iter().filter_map(Missing::marker).any(|marker| same(marker, raw));
            let unexplained: Vec<&Json> = written.iter().filter(|(raw, number)| *number == value && !explained(raw)).map(|(raw, _)| *raw).collect();
            if unexplained.is_empty() {
                continue;
            }
            let marker = Marker { form: form.id.clone(), property: name.clone(), field: field.clone(), value, rows: unexplained.len() };
            if !is_a_marker(&marker) {
                continue;
            }
            found.push(marker);
            for raw in unexplained {
                if !source.missing.iter().filter_map(Missing::marker).any(|marker| marker == raw) {
                    source.missing.push(Missing::Value(raw.clone()));
                }
            }
        }
    }
    (meaning, found)
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rings {
    pub holes: usize,
    pub parts: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub struct WithoutArea {
    pub object: String,
    pub rings: Rings,
}

impl WithoutArea {
    pub fn says(&self) -> String {
        let one_or_more = |n: usize, one: &str, more: &str| (n > 0).then(|| if n == 1 { format!("1 {one}") } else { format!("{n} {more}") });
        let what: Vec<String> = [
            one_or_more(self.rings.holes, tr("gat", "hole"), tr("gaten", "holes")),
            one_or_more(self.rings.parts, tr("los deel", "separate part"), tr("losse delen", "separate parts")),
        ].into_iter().flatten().collect();
        format!("{}: {} {}", self.object, what.join(tr(" en ", " and ")), tr("zonder oppervlak weggelaten (bij de bron niet meer dan een lijn of een punt); het object zelf is getekend.", "without an area left out (no more than a line or a point in the source); the object itself is drawn."))
    }
}

pub fn named_or_row(identifier: Option<&str>, row: usize) -> String {
    identifier.map_or_else(|| format!("{} {}", tr("rij", "row"), row + 1), str::to_owned)
}

pub const NAMED_AT_MOST: usize = 5;

pub const LISTED_AT_MOST: usize = 200;

pub fn some_of(names: &[String], all: usize) -> String {
    named_up_to(NAMED_AT_MOST, names, all)
}

pub fn listed_of(names: &[String], all: usize) -> String {
    named_up_to(LISTED_AT_MOST, names, all)
}

fn named_up_to(most: usize, names: &[String], all: usize) -> String {
    let named = names.iter().take(most).cloned().collect::<Vec<_>>().join(", ");
    match all.saturating_sub(names.len().min(most)) {
        0 => named,
        more => format!("{named}, +{more}"),
    }
}

pub fn in_short(line: &str) -> String {
    const SHORT: usize = 150;
    let Some((end, _)) = line.char_indices().nth(SHORT) else { return line.to_owned() };
    let cut = line[..end].rfind(' ').unwrap_or(end);
    format!("{}…", line[..cut].trim_end_matches([',', ' ']))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum NoStart {
    Apart,
    DrawnBothWays,
}

impl NoStart {
    pub const ALL: [NoStart; 2] = [NoStart::Apart, NoStart::DrawnBothWays];

    pub fn field(self) -> &'static str {
        match self {
            NoStart::Apart => "unjoined",
            NoStart::DrawnBothWays => "drawn_both_ways",
        }
    }

    pub fn says(self, count: usize) -> String {
        let what = match self {
            NoStart::Apart => tr("objecten komen in losse stukken die niet tot één lijn aansluiten", "objects come in separate parts that do not join into one line"),
            NoStart::DrawnBothWays => tr("objecten komen in stukken die wel tot één lijn aansluiten, maar niet allemaal in dezelfde richting getekend zijn; elk is als één lijn gelezen", "objects come in parts that do join into one line but are not all drawn in the same direction; each is read as one line"),
        };
        format!("{count} {what}; {}", tr("welk eind het begin is blijft onbekend, en daarmee wat de bron per eind opgeeft, zoals hoogtes", "which end is the start stays unknown, and with it what the source gives per end, such as levels"))
    }
}

impl Refused {
    pub fn called(&self) -> String {
        named_or_row(self.shown_name.as_deref(), self.row)
    }
}

impl Outcome {
    pub fn left_unknown(&self, kinds: &Kinds) -> Vec<String> {
        self.unknown_naming(NAMED_AT_MOST, kinds)
    }

    pub fn left_out_in_full(&self, kinds: &Kinds) -> Vec<String> {
        let mut causes: BTreeMap<&str, Vec<String>> = BTreeMap::new();
        for refused in &self.refused {
            let word = refused.word.as_ref().map_or_else(String::new, |word| format!(" («{word}»)"));
            causes.entry(&refused.cause).or_default().push(format!("{}{word}", refused.called()));
        }
        let refused = causes.into_iter().map(|(cause, called)| format!("{} {}, {cause}: {}.", called.len(), tr("niet geplaatst", "not placed"), listed_of(&called, called.len())));
        refused.chain(self.unknown_naming(LISTED_AT_MOST, kinds)).collect()
    }

    fn unknown_naming(&self, most: usize, kinds: &Kinds) -> Vec<String> {
        let Some(kind) = self.things.first().and_then(|thing| kinds.get(&thing.kind)) else { return Vec::new() };
        self.unmapped.iter().chain(&self.unreadable).map(|(name, written)| {
            let title = match name.as_str() {
                "start" => tr("Begin van de lijn", "Start of the line").to_owned(),
                name if kind.property(name).is_none() => tr("Status", "Status").to_owned(),
                name => draft::property_name(kind, name),
            };
            let mut words: Vec<(&String, &usize)> = written.iter().collect();
            words.sort_by(|a, b| b.1.cmp(a.1));
            let words: Vec<String> = words.into_iter().map(|(word, count)| format!("«{word}» ×{count}")).collect();
            let count: usize = written.values().sum();
            format!("{title} {} {count} {}: {}.", tr("onbekend bij", "unknown for"), if count == 1 { tr("object", "object") } else { tr("objecten", "objects") }, named_up_to(most, &words, words.len()))
        }).chain(self.markers.iter().map(|marker| marker.says(kind))).collect()
    }

    pub fn left_without_area(&self) -> Vec<String> {
        let more = self.without_area.len().saturating_sub(NAMED_AT_MOST);
        let rest = (more > 0).then(|| format!("{} {more} {}", tr("En nog", "And"), tr("objecten waarvan een ring zonder oppervlak is weggelaten.", "more objects of which a ring without an area was left out.")));
        self.without_area.iter().take(NAMED_AT_MOST).map(WithoutArea::says).chain(rest).collect()
    }

    pub fn named(&self, given: &str) -> Option<&Thing> {
        self.things.iter().find(|t| t.identifier.as_deref().is_some_and(|id| names(given, id)))
    }

    pub fn without(&self, field: &str) -> String {
        let why = match (field == super::form::OWN_ID, self.own_ids) {
            (true, _) => tr("de dienst geeft zijn objecten geen blijvend eigen nummer: het ontbreekt, of het is bij elk verzoek nieuw", "the service gives its objects no lasting id of their own: it is missing, or new with every request").to_owned(),
            (false, true) => format!("{} \"{}\"", tr("dit veld komt in geen enkel object voor. De objecten hebben wel een eigen nummer (id); is dat het nummer dat je bedoelt, schrijf dan als identifier:", "no object has this field. The objects do carry an id of their own; if that is the number you mean, write as identifier:"), super::form::OWN_ID),
            (false, false) => tr("dit veld komt in geen enkel object voor", "no object has this field").to_owned(),
        };
        format!("{field} · {why}")
    }

    pub fn without_start(&self) -> Vec<(NoStart, usize)> {
        NoStart::ALL.into_iter().map(|why| (why, self.no_start.values().filter(|w| **w == why).count())).filter(|(_, n)| *n > 0).collect()
    }
}

pub fn text(raw: &Json) -> Option<String> {
    match raw {
        Json::String(s) if !s.trim().is_empty() => Some(s.trim().to_owned()),
        Json::Number(n) => Some(n.as_f64().filter(|v| n.is_f64() && v.fract() == 0.0 && v.abs() < 2f64.powi(53)).map_or_else(|| n.to_string(), |v| format!("{v:.0}"))),
        Json::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

pub(crate) fn undotted(text: &str) -> &str {
    let text = text.trim();
    text.strip_suffix(".0").filter(|whole| whole.parse::<i64>().is_ok()).unwrap_or(text)
}

pub(crate) fn same_text(a: &str, b: &str) -> bool {
    undotted(a) == undotted(b)
}

pub(crate) fn listed<'a, T>(map: &'a BTreeMap<String, T>, word: &str) -> Option<&'a T> {
    map.get(word).or_else(|| map.iter().find(|(key, _)| same_text(key, word)).map(|(_, found)| found))
}

pub fn id(raw: &Json) -> Option<String> {
    text(raw).map(|id| if raw.is_number() { undotted(&id).to_owned() } else { id })
}

pub fn names(given: &str, identifier: &str) -> bool {
    let given = people::without_address(given.to_owned());
    given == identifier || given.split('/').map(undotted).eq(identifier.split('/'))
}

pub(crate) fn as_number(raw: &Json) -> Option<Json> {
    match raw {
        Json::Number(_) => Some(raw.clone()),
        _ => raw.as_str()?.trim().parse::<i64>().ok().map(Json::from).or_else(|| number(raw).map(Json::from)),
    }
}

pub(crate) fn number(raw: &Json) -> Option<f64> {
    match raw {
        Json::Number(n) => n.as_f64(),
        Json::String(s) => s.trim().parse().ok(),
        _ => None,
    }.filter(|v: &f64| v.is_finite())
}

pub(super) fn figures(raw: &Json) -> Option<(f64, &str)> {
    if let Some(found) = number(raw) {
        return Some((found, ""));
    }
    let text = raw.as_str()?.trim();
    let (figures, unit) = text.split_at(text.find(|c: char| c.is_alphabetic() || "%‰°'\"".contains(c)).unwrap_or(text.len()));
    let found = number(&Json::from(figures)).or_else(|| with_a_comma(figures.trim()))?;
    Some((found, unit.trim()))
}

pub(crate) fn bare_number(raw: &Json) -> Option<f64> {
    figures(raw).filter(|(_, unit)| unit.is_empty()).map(|(found, _)| found)
}

fn written(raw: &Json, property: &Property, stated: Option<&Unit>) -> Option<(f64, Option<Unit>)> {
    let (found, unit) = figures(raw)?;
    if unit.is_empty() {
        return Some((found, None));
    }
    let unit = match stated.filter(|stated| stated.is_called(unit)) {
        Some(stated) => stated.clone(),
        None => Unit::known(unit).filter(|unit| property.reads(unit))?,
    };
    Some((found, Some(unit)))
}

fn with_a_comma(figures: &str) -> Option<f64> {
    let (whole, part) = figures.split_once(',')?;
    let could_be_thousands = part.len() == 3 && whole.trim_start_matches('-') != "0";
    let only_digits = !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit());
    (only_digits && !could_be_thousands).then(|| number(&Json::from(format!("{whole}.{part}"))))?
}

fn is_no_date_at_all(text: &str) -> bool {
    let day = text.split(['T', ' ']).next().unwrap_or_default();
    let only_zeros = day.contains('0') && day.chars().all(|c| c == '0' || !c.is_alphanumeric());
    let year = day.split(['-', '/']).next().unwrap_or_default();
    let is_a_year = year.len() == 4 && year.len() < day.len() || day.len() == 8 && day.bytes().all(|b| b.is_ascii_digit());
    only_zeros || is_a_year && ["0000", "0001"].contains(&&year[..4])
}

fn as_a_date(text: &str) -> String {
    let only_digits = text.bytes().all(|b| b.is_ascii_digit());
    let is_a_month = |two: &str| matches!(two.parse(), Ok(1..=12));
    let year_and_month = || text.len() == 6 && matches!(text[..4].parse(), Ok(1800..=2100)) && is_a_month(&text[4..]);
    let could_be_a_day = || is_a_month(&text[2..4]);
    if only_digits && year_and_month() && !could_be_a_day() {
        return format!("{}-{}", &text[..4], &text[4..]);
    }
    let packed = only_digits && text.len() == 8;
    let known = |form: &str, upto: usize| chrono::NaiveDate::parse_from_str(&format!("{}{}", &text[..upto], &"00000101"[upto..]), "%Y%m%d").ok().map(|day| day.format(form).to_string());
    let date = match packed.then(|| (&text[4..6], &text[6..])) {
        Some(("00", "00")) => known("%Y", 4),
        Some((_, "00")) => known("%Y-%m", 6),
        Some(_) => known("%Y-%m-%d", 8),
        None => None,
    };
    date.unwrap_or_else(|| text.to_owned())
}

pub(crate) fn blank(raw: &Json) -> bool {
    raw.is_null() || raw.as_str().is_some_and(|s| s.trim().is_empty())
}

const UNKNOWN_IN_THEIR_WORDS: [&str; 45] = [
    "unknown", "unk", "not known", "unspecified", "not specified", "undetermined", "<null>", "null", "n/a", "onbekend", "niet bekend", "unbekannt", "nicht bekannt", "keine angabe",
    "inconnu", "inconnue", "indéterminé", "indéterminée", "non déterminé", "non renseigné", "non renseignée", "sin especificar", "desconocido", "desconocida", "sin información",
    "desconhecido", "desconhecida", "não informado", "sem informação", "sconosciuto", "sconosciuta", "non definito", "ei tiedossa", "tuntematon", "okänd", "okänt", "ukendt", "ukjent",
    "neznámý", "neznámé", "nieznany", "neznano", "ismeretlen", "teadmata", "necunoscut",
];

pub(crate) fn says_unknown(word: &str) -> bool {
    let word = word.trim().rsplit(['/', '#']).next().filter(|_| word.trim().starts_with("http")).unwrap_or(word.trim()).to_lowercase();
    UNKNOWN_IN_THEIR_WORDS.contains(&word.as_str())
}

fn is_only_a_mark(said: &str) -> bool {
    !said.contains(char::is_alphanumeric)
}

fn tells_no_number(said: &str) -> bool {
    says_unknown(said) || is_only_a_mark(said)
}

fn whole(raw: &Json) -> Option<i128> {
    const EXACT_BELOW: f64 = 9_007_199_254_740_992.0;
    let written = match raw {
        Json::Number(n) => n.as_i64().map(i128::from).or_else(|| n.as_u64().map(i128::from)),
        Json::String(s) => s.trim().parse().ok(),
        _ => None,
    };
    written.or_else(|| number(raw).filter(|v| v.fract() == 0.0 && v.abs() < EXACT_BELOW).map(|v| v as i128))
}

pub(crate) fn same(marker: &Json, raw: &Json) -> bool {
    match marker {
        Json::Number(m) => match (whole(marker), whole(raw)) {
            (Some(m), Some(r)) => m == r,
            _ => m.as_f64().zip(number(raw)).is_some_and(|(m, r)| (m - r).abs() <= 1e-6 * m.abs().max(1.0)),
        },
        Json::String(m) => raw.as_str().is_some_and(|r| r.trim() == m.trim()),
        Json::Bool(_) => marker == raw,
        _ => false,
    }
}

pub(crate) fn same_or_both_empty(marker: &Json, raw: &Json) -> bool {
    if marker.is_null() { blank(raw) } else { same(marker, raw) }
}

struct Reader<'a> {
    props: &'a Map<String, Json>,
    absent: &'a mut BTreeSet<String>,
    personal: bool,
}

impl Reader<'_> {
    fn get(&mut self, field: &str) -> &Json {
        match self.props.get(field) {
            Some(value) if self.personal && columns::contains_address(value) => &Json::Null,
            Some(value) => value,
            None => {
                self.absent.insert(field.to_owned());
                &Json::Null
            }
        }
    }

    fn number(&mut self, field: &str) -> Json {
        self.get(field);
        self.props.get(field).cloned().unwrap_or_default()
    }
}

fn filled(template: &str, reader: &mut Reader) -> Result<String, Reason> {
    let mut out = String::new();
    let mut rest = template;
    while let Some((before, after)) = rest.split_once('{') {
        let (field, after) = after.split_once('}').ok_or(Reason::Unreadable)?;
        let (field, width) = field.split_once(':').map_or((field, None), |(field, width)| (field, form::filled_to(width)));
        let said = text(reader.get(field)).ok_or(Reason::Absent)?;
        out.push_str(before);
        match width {
            Some(_) if said.bytes().any(|b| !b.is_ascii_digit()) => return Err(Reason::Unreadable),
            Some(width) => out.push_str(&format!("{said:0>width$}")),
            None => out.push_str(&said),
        }
        rest = after;
    }
    out.push_str(rest);
    Ok(out)
}

fn composed(template: &str, reader: &mut Reader) -> Result<String, Reason> {
    let mut out = String::new();
    for (piece, optional) in form::pieces(template).unwrap_or_default() {
        match filled(piece, reader) {
            Ok(part) => out.push_str(&part),
            Err(Reason::Absent) if optional => {}
            Err(why) => return Err(why),
        }
    }
    Ok(out)
}

fn as_the_supplier_wrote(source: &PropertySource, reader: &mut Reader) -> String {
    match (&source.from, &source.template) {
        (Some(field), _) => text(reader.get(field)).unwrap_or_default(),
        (None, Some(_)) => source.fields().iter().filter_map(|field| text(reader.get(field))).collect::<Vec<_>>().join(", "),
        (None, None) => String::new(),
    }
}

fn convert(source: &PropertySource, kind: &Kind, name: &str, reader: &mut Reader, z: Result<Option<f64>, Reason>) -> Value {
    let Some(property) = kind.property(name) else { return Value::Unknown(Reason::Unproven) };
    for missing in &source.missing {
        match missing {
            Missing::When(when) => {
                if when.holds(reader.get(&when.field)) {
                    return Value::Unknown(Reason::DeclaredEmpty);
                }
            }
            Missing::Together(rule) => {
                let written_here = source.from.as_deref().is_some_and(|field| same(&rule.value, reader.get(field)));
                if written_here && form::all_hold(&rule.within, |field| reader.get(field).clone()) {
                    return Value::Unknown(Reason::Sentinel);
                }
            }
            Missing::Outside(_) | Missing::Value(_) => {}
        }
    }
    let marked = |value: &Json| source.missing.iter().any(|m| matches!(m, Missing::Value(v) if same(v, value)));
    let composed = match source.template.as_deref().map(|template| composed(template, reader)).transpose() {
        Ok(composed) => composed.map(Json::from),
        Err(why) => return Value::Unknown(why),
    };
    if let Some(text) = composed.as_ref().filter(|_| property.value_type() == ValueType::Text) {
        return if marked(text) { Value::Unknown(Reason::Sentinel) } else { Value::Text(text.as_str().unwrap_or_default().to_owned()) };
    }
    if let Some(value) = &source.value {
        let fixed = value.as_str().unwrap_or_default();
        return Value::Text(if property.value_type() == ValueType::Date { moment::iso(fixed).unwrap_or_default() } else { fixed.to_owned() });
    }
    let raw = match (&source.from, source.geometry) {
        (Some(field), _) => reader.get(field).clone(),
        (None, Some(_)) => match z {
            Ok(z) => z.map(Json::from).unwrap_or(Json::Null),
            Err(reason) => return Value::Unknown(reason),
        },
        _ => composed.unwrap_or(Json::Null),
    };
    if blank(&raw) {
        return Value::Unknown(Reason::Absent);
    }
    if marked(&raw) {
        return Value::Unknown(Reason::Sentinel);
    }
    let raw = match (source.decimal, raw.as_str()) {
        (Some(decimal), Some(written)) => match decimal.plain(written) {
            Some(plain) => Json::from(plain),
            None if tells_no_number(written) => return Value::Unknown(Reason::Sentinel),
            None => return Value::Unknown(Reason::Unreadable),
        },
        _ => raw,
    };
    if source.decimal.is_some() && marked(&raw) {
        return Value::Unknown(Reason::Sentinel);
    }
    let raw = if source.classes.is_empty() {
        raw
    } else {
        match text(&raw).and_then(|word| source.classes.get(&word)) {
            Some(Some(bound)) => Json::from(*bound),
            Some(None) => return Value::Unknown(Reason::DeclaredEmpty),
            None => return Value::Unknown(Reason::Unmapped),
        }
    };
    match property.value_type() {
        ValueType::Text if raw.as_str().is_some_and(says_unknown) => Value::Unknown(Reason::Sentinel),
        ValueType::Text if name.ends_with("_year") && source.date == Some(DateFrom::Iso) => {
            text(&raw).and_then(|v| moment::iso(&v)).map(|d| Value::Text(d.chars().take(4).collect())).unwrap_or(Value::Unknown(Reason::Unreadable))
        }
        ValueType::Text if property.tells_a_date() && source.date.is_some() => {
            source.date.as_ref().and_then(|from| moment::since_1970(number(&raw)?, from, false)).map(Value::Text).unwrap_or(Value::Unknown(Reason::Unreadable))
        }
        ValueType::Text if property.tells_a_date() && text(&raw).is_some_and(|said| is_no_date_at_all(&said)) => Value::Unknown(Reason::Absent),
        ValueType::Text if property.tells_a_date() => text(&raw).map(|said| Value::Text(as_a_date(&said))).unwrap_or(Value::Unknown(Reason::Unreadable)),
        ValueType::Text => text(&raw).map(Value::Text).unwrap_or(Value::Unknown(Reason::Unreadable)),
        ValueType::Term => {
            let Some(mut word) = text(&raw) else { return Value::Unknown(Reason::Unreadable) };
            if source.uri_term {
                word = word.rsplit(['/', '#']).next().unwrap_or_default().to_owned();
            }
            let term = if source.map.is_empty() { property.terms.iter().find(|t| **t == word).cloned() } else { listed(&source.map, &word).cloned() };
            let untranslated = if says_unknown(&word) { Reason::Sentinel } else { Reason::Unmapped };
            term.map(Value::Text).unwrap_or(Value::Unknown(untranslated))
        }
        ValueType::Date if raw.as_str().is_some_and(says_unknown) => Value::Unknown(Reason::Sentinel),
        ValueType::Date if !matches!(source.date, Some(DateFrom::EpochS | DateFrom::EpochMs)) && text(&raw).is_some_and(|said| is_no_date_at_all(&said)) => Value::Unknown(Reason::Absent),
        ValueType::Date => {
            let read = match &source.date {
                Some(from @ (DateFrom::EpochS | DateFrom::EpochMs)) => number(&raw).and_then(|count| moment::since_1970(count, from, source.around_1970 == Some(true))),
                Some(DateFrom::Pattern(pattern)) => text(&raw).and_then(|said| moment::by_pattern(&said, pattern)),
                Some(DateFrom::Iso) | None => text(&raw).and_then(|said| moment::iso(&as_a_date(&said))),
            };
            let zone = source.day_in.as_deref().and_then(moment::zone);
            read.map(|read| zone.and_then(|zone| moment::day_in(&read, zone)).unwrap_or(read)).map(Value::Text).unwrap_or(Value::Unknown(Reason::Unreadable))
        }
        ValueType::Table => Value::Unknown(Reason::Absent),
        ValueType::Number if raw.as_str().is_some_and(tells_no_number) => Value::Unknown(Reason::Sentinel),
        ValueType::Number => {
            let (found, unit) = match written(&raw, property, source.unit.as_ref()) {
                Some((_, Some(unit))) if source.unit.as_ref().is_some_and(|stated| !stated.means(&unit)) => return Value::Unknown(Reason::Conflict),
                Some((_, Some(_))) if source.is_packed() => return Value::Unknown(Reason::Conflict),
                Some((found, Some(_))) if marked(&Json::from(found)) => return Value::Unknown(Reason::Sentinel),
                Some((found, unit)) => (source.unpacked(found), unit.or_else(|| source.unit.clone())),
                None => return Value::Unknown(Reason::Unreadable),
            };
            let found = if source.sign == Some(Sign::Opposite) { -found } else { found };
            let mut value = unit.map_or(found, |unit| property.from_unit(&unit, found));
            if property.quantity == Some(Quantity::Angle) {
                let zero = source.zero.map_or(0.0, Zero::from_east);
                value = match source.direction {
                    Some(Direction::Cw) => zero - value,
                    _ => zero + value,
                }
                .rem_euclid(TAU);
            }
            if property.possible.is_some_and(|[lo, hi]| !(lo..=hi).contains(&value)) {
                return Value::Unknown(Reason::OutOfRange);
            }
            if source.range.is_some_and(|[lo, hi]| !(lo..=hi).contains(&value)) {
                return Value::Unknown(Reason::OutOfRange);
            }
            for missing in &source.missing {
                if let Missing::Outside(rule) = missing {
                    if rule.removes(value, |field| reader.get(field).clone()) {
                        return Value::Unknown(Reason::OutOfRange);
                    }
                }
            }
            if property.quantity != Some(Quantity::Elevation) {
                return Value::Number(value);
            }
            let datum = match &source.datum_field {
                Some(field) => text(reader.get(field)).and_then(|d| listed(&source.datum_map, &d)).and_then(|d| Datum::written(d)),
                None => source.datum.as_deref().and_then(Datum::written),
            };
            Value::Elevation(Elevation::new(value, datum))
        }
    }
}

pub(crate) fn reaches_the_drawing(source: &PropertySource, kind: &Kind, name: &str, raw: &Json) -> bool {
    let props: Map<String, Json> = source.from.iter().map(|field| (field.clone(), raw.clone())).collect();
    let mut reader = Reader { props: &props, absent: &mut BTreeSet::new(), personal: false };
    !matches!(convert(source, kind, name, &mut reader, Ok(None)), Value::Unknown(_))
}

fn vertex(raw: &Json) -> Option<Vertex> {
    let c = raw.as_array()?;
    let at = |i: usize| c.get(i).and_then(Json::as_f64).filter(|v| v.is_finite());
    Some(Vertex { x: at(0)?, y: at(1)?, z: if c.len() > 2 { Some(at(2)?) } else { None } })
}

fn vertices(raw: &Json) -> Option<Vec<Vertex>> {
    raw.as_array()?.iter().map(vertex).collect()
}

fn signed_area(ring: &[Vertex]) -> f64 {
    let n = ring.len();
    (0..n).map(|i| ring[i].x * ring[(i + 1) % n].y - ring[(i + 1) % n].x * ring[i].y).sum::<f64>() / 2.0
}

fn inside(ring: &[Vertex], p: Vertex) -> bool {
    let n = ring.len();
    let mut result = false;
    for i in 0..n {
        let (a, b) = (ring[i], ring[(i + n - 1) % n]);
        if (a.y > p.y) != (b.y > p.y) && p.x < (b.x - a.x) * (p.y - a.y) / (b.y - a.y) + a.x {
            result = !result;
        }
    }
    result
}

fn rings(mut all: Vec<Vec<Vertex>>) -> Result<(Vec<Part>, Rings), String> {
    for ring in &mut all {
        if ring.len() > 1 && ring.first().map(|v| (v.x, v.y)) == ring.last().map(|v| (v.x, v.y)) {
            ring.pop();
        }
    }
    let (mut found, without_area): (Vec<_>, Vec<_>) = all.into_iter().partition(|ring| ring.len() >= 3 && signed_area(ring) != 0.0);
    if found.is_empty() {
        return Err(tr("het vlak heeft bij de bron geen oppervlak: elke ring is niet meer dan een lijn of een punt", "the area has no surface in the source: every ring is no more than a line or a point").into());
    }
    let mut left = Rings::default();
    let within_the_area = |v: &Vertex| found.iter().filter(|ring| inside(ring, *v)).count() % 2 == 1;
    for ring in without_area.iter().filter(|ring| !ring.is_empty()) {
        if ring.iter().any(within_the_area) {
            left.holes += 1;
        } else {
            left.parts += 1;
        }
    }
    found.sort_by(|a, b| signed_area(b).abs().total_cmp(&signed_area(a).abs()));
    let mut parent: Vec<Option<usize>> = vec![None; found.len()];
    let mut depth = vec![0usize; found.len()];
    for i in 0..found.len() {
        for j in (0..i).rev() {
            let within = found[i].iter().filter(|v| inside(&found[j], **v)).count();
            if within * 2 > found[i].len() {
                parent[i] = Some(j);
                depth[i] = depth[j] + 1;
                break;
            }
        }
    }
    let mut parts = Vec::new();
    for outer in (0..found.len()).filter(|i| depth[*i] % 2 == 0) {
        let at = parts.len();
        parts.push(Part { geometry: Geometry::Ring(found[outer].clone()), hole_of: None });
        for hole in (0..found.len()).filter(|h| parent[*h] == Some(outer) && depth[*h] % 2 == 1) {
            parts.push(Part { geometry: Geometry::Ring(found[hole].clone()), hole_of: Some(at) });
        }
    }
    Ok((parts, left))
}

fn equal_but_for_rounding(a: f64, b: f64) -> bool {
    (a - b).abs() <= 1e-10 * a.abs().max(1.0)
}

fn coincide(a: &[Vertex], b: &[Vertex]) -> bool {
    let together = |(p, q): (&Vertex, &Vertex)| {
        let heights = match (p.z, q.z) {
            (Some(p), Some(q)) => equal_but_for_rounding(p, q),
            (p, q) => p == q,
        };
        equal_but_for_rounding(p.x, q.x) && equal_but_for_rounding(p.y, q.y) && heights
    };
    a.len() == b.len() && a.iter().zip(b).all(together)
}

fn each_line_once(lines: Vec<Vec<Vertex>>) -> Vec<Vec<Vertex>> {
    let mut kept: Vec<Vec<Vertex>> = Vec::with_capacity(lines.len());
    for line in lines {
        if !kept.iter().any(|k| coincide(k, &line)) {
            kept.push(line);
        }
    }
    kept
}

pub(super) fn fits(kind: &Kind, geometry: &Json) -> bool {
    shape(kind, geometry).is_ok()
}

fn shape(kind: &Kind, geometry: &Json) -> Result<(Vec<Part>, Rings), String> {
    let wrong = || -> String { format!("{} · {}", kind.id(), tr("de geometrie past niet bij de vorm van de soort", "the geometry does not fit the kind's shape")) };
    let unreadable = || -> String { tr("onleesbare coördinaten", "unreadable coordinates").to_owned() };
    let coordinates = &geometry["coordinates"];
    let kind_of = geometry["type"].as_str().unwrap_or_default();
    let mut left = Rings::default();
    let mut area = |found: Option<Vec<Vec<Vertex>>>| {
        let (parts, without_area) = rings(found.ok_or_else(unreadable)?)?;
        left = without_area;
        Ok(parts)
    };
    let parts = match (kind.shape, kind_of) {
        (Shape::Point, "Point") => Ok(vec![Part { geometry: Geometry::Point(vertex(coordinates).ok_or_else(unreadable)?), hole_of: None }]),
        (Shape::Point, "MultiPoint") => match vertices(coordinates).ok_or_else(unreadable)?.as_slice() {
            [one] => Ok(vec![Part { geometry: Geometry::Point(*one), hole_of: None }]),
            _ => Err(wrong()),
        },
        (Shape::Line, "LineString") => Ok(vec![Part { geometry: Geometry::Line(vertices(coordinates).ok_or_else(unreadable)?), hole_of: None }]),
        (Shape::Line, "MultiLineString") => {
            let lines: Vec<Vec<Vertex>> = coordinates.as_array().ok_or_else(unreadable)?.iter().map(vertices).collect::<Option<_>>().ok_or_else(unreadable)?;
            Ok(each_line_once(lines).into_iter().map(|v| Part { geometry: Geometry::Line(v), hole_of: None }).collect())
        }
        (Shape::Area, "Polygon") => area(coordinates.as_array().ok_or_else(unreadable)?.iter().map(vertices).collect()),
        (Shape::Area, "MultiPolygon") => area(coordinates.as_array().ok_or_else(unreadable)?.iter()
            .flat_map(|p| p.as_array().into_iter().flatten()).map(vertices).collect()),
        _ => Err(wrong()),
    }?;
    let short = parts.iter().any(|p| matches!(&p.geometry, Geometry::Line(v) if v.len() < 2));
    if parts.is_empty() || short { Err(unreadable()) } else { Ok((parts, left)) }
}

fn z_at(parts: &[Part], end: Option<LineEnd>, equal_within: f64) -> Result<Option<f64>, Reason> {
    let vertices = |p: &Part| match &p.geometry {
        Geometry::Point(v) => vec![*v],
        Geometry::Line(v) | Geometry::Ring(v) => v.clone(),
    };
    match end {
        Some(LineEnd::Start) => Ok(parts.first().and_then(|p| vertices(p).first().and_then(|v| v.z))),
        Some(LineEnd::End) => Ok(parts.last().and_then(|p| vertices(p).last().and_then(|v| v.z))),
        None => {
            let Some(zs) = parts.iter().flat_map(vertices).map(|v| v.z).collect::<Option<Vec<f64>>>() else { return Ok(None) };
            let Some(first) = zs.first() else { return Ok(None) };
            if zs.iter().all(|z| (z - first).abs() <= equal_within) { Ok(Some(*first)) } else { Err(Reason::Conflict) }
        }
    }
}

fn line_start(meaning: &Meaning, unproven: &BTreeSet<String>, reader: &mut Reader, unmapped: &mut BTreeMap<String, BTreeMap<String, usize>>) -> Option<StartAt> {
    if unproven.contains("start") {
        return None;
    }
    match meaning.start.as_ref()? {
        LineStart::All(at) => Some(*at),
        LineStart::Field(map) => {
            let word = text(reader.get(&map.field))?;
            let found = listed(&map.map, &word).copied();
            if found.is_none() {
                *unmapped.entry("start".into()).or_default().entry(word).or_default() += 1;
            }
            found
        }
    }
}

fn start_at_last_vertex(parts: &mut [Part]) {
    parts.reverse();
    for part in parts {
        if let Geometry::Line(v) = &mut part.geometry {
            v.reverse();
        }
    }
}

const SAME_LEVEL: f64 = 0.001;
const JOINED_EXACTLY: f64 = 1e-9;
const JOINED_NEARLY: f64 = 1e-3;

#[derive(Clone, Copy, PartialEq)]
struct Step {
    part: usize,
    backwards: bool,
}

fn one_run(lines: &[&Vec<Vertex>], touch: &dyn Fn(&Vertex, &Vertex) -> bool) -> Option<Vec<Step>> {
    let entries: Vec<Step> = (0..lines.len()).flat_map(|part| [false, true].map(|backwards| Step { part, backwards })).collect();
    let vertex = |s: Step| if s.backwards { &lines[s.part][lines[s.part].len() - 1] } else { &lines[s.part][0] };
    let mut met: Vec<Option<Step>> = Vec::with_capacity(entries.len());
    for &entry in &entries {
        let others: Vec<Step> = entries.iter().copied().filter(|e| *e != entry && touch(vertex(entry), vertex(*e))).collect();
        match others.as_slice() {
            [] => met.push(None),
            [other] if other.part != entry.part => met.push(Some(*other)),
            _ => return None,
        }
    }
    let free: Vec<Step> = entries.iter().zip(&met).filter(|(_, m)| m.is_none()).map(|(e, _)| *e).collect();
    let [head, _] = free.as_slice() else { return None };
    let across = |s: Step| met[s.part * 2 + usize::from(!s.backwards)];
    let run: Vec<Step> = std::iter::successors(Some(*head), |s| across(*s)).collect();
    (run.len() == lines.len()).then_some(run)
}

fn joined(parts: &[Part]) -> Result<(Vec<Part>, Option<NoStart>), NoStart> {
    let lines: Vec<&Vec<Vertex>> = parts.iter().filter_map(|p| if let Geometry::Line(v) = &p.geometry { Some(v) } else { None }).collect();
    if lines.len() < 2 {
        return Ok((parts.to_vec(), None));
    }
    let apart = |a: &Vertex, b: &Vertex| (a.x - b.x).hypot(a.y - b.y);
    let length: f64 = lines.iter().flat_map(|l| l.windows(2)).map(|w| apart(&w[0], &w[1])).sum();
    let run = [JOINED_EXACTLY, JOINED_NEARLY].iter().find_map(|share| one_run(&lines, &|a, b| apart(a, b) <= share * length)).ok_or(NoStart::Apart)?;
    let backwards = run.iter().filter(|s| s.backwards).count();
    let steps = if backwards == run.len() { run.iter().rev().map(|s| Step { backwards: false, ..*s }).collect() } else { run };
    let doubt = (backwards > 0 && backwards < steps.len()).then_some(NoStart::DrawnBothWays);
    let line = |s: Step| {
        let mut line = lines[s.part].clone();
        if s.backwards {
            line.reverse();
        }
        Part { geometry: Geometry::Line(line), hole_of: None }
    };
    Ok((steps.into_iter().map(line).collect(), doubt))
}

fn status(meaning: &Meaning, personal: bool, unproven: &BTreeSet<String>, reader: &mut Reader, unmapped: &mut BTreeMap<String, BTreeMap<String, usize>>, on_layer: impl FnOnce() -> bool) -> Option<Status> {
    let status = meaning.status.as_ref()?;
    if let StatusSource::All { all } = status {
        return (!unproven.contains(STATUS)).then_some(*all);
    }
    let rules = status.rules();
    if matches!(status, StatusSource::Priority(_)) {
        if !on_layer() {
            return None;
        }
        for rule in rules.iter().filter(|rule| !rule.optional) {
            let value = reader.get(&rule.field);
            if blank(value) || !form::scalar(value) {
                return None;
            }
        }
    }
    for (i, rule) in rules.iter().enumerate() {
        if rule.optional && reader.props.get(&rule.field).is_none_or(blank) {
            continue;
        }
        if !unproven.is_empty() && unproven.contains(&status.claim(rule)) {
            return None;
        }
        let word = text(reader.get(&rule.field))?;
        if let Some(found) = listed(&rule.map, &word) {
            return Some(*found);
        }
        if let Some(recognised) = propose::status(&word).filter(|_| personal) {
            return Some(recognised);
        }
        if i + 1 == rules.len() {
            *unmapped.entry(status.claim(rule)).or_default().entry(word).or_default() += 1;
        }
    }
    None
}

pub fn identifier_of(form: &Form, layer: &str, feature: &Json) -> Option<String> {
    let meaning = form.meaning(layer)?;
    identifier(meaning, &meaning.withheld(form), |field| feature["properties"][field].clone())
}

pub(crate) fn shown_name(form: &Form, layer: &str, feature: &Json) -> Option<String> {
    identifier_of(form, layer, feature).filter(|_| !form.meaning(layer).is_some_and(|meaning| identifier_is_private(meaning, feature)))
}

pub(crate) fn shown_name_or_id(form: &Form, layer: &str, feature: &Json) -> Option<String> {
    if identifier_of(form, layer, feature).is_some() { shown_name(form, layer, feature) } else { id(&feature["id"]).map(people::without_address) }
}

fn identifier_is_private(meaning: &Meaning, feature: &Json) -> bool {
    meaning.identifier.iter().any(|field| columns::private(&Field { name: field.clone(), ..Field::default() }, std::slice::from_ref(feature)))
}

fn identifier(meaning: &Meaning, unproven: &BTreeSet<String>, mut get: impl FnMut(&str) -> Json) -> Option<String> {
    let parts: Vec<Json> = meaning.identifier.iter().map(|field| get(field)).collect();
    if unproven.contains("identifier") {
        return None;
    }
    identifier_from(&parts)
}

pub fn identifier_from(parts: &[Json]) -> Option<String> {
    let parts: Vec<String> = parts.iter().map(|part| id(part).map(people::without_address)).collect::<Option<_>>()?;
    (!parts.is_empty()).then(|| parts.join("/"))
}

fn thing(meaning: &Meaning, personal: bool, unproven: &BTreeSet<String>, kinds: &Kinds, row: usize, feature: &Json, outcome: &mut Outcome, on_layer: impl FnOnce() -> bool) -> Result<Thing, Refusal> {
    let Outcome { absent_fields: absent, unmapped, unreadable, no_start, without_area, .. } = outcome;
    let props = feature["properties"].as_object().ok_or_else(|| tr("object zonder eigenschappen", "object without properties").to_owned())?;
    let mut reader = Reader { props, absent, personal };
    let reference = match (&meaning.kind, &meaning.kind_from) {
        (Some(kind), _) => kind.clone(),
        (None, Some(from)) => {
            let word = text(reader.get(&from.field)).unwrap_or_default();
            listed(&from.map, &word).cloned().ok_or_else(|| Refusal {
                reason: format!("{} = {word} · {}", from.field, tr("geen soort voor deze waarde", "no kind for this value")),
                cause: format!("{} {}", tr("het formulier kent geen soort voor", "the form has no kind for"), from.field),
                word: Some(word),
            })?
        }
        (None, None) => return Err(tr("geen soort", "no kind").into()),
    };
    let kind = kinds.get(&reference).ok_or_else(|| format!("{reference} · {}", tr("onbekende soort", "unknown kind")))?;
    if feature["geometry"].is_null() {
        return Err(tr("object zonder geometrie", "object without geometry").into());
    }
    let (mut parts, rings) = shape(kind, &feature["geometry"])?;
    let mut start = if kind.has_ends() { line_start(meaning, unproven, &mut reader, unmapped) } else { Some(StartAt::FirstVertex) };
    if kind.has_ends() && parts.len() > 1 && start.is_some() {
        let doubt = match joined(&parts) {
            Ok((run, doubt)) => {
                parts = run;
                doubt
            }
            Err(apart) => Some(apart),
        };
        if let Some(why) = doubt {
            start = None;
            if ends_mapped(meaning, kind) {
                no_start.insert(row, why);
            }
        }
    }
    if start == Some(StartAt::LastVertex) {
        start_at_last_vertex(&mut parts);
    }
    let identifier = identifier(meaning, unproven, |field| reader.number(field));
    let version = meaning.version.as_ref().and_then(|f| text(reader.get(f)));
    let status = status(meaning, personal, unproven, &mut reader, unmapped, on_layer).unwrap_or(Status::Unknown);
    let mut properties = BTreeMap::new();
    for (name, source) in &meaning.properties {
        let end = kind.end_of(name);
        let level = |source: &PropertySource| {
            let size = kind.property(name).zip(source.unit.as_ref()).and_then(|(property, unit)| property.factor_from(unit)).unwrap_or(1.0);
            z_at(&parts, end, SAME_LEVEL / (size * source.scale.unwrap_or(1.0)).abs())
        };
        let first = convert(source, kind, name, &mut reader, level(source));
        let nothing = matches!(first, Value::Unknown(Reason::Absent | Reason::Sentinel | Reason::DeclaredEmpty));
        let second = source.otherwise.as_deref().filter(|_| nothing && !unproven.contains(&format!("properties.{name}.otherwise")));
        let (source, found) = match second {
            Some(next) => (next, convert(next, kind, name, &mut reader, level(next))),
            None => (source, first),
        };
        let mut value = match found {
            Value::Unknown(Reason::Sentinel) if unproven.contains(&format!("properties.{name}.missing")) => Value::Unknown(Reason::Unproven),
            said @ Value::Unknown(Reason::Absent | Reason::Sentinel | Reason::DeclaredEmpty) => said,
            _ if meaning.property_unproven(unproven, name) || (end.is_some() && start.is_none()) || !personal && meaning.definition_unproven(kind, unproven, name) => Value::Unknown(Reason::Unproven),
            value => value,
        };
        if value == Value::Unknown(Reason::Unmapped) {
            let word = source.from.as_ref().and_then(|field| text(reader.get(field))).unwrap_or_default();
            let word = if source.uri_term { word.rsplit(['/', '#']).next().unwrap_or_default().to_owned() } else { word };
            let recognised = kind.property(name).filter(|property| personal && property.value_type() == ValueType::Term).and_then(|property| propose::term(&word, property));
            value = recognised.map_or(value, Value::Text);
            if value == Value::Unknown(Reason::Unmapped) {
                *unmapped.entry(name.clone()).or_default().entry(word).or_default() += 1;
            }
        }
        if value == Value::Unknown(Reason::Unreadable) {
            let written = as_the_supplier_wrote(source, &mut reader);
            *unreadable.entry(name.clone()).or_default().entry(written).or_default() += 1;
        }
        properties.insert(name.clone(), value);
    }
    for (sum, a, b) in kind.sums() {
        let number = |n: &str| properties.get(n).and_then(Value::number);
        if let (Some((s, ds)), Some((x, dx)), Some((y, dy))) = (number(sum), number(a), number(b)) {
            let datums: BTreeSet<Datum> = [ds, dx, dy].into_iter().flatten().collect();
            if datums.len() <= 1 && !kind.consistent(s, x, y) {
                for name in [sum, a, b] {
                    properties.insert(name.to_owned(), Value::Unknown(Reason::Conflict));
                }
            }
        }
    }
    for (name, property) in &kind.properties {
        let Some(rule) = &property.at_least else { continue };
        let known = |n: &str| properties.get(n).and_then(Value::number);
        let (Some((value, _)), Some((of, _))) = (kind.resolve(name, &known), known(&rule.of)) else { continue };
        if value < rule.least(of) {
            for stated in kind.scaled_together(name).into_iter().filter(|n| properties.contains_key(*n)).map(str::to_owned).collect::<Vec<_>>() {
                properties.insert(stated, Value::Unknown(Reason::Conflict));
            }
        }
    }
    let mut relations = BTreeMap::new();
    for (role, relation) in meaning.relations.iter().filter(|(role, _)| !unproven.contains(&format!("relations.{role}")) && (start.is_some() || kind.role_end(role).is_none())) {
        let applies = relation.when().is_none_or(|when| when.iter().all(|(field, value)| text(reader.get(field)).is_some_and(|word| same_text(&word, value))));
        if let Some(target) = id(&reader.number(relation.field())).filter(|_| applies).map(people::without_address) {
            relations.insert(role.clone(), format!("src:{target}"));
        }
    }
    for field in meaning.keep.iter().flatten().cloned() {
        reader.get(&field);
    }
    let measured = properties.iter().filter(|(_, v)| !matches!(v, Value::Unknown(_))).filter_map(|(name, _)| meaning.measured(kind, name).map(|a| (name.clone(), a))).collect();
    let quality = meaning.quality.as_ref().and_then(|q| q.from.as_ref()).and_then(|f| text(reader.get(f))).map(|q| q.chars().take(200).collect());
    if rings != Rings::default() {
        without_area.push(WithoutArea { object: named_or_row(identifier.as_deref().filter(|_| !identifier_is_private(meaning, feature)), row), rings });
    }
    let body = kind.has_a_body().then(|| body_in_3d(meaning, kind, &properties, &feature[city::BODY])).flatten();
    Ok(Thing { row, kind: kind.id(), identifier, version, quality, status, properties, relations, parts, measured, body })
}

pub(super) fn levels_of_the_body<'a>(meaning: &'a Meaning, kind: &'a Kind) -> impl Iterator<Item = (&'a String, &'a PropertySource)> {
    meaning.properties.iter().filter(|(name, source)| {
        source.from.as_ref().is_some_and(|from| from.starts_with(city::OF_THE_BODY)) && kind.property(name).is_some_and(|property| property.quantity == Some(Quantity::Elevation))
    })
}

fn body_in_3d(meaning: &Meaning, kind: &Kind, properties: &BTreeMap<String, Value>, told: &Json) -> Option<Body> {
    let levels: Vec<(f64, Option<Datum>)> = levels_of_the_body(meaning, kind)
        .filter_map(|(name, source)| Some((source.unit.as_ref()?.to_si(), properties.get(name)?.number()?.1)))
        .collect();
    let (metres, datum) = *levels.iter().find(|(_, datum)| datum.is_some()).or(levels.first())?;
    Body::read(told, metres, datum)
}

fn told_as(feature: &Json, told: impl Fn(&str) -> bool) -> uuid::Uuid {
    let columns: Vec<(&String, &Json)> = feature["properties"].as_object().into_iter().flatten().filter(|(name, _)| told(name)).collect();
    crate::identity::derive(uuid::Uuid::nil(), &json!([feature["geometry"], feature[city::BODY], columns, feature[people::LEFT_OUT_HERE]["told"]]).to_string())
}

fn numbers_of_the_supplier(meaning: &Meaning, features: &[Json]) -> BTreeSet<String> {
    let names = features.iter().filter_map(|feature| feature["properties"].as_object()).flat_map(|told| told.keys()).collect::<BTreeSet<_>>();
    let always_the_id = |name: &str| features.iter().all(|feature| super::fetch::own_id(feature).is_some_and(|own| text(&feature["properties"][name]) == Some(own)));
    let mere = meaning.mere_numbers();
    names.into_iter().filter(|name| mere.contains(name) || columns::identifier_only(&tokens(name)) || always_the_id(name)).cloned().collect()
}

fn ends_mapped(meaning: &Meaning, kind: &Kind) -> bool {
    meaning.properties.keys().any(|p| kind.end_of(p).is_some()) || meaning.relations.keys().any(|r| kind.role_end(r).is_some())
}

pub fn objects(form: &Form, layer: &str, kinds: &Kinds, features: &[Json]) -> Result<Outcome, String> {
    read(form, layer, kinds, features, true, &|_| true)
}

pub fn of_each_row(form: &Form, layer: &str, kinds: &Kinds, features: &[Json]) -> Result<Outcome, String> {
    read(form, layer, kinds, features, false, &|_| true)
}

pub fn one_as_it_was_delivered(form: &Form, layer: &str, kinds: &Kinds, feature: &Json, left_out: &[String]) -> Result<Option<Thing>, String> {
    Ok(read(form, layer, kinds, std::slice::from_ref(feature), true, &|marker| marker.is_said_in(left_out))?.things.into_iter().next())
}

fn read(form: &Form, layer: &str, kinds: &Kinds, features: &[Json], once: bool, is_a_marker: &dyn Fn(&Marker) -> bool) -> Result<Outcome, String> {
    let meaning = form.meaning(layer).ok_or_else(|| format!("{layer} · {}", tr("geen betekenis voor deze laag", "no meaning for this layer")))?;
    let unproven = meaning.withheld(form);
    if form.delivery != form::Delivery::Objects {
        return Err(tr("Deze bron levert geen objecten.", "This source does not deliver objects.").into());
    }
    if let Some((kind, name)) = meaning.kinds_named().filter_map(|kind| kinds.get(kind)).find_map(|kind| Some((kind, meaning.properties.keys().find(|name| kind.property(name).is_none())?))) {
        return Err(format!("{} · {} {name}, {} {}", form.key(), tr("het formulier leest", "the form reads"), tr("maar die eigenschap staat niet in", "but that property is not in"), kind.id()));
    }
    let read_here = form.personal.then(|| with_its_markers_missing(form, meaning, features, is_a_marker));
    let (meaning, markers) = read_here.as_ref().map_or((meaning, Vec::new()), |(meaning, markers)| (meaning, markers.clone()));
    let mut outcome = Outcome { unproven: unproven.iter().cloned().collect(), markers, ..Outcome::default() };
    let mut seen = BTreeSet::new();
    let numbers = numbers_of_the_supplier(meaning, features);
    let mut told = BTreeSet::new();
    let mut told_but_for_the_number = BTreeSet::new();
    for (row, feature) in features.iter().enumerate() {
        match thing(meaning, form.personal, &unproven, kinds, row, feature, &mut outcome, || super::fetch::kept(form, layer, feature)) {
            Ok(thing) => {
                let own = super::fetch::own_id(feature);
                if once && !told.insert((own.clone(), told_as(feature, |_| true))) {
                    outcome.copies += 1;
                    outcome.no_start.remove(&row);
                    continue;
                }
                if once && !told_but_for_the_number.insert(told_as(feature, |name| !numbers.contains(name))) {
                    outcome.apart_by_number += 1;
                }
                if let Some(id) = &thing.identifier {
                    if !seen.insert(id.clone()) {
                        outcome.repeated.insert(id.clone());
                    }
                }
                outcome.things.push(thing);
            }
            Err(Refusal { reason, cause, word }) => outcome.refused.push(Refused { row, identifier: identifier(meaning, &unproven, |field| feature["properties"][field].clone()), shown_name: shown_name(form, layer, feature), reason, cause, word, supplier_fault: feature["geometry"].is_null() }),
        }
    }
    let possible: Vec<&Kind> = meaning.kinds_named().filter_map(|kind| kinds.get(kind)).collect();
    if (meaning.start.is_none() || unproven.contains("start")) && possible.iter().any(|k| ends_mapped(meaning, k)) && !outcome.unproven.iter().any(|u| u == "start") {
        outcome.unproven.push("start".into());
    }
    for kind in possible.iter().filter(|_| !form.personal) {
        if !kind.geometry_defined.is_empty() && (!meaning.evidence.contains_key("geometry") || unproven.contains("geometry")) && !outcome.unproven.iter().any(|u| u == "geometry") {
            outcome.unproven.push("geometry".into());
        }
        for name in meaning.properties.keys().filter(|n| meaning.definition_unproven(kind, &unproven, n)) {
            let claim = format!("properties.{name}.defined");
            if !outcome.unproven.contains(&claim) {
                outcome.unproven.push(claim);
            }
        }
    }
    let present: BTreeSet<&String> = features.iter().filter_map(|f| f["properties"].as_object()).flat_map(|p| p.keys()).collect();
    outcome.absent_fields.retain(|f| !present.contains(f));
    if !outcome.things.is_empty() {
        let never_filled_in = meaning.series.values().filter(|series| !series.addresses.iter().any(|address| form::fields_in(address).iter().all(|field| present.contains(field))));
        outcome.absent_fields.extend(never_filled_in.flat_map(form::Series::fields).filter(|field| !present.contains(field)));
    }
    outcome.own_ids = crate::sources::fetch::numbered(features);
    Ok(outcome)
}

impl Thing {
    pub fn value(&self, kind: &Kind, name: &str) -> Value {
        let own = self.properties.get(name).cloned().unwrap_or(Value::Unknown(Reason::Absent));
        if !matches!(own, Value::Unknown(Reason::Absent | Reason::Sentinel | Reason::DeclaredEmpty)) {
            return own;
        }
        let known = |n: &str| self.properties.get(n).and_then(Value::number);
        let elevation = kind.property(name).and_then(|p| p.quantity) == Some(Quantity::Elevation);
        kind.resolve(name, &known)
            .map(|(value, datum)| if elevation { Value::Elevation(Elevation::new(value, datum)) } else { Value::Number(value) })
            .unwrap_or(own)
    }
}

pub fn check(form: &Form, kinds: &Kinds, check: &Check, outcomes: &BTreeMap<String, Outcome>) -> Vec<String> {
    let mut failures = Vec::new();
    let count: usize = outcomes.values().map(|o| o.things.len()).sum();
    if let Some([lo, hi]) = check.expect.count {
        if !(lo..=hi).contains(&count) {
            let filtered = form.layers.iter().any(|l| !l.filter.is_empty());
            let after = if filtered { tr(" (geteld na het filter van het formulier; zet check.expect.count op wat er na het filter overblijft)", " (counted after the form's filter; set check.expect.count to what remains after the filter)") } else { "" };
            failures.push(format!("{count} · {} [{lo}, {hi}]{after}", tr("objecten, verwacht", "objects, expected")));
        }
    }
    for (layer, outcome) in outcomes {
        for field in &outcome.absent_fields {
            failures.push(format!("{layer} · {}", outcome.without(field)));
        }
    }
    for expected in check.expect.values.iter().filter(|e| e.property != POSITION) {
        let layer = expected.layer.clone().unwrap_or_else(|| form.layers[0].name.clone());
        let at = |what: String| format!("{layer} · {} · {} · {what}", expected.id, expected.property);
        let Some(thing) = outcomes.get(&layer).and_then(|o| o.named(&expected.id)) else {
            failures.push(at(tr("geen object met dit id; id is de waarde van het identifier-veld van het formulier", "no object with this id; id is the value of the form's identifier field").into()));
            continue;
        };
        let Some(kind) = kinds.get(&thing.kind) else {
            failures.push(at(format!("{} · {}", thing.kind, tr("onbekende soort", "unknown kind"))));
            continue;
        };
        let found = if expected.property == STATUS {
            serde_json::to_value(thing.status).ok().and_then(|s| s.as_str().map(|s| Value::Text(s.to_owned()))).unwrap_or(Value::Unknown(Reason::Unreadable))
        } else {
            thing.value(kind, &expected.property)
        };
        let Some(equals) = &expected.equals else { continue };
        let ok = match (equals, &found) {
            (Expectation::Number(want), Value::Number(value)) => expected.datum.is_none() && (want - value).abs() <= expected.tolerance,
            (Expectation::Number(want), Value::Elevation(e)) => {
                let value = match expected.datum.as_deref() {
                    Some(d) => Datum::written(d).and_then(|datum| e.in_datum(datum)),
                    None => e.without_reference(),
                };
                value.is_some_and(|value| (want - value).abs() <= expected.tolerance)
            }
            (Expectation::Text(want), Value::Text(got)) => same_text(want, got) || moment::iso(want).is_some_and(|want| moment::iso(got) == Some(want)),
            (Expectation::Unknown { unknown }, Value::Unknown(reason)) => unknown == reason,
            _ => false,
        };
        if !ok {
            failures.push(at(format!("{} {}", tr("gevonden:", "found:"), as_expected(&found))));
        }
    }
    failures
}

pub fn seen(form: &Form, kinds: &Kinds, check: &Check, outcomes: &BTreeMap<String, Outcome>, delivered: &BTreeMap<String, String>) -> Vec<String> {
    check.expect.values.iter().filter_map(|expected| {
        let layer = expected.layer.as_ref().unwrap_or(&form.layers[0].name);
        let thing = outcomes.get(layer)?.named(&expected.id)?;
        let value = match expected.property.as_str() {
            POSITION => json!(null),
            STATUS => json!(thing.status),
            name => apart::spelled(&thing.value(kinds.get(&thing.kind)?, name)),
        };
        let in_degrees = crs::metres_per_unit(delivered.get(layer)?).is_some_and(|metres| metres > 1000.0);
        let digits = if in_degrees { 8 } else { 3 };
        let spelled = |v: f64| format!("{v:.digits$}");
        let corner = |choose: fn(f64, f64) -> f64| thing.vertices().map(|v| [v.x, v.y]).reduce(|a, b| [choose(a[0], b[0]), choose(a[1], b[1])]).map(|c| c.map(spelled));
        Some(apart::line(layer, expected, value, json!([corner(f64::min), corner(f64::max)])))
    }).collect()
}

impl Thing {
    pub fn vertices(&self) -> impl Iterator<Item = &Vertex> {
        self.parts.iter().flat_map(|part| match &part.geometry {
            Geometry::Point(v) => std::slice::from_ref(v),
            Geometry::Line(all) | Geometry::Ring(all) => all.as_slice(),
        })
    }
}

fn as_expected(found: &Value) -> String {
    match found {
        Value::Number(n) => n.to_string(),
        Value::Elevation(e) => match e.datum() {
            Some(datum) => format!("{} {}", e.metres(), tr(&format!("met \"datum\": \"{datum}\""), &format!("with \"datum\": \"{datum}\""))),
            None => e.metres().to_string(),
        },
        Value::Text(t) => json!(t).to_string(),
        Value::Table(_) => tr("een tabel", "a table").into(),
        Value::Unknown(reason) => json!({ "unknown": reason }).to_string(),
    }
}
