use std::cell::{Cell, OnceCell};
use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};

use serde::Serialize;
use serde_json::{json, Value as Json};

use super::fetch::{self, Area, End, Fault, Offered, Request, Server, Short, Together};
use super::form::{Filter, Form, Meaning, Op, PropertySource};
use super::form::Measurement;
use super::{meaning, people};
use super::propose;
use super::strict::Judged;
use crate::gis::crs::{self, Transformer};
use crate::gis::globe;
use crate::gis::site::envelope;
use crate::lang::tr;
use crate::things::kinds::{Kind, ValueType};

const ROOM: u64 = 200;
const ROUNDS: usize = 8;
const MOST_VALUES: u64 = 1000;
const MOST_COMMON: u64 = 100;
const MOST_REPEATS: u64 = 1000;
const REPEATS_SHOWN: usize = 5;
const REPEATS_A_LAYER_MAY_HAVE: u64 = 100;
const ROWS_READ_AGAIN: usize = 60;
const ROWS_AT_ONCE: usize = 30;
const SHOWN: usize = 20;
const ENDS: usize = 5;
const UNANSWERED: usize = 2;
const WORLD: [f64; 4] = [-180.0, -85.0, 180.0, 85.0];
const EDGE: f64 = 0.01;
const LEAST_EDGE: f64 = 1e-5;
const NEARBY_SIDES: f64 = 5.0;
const NEARBY_OBJECTS: u64 = 2000;
const WIDER_SIDES: [f64; 3] = [5.0, 25.0, 125.0];
const WIDER_OBJECTS: u64 = 60_000;
const ENOUGH_TO_JUDGE: usize = 1000;
const LONGEST_WIDER: Duration = Duration::from_secs(120);
const LONGEST: Duration = Duration::from_secs(180);
const SLOW_ANSWER: Duration = Duration::from_secs(30);

pub struct Clock {
    started: Instant,
    slow: Cell<bool>,
}

impl Clock {
    pub fn started() -> Clock {
        Clock { started: Instant::now(), slow: Cell::new(false) }
    }

    pub fn is_over(&self) -> bool {
        self.slow.get() || self.started.elapsed() > LONGEST
    }

    pub fn too_slow() -> &'static str {
        tr("de dienst is te traag; niet meer gevraagd", "the service is too slow; not asked any more")
    }

    fn time<T>(&self, ask: impl FnOnce() -> Result<T, Fault>) -> Result<T, Fault> {
        if self.is_over() {
            return Err(Fault::Failed(Clock::too_slow().into()));
        }
        let asked = Instant::now();
        let answer = ask();
        self.slow.set(self.slow.get() || asked.elapsed() > SLOW_ANSWER);
        answer
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Looked {
    WholeLayer,
    ListOfTheSupplier,
    AroundTheSample,
    NotAnswered,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum What {
    WordsWithoutMeaning,
    WordsBesideTheFilter,
    LowerOrHigherThanTheSample,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Beyond {
    pub what: What,
    pub claim: String,
    pub field: String,
    pub looked: Looked,
    pub values: Vec<String>,
    pub more: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(skip)]
    pub refused: bool,
}

enum Wanted {
    Words(Vec<Json>),
    Outermost { markers: Vec<Json>, lowest: Json, highest: Json },
}

struct Question {
    claim: String,
    field: String,
    wanted: Wanted,
    past_the_filter: bool,
    becomes: BTreeMap<String, String>,
    addresses: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct LeftOut {
    pub objects: u64,
    pub of: u64,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub with_an_empty: BTreeMap<String, u64>,
    pub empty_not_counted: Vec<String>,
    pub looked: Looked,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Code {
    pub value: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub becomes: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub objects: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Codes {
    pub claim: String,
    pub field: String,
    pub counted: bool,
    pub codes: Vec<Code>,
}

struct Repeats {
    too_many_objects: u64,
    most_repeated: Vec<(String, u64)>,
    on_different_objects: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct ReadAgain {
    pub rows: usize,
    pub gone: usize,
    pub another_value: usize,
    pub left_out_by_the_filter: usize,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Copies {
    pub copies: usize,
    pub of: usize,
    pub alike: Vec<Vec<String>>,
}

impl Copies {
    fn are_too_many(&self) -> bool {
        self.copies * 100 > self.of
    }

    fn says(&self) -> String {
        format!("{} {} {} {}: {}", self.copies, tr("van de", "of the"), self.of,
            tr("objecten zijn een kopie van een ander: dezelfde plek en dezelfde waarden onder een ander nummer, dus aantallen en lengtes worden te hoog", "objects are a copy of another: the same place and the same values under another identifier, so counts and lengths come out too high"),
            self.alike.iter().map(|ids| ids.iter().take(3).cloned().collect::<Vec<_>>().join(" = ")).collect::<Vec<_>>().join("; "))
    }
}

impl Repeats {
    fn judged(&self) -> Judged {
        let says = format!("{}: {}", tr("in de hele laag", "in the whole layer"), self.says());
        if self.too_many_objects > REPEATS_A_LAYER_MAY_HAVE && !self.on_different_objects.is_empty() { Judged::Wrong(says) } else { Judged::Doubtful(says) }
    }

    fn says(&self) -> String {
        format!("{} {} ({})", self.too_many_objects, if self.on_different_objects.is_empty() {
            tr("kopieën van een object met hetzelfde nummer; van elk wordt er één getekend", "copies of an object with the same identifier; one of each is drawn")
        } else {
            tr("objecten te veel met een nummer dat al bestaat, ook op verschillende objecten", "objects too many with an identifier that already exists, on different objects too")
        }, self.most_repeated.iter().map(|(id, n)| format!("{id} ×{n}")).collect::<Vec<_>>().join(", "))
    }
}

impl ReadAgain {
    pub fn mostly_holds(&self) -> bool {
        (self.gone + self.another_value + self.left_out_by_the_filter) * 5 <= self.rows
    }
}

struct Rows {
    features: Vec<Json>,
    error: Option<Fault>,
}

struct Whole {
    found: Found,
    unfinished: bool,
    error: Option<Fault>,
}

type Found = BTreeMap<String, (Json, usize)>;

pub struct Look<'a> {
    pub form: &'a Form,
    pub layer: &'a str,
    pub offered: &'a Offered,
    pub all_read: &'a [Json],
    pub sample: &'a [Json],
    pub area: &'a Area,
    pub key: Option<&'a str>,
    pub together: &'a Together,
    pub stop: &'a dyn Fn() -> bool,
    pub kind: Option<&'a Kind>,
    pub clock: &'a Clock,
    pub around: OnceCell<Result<Vec<Json>, String>>,
}

fn is_a_number_or_moment(value: &str) -> bool {
    match value.parse::<f64>() {
        Ok(number) => number.fract() == 0.0,
        Err(_) => value.len() >= 10 && value.chars().all(|c| c.is_ascii_hexdigit() || "-:. TZ{}+".contains(c)),
    }
}

fn found(rows: &[Json], field: &str) -> Found {
    let mut found = Found::new();
    for raw in rows.iter().map(|f| &f["properties"][field]) {
        if let Some(word) = meaning::text(raw) {
            found.entry(word).or_insert_with(|| (raw.clone(), 0)).1 += 1;
        }
    }
    found
}

fn one_for_all_left_out(codes: Vec<Code>) -> Vec<Code> {
    let mut listed: Vec<Code> = Vec::new();
    for code in codes {
        match listed.iter_mut().find(|same| code.value == people::LEFT_OUT && same.value == code.value && same.becomes == code.becomes) {
            Some(same) => same.objects = same.objects.zip(code.objects).map(|(a, b)| a + b),
            None => listed.push(code),
        }
    }
    listed
}

fn most_common(found: &Found, most: usize) -> Vec<&String> {
    let mut listed: Vec<(&String, usize)> = found.iter().map(|(word, (_, n))| (word, *n)).collect();
    listed.sort_by(|a, b| b.1.cmp(&a.1));
    listed.into_iter().take(most).map(|(word, _)| word).collect()
}

fn outermost(found: &Found) -> Vec<&String> {
    let mut listed: Vec<(&String, &Json)> = found.iter().map(|(word, (raw, _))| (word, raw)).collect();
    listed.sort_by(|a, b| ordered(a.1, b.1));
    let common = most_common(found, ENDS);
    let last = listed.len().saturating_sub(ENDS);
    listed.iter().enumerate().filter(|(i, (word, _))| *i < ENDS || *i >= last || common.contains(word)).map(|(_, (word, _))| *word).collect()
}

fn day(raw: &Json) -> bool {
    raw.as_str().is_some() && fetch::date(raw).is_some()
}

fn ordered(a: &Json, b: &Json) -> std::cmp::Ordering {
    match (a.as_f64(), b.as_f64()) {
        (Some(a), Some(b)) => a.total_cmp(&b),
        _ => a.as_str().cmp(&b.as_str()),
    }
}

fn all_nines(raw: &Json) -> bool {
    let Some(text) = meaning::text(raw) else { return false };
    let whole = text.trim_start_matches('-').split('.').next().unwrap_or_default();
    whole.len() >= 3 && text.chars().all(|c| matches!(c, '9' | '.' | '-' | '0')) && whole.chars().all(|c| c == '9') && meaning::number(raw).is_some()
}

fn stands_for_nothing(raw: &Json) -> bool {
    const WORDS: &[&str] = &["unknown", "unk", "not known", "no name", "none", "null", "nan", "n/a", "na", "tbd", "onbekend", "niet bekend", "geen", "geen naam", "nvt", "n.v.t.",
        "unbekannt", "ohne name", "keine angabe", "k.a.", "inconnu", "inconnue", "sans nom", "non renseigné", "indéterminé", "desconocido", "sin nombre", "desconhecido", "sem nome",
        "sconosciuto", "non noto", "ukjent", "okänd", "ukendt", "-", "--", "?", "x", "xx", "xxx"];
    const DAYS: &[&str] = &["0001-01-01", "1800-01-01", "1899-12-30", "1899-12-31", "1900-01-01", "9999-12-31", "2999-12-31"];
    let Some(text) = meaning::text(raw) else { return false };
    let text = text.to_lowercase();
    WORDS.contains(&text.as_str()) || DAYS.iter().any(|day| text.starts_with(day))
}

fn named<T: Serialize>(map: &BTreeMap<String, T>) -> BTreeMap<String, String> {
    map.iter().filter_map(|(word, to)| Some((word.clone(), meaning::text(&serde_json::to_value(to).ok()?)?))).collect()
}

impl Question {
    fn knows(&self, word: &Json, raw: &Json) -> bool {
        let ending = || meaning::text(raw).and_then(|text| text.rsplit(['/', '#']).next().map(str::to_owned));
        meaning::same(word, raw) || self.addresses && meaning::text(word) == ending()
    }

    fn what(&self) -> What {
        match self.wanted {
            Wanted::Outermost { .. } => What::LowerOrHigherThanTheSample,
            Wanted::Words(_) if self.past_the_filter => What::WordsBesideTheFilter,
            Wanted::Words(_) => What::WordsWithoutMeaning,
        }
    }
}

impl Look<'_> {
    fn typed(&self, field: &str, words: impl Iterator<Item = String>) -> Vec<Json> {
        let any = |is: fn(&Json) -> bool| self.sample.iter().any(|f| is(&f["properties"][field]));
        let (numbers, flags) = (any(Json::is_number), any(Json::is_boolean));
        let as_sent = |word: &str| {
            let number = word.parse().ok().filter(|_| numbers).map(Json::Number);
            number.or_else(|| word.parse().ok().filter(|_| flags).map(Json::Bool))
        };
        words.map(|word| as_sent(&word).unwrap_or(Json::String(word))).collect()
    }

    fn from_a_series(&self, name: &str) -> bool {
        self.form.meaning(self.layer).is_some_and(|meaning| meaning.series_of_property(name).is_some())
    }

    fn of_property(&self, name: &str, source: &PropertySource, questions: &mut Vec<Question>) {
        let markers = || source.missing.iter().filter_map(|m| m.marker()).filter_map(|m| serde_json::to_value(m).ok());
        if let Some(field) = source.from.as_ref().filter(|_| !self.from_a_series(name)) {
            let claim = format!("properties.{name}");
            if !source.map.is_empty() || !source.classes.is_empty() {
                let becomes: BTreeMap<String, String> = source.map.clone().into_iter().chain(named(&source.classes)).collect();
                let known = source.map.keys().chain(source.classes.keys()).cloned().chain(markers().filter_map(|m| meaning::text(&m)));
                questions.push(Question { claim, field: field.clone(), wanted: Wanted::Words(self.typed(field, known)), past_the_filter: false, becomes, addresses: source.uri_term });
            } else {
                let seen: Vec<&Json> = self.sample.iter().map(|f| &f["properties"][field.as_str()]).filter(|raw| raw.is_number() || day(raw)).collect();
                let ends = seen.iter().min_by(|a, b| ordered(a, b)).zip(seen.iter().max_by(|a, b| ordered(a, b)));
                if let Some((lowest, highest)) = ends {
                    let markers = markers().filter(|m| m.is_number() == highest.is_number()).collect();
                    questions.push(Question { claim, field: field.clone(), wanted: Wanted::Outermost { markers, lowest: (*lowest).clone(), highest: (*highest).clone() }, past_the_filter: false, becomes: BTreeMap::new(), addresses: false });
                }
            }
        }
        if let Some(field) = source.datum_field.as_ref().filter(|_| !source.datum_map.is_empty()) {
            questions.push(Question { claim: format!("properties.{name}.datum"), field: field.clone(), wanted: Wanted::Words(self.typed(field, source.datum_map.keys().cloned())), past_the_filter: false, becomes: source.datum_map.clone(), addresses: false });
        }
        if let Some(next) = &source.otherwise {
            self.of_property(&format!("{name}.otherwise"), next, questions);
        }
    }

    fn questions(&self, meaning: &Meaning) -> Vec<Question> {
        let mut questions = Vec::new();
        let mut words = |claim: String, field: &str, known: Vec<String>, past_the_filter: bool, becomes: BTreeMap<String, String>| {
            questions.push(Question { claim, field: field.to_owned(), wanted: Wanted::Words(self.typed(field, known.into_iter())), past_the_filter, becomes, addresses: false });
        };
        if let Some(from) = &meaning.kind_from {
            words("kind".into(), &from.field, from.map.keys().cloned().collect(), false, named(&from.map));
        }
        if let Some(status) = &meaning.status {
            for rule in status.rules() {
                words(status.claim(rule), &rule.field, rule.map.keys().cloned().collect(), false, named(&rule.map));
            }
        }
        if let Some(super::form::LineStart::Field(from)) = &meaning.start {
            words("start".into(), &from.field, from.map.keys().cloned().collect(), false, named(&from.map));
        }
        for filter in self.form.filter.iter().chain(self.form.layer(self.layer).into_iter().flat_map(|l| &l.filter)) {
            if matches!(filter.op, Op::Equal | Op::NotEqual | Op::In) {
                let known = match filter.value.as_ref().and_then(Json::as_array) {
                    Some(each) => each.iter().filter_map(meaning::text).collect(),
                    None => filter.value.iter().filter_map(meaning::text).collect(),
                };
                words("filter".into(), &filter.field, known, true, BTreeMap::new());
            }
        }
        for (name, source) in &meaning.properties {
            self.of_property(name, source, &mut questions);
        }
        let mut once: Vec<Question> = Vec::new();
        for question in questions {
            let same = once.iter_mut().find(|q| q.claim == question.claim && q.field == question.field);
            match (same, question.wanted) {
                (Some(Question { wanted: Wanted::Words(known), .. }), Wanted::Words(more)) => known.extend(more),
                (_, wanted) => once.push(Question { wanted, ..question }),
            }
        }
        once
    }

    fn everywhere(&self, question: &Question, more: Vec<Filter>) -> Result<Option<Rows>, Fault> {
        let mut form = self.form.clone();
        if question.past_the_filter {
            form.filter.retain(|f| f.field != question.field);
            form.layers.iter_mut().for_each(|l| l.filter.retain(|f| f.field != question.field));
        }
        form.filter.push(Filter { field: question.field.clone(), op: Op::NotNull, value: None });
        form.filter.extend(more);
        self.read(&form)
    }

    fn read(&self, form: &Form) -> Result<Option<Rows>, Fault> {
        self.clock.time(|| self.read_now(form))
    }

    fn read_now(&self, form: &Form) -> Result<Option<Rows>, Fault> {
        let layer = form.layer(self.layer).ok_or(self.layer)?;
        let server = Server::new(form, layer, self.key, self.stop).remembering(self.together);
        let Some(mut session) = server.open_the_whole_layer()? else { return Ok(None) };
        if session.filtered_there().is_empty() && !session.has_the_whole_layer() || !session.divisible() || form.limits.max_area.is_some() {
            return Ok(None);
        }
        let Some(bbox) = self.whole_box(session.area_crs()) else { return Ok(None) };
        let filtered_there = session.filtered_there().len();
        let part = session.fetch_where(bbox, ROOM, &server.filters());
        let filter_was_refused = session.filtered_there().len() < filtered_there;
        if filter_was_refused {
            return Ok(None);
        }
        match part.end {
            End::Failed(fault) if part.features.is_empty() => Err(fault.told(|says| server.clean(says))),
            End::Cancelled => Err(Fault::Cancelled),
            End::Failed(fault) => Ok(Some(Rows { features: part.features, error: Some(fault.told(|says| server.clean(says))) })),
            _ => Ok(Some(Rows { features: part.features, error: None })),
        }
    }

    fn whole_box(&self, crs: &str) -> Option<[f64; 4]> {
        let extent = self.offered.extent.or(self.form.coverage.as_ref().map(|c| c.bbox)).unwrap_or(WORLD);
        let extent = with_its_edge(if crs::is_geographic(crs) || crs::is_web_mercator(crs) { globe::span(extent) } else { globe::unrolled(extent) });
        Transformer::new("EPSG:4326", crs).and_then(|t| envelope(extent, &t)).ok()
    }

    fn left_out_of_the_layer(&self) -> Result<Option<LeftOut>, Fault> {
        let layer = self.form.layer(self.layer).ok_or(self.layer)?;
        let server = Server::new(self.form, layer, self.key, self.stop).remembering(self.together);
        let Some(session) = server.open_the_whole_layer()? else { return Ok(None) };
        let filters = server.filters();
        if !session.has_the_whole_layer() && !filters.iter().all(|f| session.filtered_there().contains(f)) || self.form.limits.max_area.is_some() {
            return Ok(None);
        }
        let Some(bbox) = self.whole_box(session.area_crs()) else { return Ok(None) };
        let count = |filters: &[&Filter]| self.clock.time(|| match session.count_where(bbox, filters) {
            None if (self.stop)() => Err(Fault::Cancelled),
            counted => Ok(counted),
        });
        let Some(kept) = count(&filters)? else { return Ok(None) };
        let Some(of) = count(&[])?.filter(|of| *of >= kept) else { return Ok(None) };
        let (mut with_an_empty, mut empty_not_counted) = (BTreeMap::new(), Vec::new());
        for field in self.fields_that_drop_empty() {
            let empty = Filter { field: field.clone(), op: Op::Null, value: None };
            match count(&[&empty])? {
                Some(0) => {}
                Some(n) => drop(with_an_empty.insert(field, n)),
                None => empty_not_counted.push(field),
            }
        }
        Ok(Some(LeftOut { objects: of - kept, of, with_an_empty, empty_not_counted, looked: Looked::WholeLayer }))
    }

    fn filters(&self) -> impl Iterator<Item = &Filter> {
        self.form.filter.iter().chain(self.form.layer(self.layer).into_iter().flat_map(|l| &l.filter))
    }

    fn fields_that_drop_empty(&self) -> BTreeSet<String> {
        self.filters().filter(|f| f.op != Op::NotNull && !fetch::passes(f, &Json::Null)).map(|f| f.field.clone()).collect()
    }

    pub fn left_out(&self) -> Option<Result<LeftOut, String>> {
        if self.form.filter.is_empty() && self.form.layer(self.layer)?.filter.is_empty() {
            return None;
        }
        let of_the_layer = match self.left_out_of_the_layer() {
            Ok(counted) => counted,
            Err(fault) => return Some(Err(self.why(&fault))),
        };
        Some(of_the_layer.map_or_else(|| self.nearby().map(|rows| LeftOut {
            objects: rows.iter().filter(|row| !fetch::kept(self.form, self.layer, row)).count() as u64,
            of: rows.len() as u64,
            with_an_empty: self.fields_that_drop_empty().into_iter().filter_map(|field| {
                let empty = rows.iter().filter(|row| row["properties"].get(&field).is_some_and(meaning::blank)).count() as u64;
                (empty > 0).then_some((field, empty))
            }).collect(),
            empty_not_counted: Vec::new(),
            looked: Looked::AroundTheSample,
        }), Ok))
    }

    fn tells_of_a_person(&self, field: &str, raw: &Json) -> bool {
        people::is_left_out_of(self.form.meaning(self.layer), &[field.to_owned()], raw)
    }

    fn tally_with_people_for(&self, question: &Question) -> Option<Result<fetch::Tally, Fault>> {
        self.tally_with_people(&[&question.field], question.past_the_filter.then_some(question.field.as_str()), MOST_VALUES)
    }

    fn tally_with_people(&self, fields: &[&str], past_the_filter_on: Option<&str>, most: u64) -> Option<Result<fetch::Tally, Fault>> {
        let server = Server::new(self.form, self.form.layer(self.layer)?, self.key, self.stop).remembering(self.together);
        let filters: Vec<&Filter> = server.filters().into_iter().filter(|f| Some(f.field.as_str()) != past_the_filter_on).collect();
        if fetch::askable(&filters).len() < filters.len() {
            return None;
        }
        let tallied = self.clock.time(|| server.open_the_whole_layer()?.and_then(|session| session.tally(fields, &filters, most)).transpose());
        tallied.map_err(|fault| fault.told(|says| server.clean(says))).transpose()
    }

    pub fn codes(&self, meaning: &Meaning) -> Vec<Codes> {
        self.questions(meaning).into_iter().filter_map(|question| {
            let Wanted::Words(known) = &question.wanted else { return None };
            let labels = self.offered.fields.iter().find(|f| f.name == question.field).map(|f| &f.labels);
            let label = |value: &str| labels.and_then(|l| l.get(value)).cloned();
            let becomes = |raw: &Json| {
                if question.past_the_filter {
                    let drawn = self.filters().filter(|f| f.field == question.field).all(|f| fetch::passes(f, raw));
                    return Some(if drawn { tr("getekend", "drawn") } else { tr("weggelaten", "left out") }.to_owned());
                }
                question.becomes.iter().find(|(word, _)| question.knows(&json!(word), raw) || meaning::text(raw).is_some_and(|said| meaning::same_text(&said, word))).map(|(_, to)| to.clone())
            };
            let code = |raw: &Json, objects: Option<u64>| {
                let value = if self.tells_of_a_person(&question.field, raw) { people::LEFT_OUT.to_owned() } else { meaning::text(raw).unwrap_or_default() };
                Code { label: label(&value), becomes: becomes(raw), objects, value }
            };
            let tallied = self.tally_with_people_for(&question).and_then(Result::ok);
            let codes: Vec<Code> = match &tallied {
                Some(tally) => tally.rows.iter().map(|(row, objects)| code(row.get(&question.field).unwrap_or(&Json::Null), *objects)).collect(),
                None => known.iter().filter(|raw| meaning::text(raw).is_some()).map(|raw| code(raw, None)).collect(),
            };
            let codes = one_for_all_left_out(codes);
            Some(Codes { claim: question.claim, field: question.field, counted: tallied.is_some(), codes })
        }).collect()
    }

    pub fn read_otherwise(&self, codes: &[Codes]) -> Vec<String> {
        let mut doubts = Vec::new();
        for said in codes {
            let property = said.claim.strip_prefix("properties.").and_then(|name| self.kind?.property(name.split('.').next()?)).filter(|_| !said.claim.ends_with(".datum"));
            let status = said.claim == "status" || said.claim.starts_with("status.");
            for code in &said.codes {
                let Some(becomes) = &code.becomes else { continue };
                let words = code.label.as_ref().unwrap_or(&code.value);
                let reads = match property {
                    Some(property) => propose::term(words, property).filter(|t| propose::words_naming(words, property, t, true).is_some() && propose::words_naming(words, property, becomes, false).is_none()),
                    None if status => propose::status(words).and_then(|s| meaning::text(&serde_json::to_value(s).ok()?)),
                    None => None,
                };
                if let Some(reads) = reads.filter(|r| r != becomes) {
                    let words = if code.label.is_some() { format!("{} «{words}»", code.value) } else { format!("«{words}»") };
                    doubts.push(format!("{} ({}): {words} → {becomes}; {} {reads}", said.claim, said.field, tr("het woord leest als", "the word reads like")));
                }
            }
        }
        doubts
    }

    pub fn standing_for_nothing(&self, meaning: &Meaning) -> Vec<(String, Judged)> {
        let Some(kind) = self.kind else { return Vec::new() };
        let read = meaning.properties.iter().filter(|(name, source)| source.map.is_empty() && kind.property(name).is_some() && meaning.series_of_property(name).is_none());
        read.flat_map(|(name, source)| {
            let Some(field) = source.from.as_deref() else { return Vec::new() };
            let claim = format!("properties.{name} ({field})");
            let is_number = kind.property(name).is_some_and(|p| p.value_type() == ValueType::Number);
            let tallied = self.tally_with_people(&[field], None, MOST_COMMON);
            let looked = match &tallied {
                Some(Ok(_)) => Judged::Good,
                Some(Err(fault)) if !fault.is_refusal() => Judged::NotLookedAt(self.why(fault)),
                _ => Judged::OnlyAroundTheSample,
            };
            let raws: Vec<(Json, Option<u64>)> = match tallied {
                Some(Ok(tally)) => tally.rows.into_iter().filter_map(|(row, n)| Some((row.get(field)?.clone(), n))).filter(|(raw, _)| !self.tells_of_a_person(field, raw)).collect(),
                _ => {
                    let near = self.around.get().and_then(|a| a.as_ref().ok()).into_iter().flatten().filter(|row| fetch::kept(self.form, self.layer, row));
                    let rows: Vec<Json> = self.sample.iter().chain(near).cloned().collect();
                    found(&rows, field).into_values().map(|(raw, _)| (raw, None)).collect()
                }
            };
            let shown: Vec<String> = raws.into_iter().filter(|(raw, _)| (stands_for_nothing(raw) || is_number && all_nines(raw)) && meaning::reaches_the_drawing(source, kind, name, raw))
                .filter_map(|(raw, n)| Some(meaning::text(&raw)? + &n.map(|n| format!(" ×{n}")).unwrap_or_default())).collect();
            let doubt = (!shown.is_empty()).then(|| Judged::Doubtful(format!("{} {}", shown.join(", "), tr("komt als echte waarde in de tekening", "reaches the drawing as a real value"))));
            [Some(looked), doubt].into_iter().flatten().map(|judged| (claim.clone(), judged)).collect()
        }).collect()
    }

    fn with_ids(&self, field: &str, ids: &[Json], past_the_filter: bool) -> Result<Option<Rows>, Fault> {
        let mut form = self.form.clone();
        if past_the_filter {
            form.filter.clear();
            form.layers.iter_mut().for_each(|l| l.filter.clear());
        }
        form.filter.push(Filter { field: field.to_owned(), op: Op::In, value: Some(json!(ids)) });
        self.read(&form)
    }

    pub fn repeats(&self, meaning: &Meaning) -> Judged {
        let fields: Vec<&str> = meaning.identifier.iter().map(String::as_str).collect();
        let numbered_by_the_supplier = fields.iter().any(|f| self.offered.identifier.as_deref() == Some(*f));
        let Some(first) = fields.first().copied().filter(|_| !numbered_by_the_supplier) else { return Judged::Good };
        if fields.iter().any(|f| f.starts_with('@')) {
            return Judged::OnlyAroundTheSample;
        }
        let tally = match self.tally_with_people(&fields, None, MOST_REPEATS) {
            None => return Judged::OnlyAroundTheSample,
            Some(Ok(tally)) => tally,
            Some(Err(fault)) => return Judged::NotLookedAt(self.why(&fault)),
        };
        let repeated: Vec<_> = tally.rows.into_iter().filter(|(row, n)| n.is_some_and(|n| n > 1) && fields.iter().all(|f| row.get(*f).is_some_and(|raw| !meaning::blank(raw)))).collect();
        let too_many_objects = repeated.iter().filter_map(|(_, n)| n.map(|n| n - 1)).sum();
        let most_repeated = repeated.iter().take(REPEATS_SHOWN).map(|(row, n)| (people::without_address(fields.iter().filter_map(|f| meaning::text(&row[*f])).collect::<Vec<_>>().join("/")), n.unwrap_or_default())).collect();
        let ids: Vec<Json> = repeated.iter().take(ROWS_AT_ONCE).filter_map(|(row, _)| row.get(first).cloned()).collect();
        if ids.is_empty() {
            return Judged::Good;
        }
        let read = match self.with_ids(first, &ids, false) {
            Ok(Some(Rows { features, error: None })) => meaning::objects(self.form, self.layer, &self.form.kinds, &features),
            Ok(Some(Rows { error: Some(fault), .. })) | Err(fault) => Err(self.why(&fault)),
            Ok(None) => Err(cannot_search_by_the_identifier()),
        };
        match read {
            Ok(read) => Repeats { too_many_objects, most_repeated, on_different_objects: read.repeated.into_iter().collect() }.judged(),
            Err(why) => Judged::NotLookedAt(format!("{too_many_objects} {}: {why}", tr("objecten met een nummer dat al bestaat, niet teruggelezen", "objects with an identifier that already exists, not read back"))),
        }
    }

    fn shares_its_meaning(&self) -> bool {
        let without_their_own = self.form.layers.iter().filter(|l| l.meaning.is_none());
        self.form.layer(self.layer).is_some_and(|l| l.meaning.is_none()) && without_their_own.count() > 1
    }

    pub fn read_again(&self, meaning: &Meaning, claim: &str, measured: &Measurement) -> Option<Result<ReadAgain, String>> {
        if measured.rows.is_empty() {
            return None;
        }
        let property = claim.strip_prefix("properties.").and_then(|claim| claim.split('.').next()).filter(|name| meaning.series_of_property(name).is_none()).and_then(|name| meaning.properties.get(name));
        let Some(field) = property.and_then(|source| source.from.as_deref()) else {
            return Some(Err(tr("alleen waarden die uit één veld komen worden teruggelezen", "only values that come from one field are read back").into()));
        };
        let [identifier] = meaning.identifier.as_slice() else {
            return Some(Err(tr("het nummer bestaat niet uit één veld", "the identifier is not one field").into()));
        };
        if identifier.starts_with('@') {
            return Some(Err(cannot_search_by_the_identifier()));
        }
        if self.shares_its_meaning() {
            return Some(Err(tr("de rijen zeggen niet uit welke laag ze komen", "the rows do not say which layer they come from").into()));
        }
        let step = measured.rows.len().div_ceil(ROWS_READ_AGAIN);
        let rows: Vec<_> = measured.rows.iter().step_by(step).collect();
        let mut again = ReadAgain { rows: rows.len(), ..ReadAgain::default() };
        for some in rows.chunks(ROWS_AT_ONCE) {
            let ids = self.typed(identifier, some.iter().map(|r| r.id.clone()));
            let read = match self.with_ids(identifier, &ids, true) {
                Ok(Some(Rows { features, error: None })) => self.with_empty_filter_fields(features),
                Ok(Some(Rows { error: Some(fault), .. })) | Err(fault) => return Some(Err(self.why(&fault))),
                Ok(None) => return Some(Err(cannot_search_by_the_identifier())),
            };
            for (row, id) in some.iter().zip(&ids) {
                let known_as: Vec<&Json> = read.iter().filter(|f| meaning::same(id, &f["properties"][identifier.as_str()])).collect();
                let holds = |f: &&Json| meaning::number(&f["properties"][field]).is_some_and(|now| (now - row.value).abs() <= (1e-3 * row.value.abs()).max(0.0051));
                let still: Vec<&Json> = known_as.iter().copied().filter(holds).collect();
                again.gone += usize::from(known_as.is_empty());
                again.another_value += usize::from(!known_as.is_empty() && still.is_empty());
                again.left_out_by_the_filter += usize::from(!still.is_empty() && !still.iter().any(|f| fetch::kept(self.form, self.layer, f)));
            }
        }
        Some(Ok(again))
    }

    pub fn copies(&self, meaning: &Meaning) -> (Copies, Judged) {
        let mut found = self.copies_among(self.all_read, meaning);
        let mut widest = None;
        let mut unread = None;
        let started = Instant::now();
        for sides in WIDER_SIDES {
            if !found.are_too_many() {
                break;
            }
            match self.all_within(sides, started) {
                Ok(rows) => (found, widest) = (self.copies_among(&rows, meaning), Some(sides)),
                Err(why) => {
                    unread = Some(format!("{} {sides:.0} {}: {why}", tr("een gebied", "an area"), tr("keer zo breed is niet gelezen", "times as wide was not read")));
                    break;
                }
            }
        }
        let counted = widest.map_or_else(|| tr("in het voorbeeld", "in the sample").to_owned(), |sides| format!("{} {sides:.0} {}", tr("in een gebied", "in an area"), tr("keer zo breed als het voorbeeld", "times as wide as the sample")));
        let finished = unread.is_none();
        let says = [Some(format!("{counted}: {}", found.says())), unread].into_iter().flatten().collect::<Vec<_>>().join("; ");
        let judged = if !found.are_too_many() {
            Judged::Good
        } else if finished || widest.is_some() && found.of >= ENOUGH_TO_JUDGE {
            Judged::Wrong(says)
        } else {
            Judged::NotLookedAt(says)
        };
        (found, judged)
    }

    fn all_within(&self, sides: f64, started: Instant) -> Result<Vec<Json>, String> {
        let too_long = || started.elapsed() > LONGEST_WIDER;
        let stop = || (self.stop)() || too_long();
        if self.clock.is_over() {
            return Err(Clock::too_slow().into());
        }
        let read = fetch::fetch(Request { form: self.form, layer: self.layer, together: self.together, area: self.widened(sides), key: self.key, most: Some(WIDER_OBJECTS), large: true, cancelled: &stop, progress: &|_| {} });
        let read = match read {
            Err(Fault::Cancelled) if too_long() => return Err(Clock::too_slow().into()),
            read => read.map_err(|fault| self.why(&fault))?,
        };
        match read.short.iter().find(|short| !matches!(short, Short::Conflict { .. })) {
            None => Ok(read.features),
            Some(Short::Cancelled) if too_long() || self.clock.is_over() => Err(Clock::too_slow().into()),
            Some(short) => Err(short.says()),
        }
    }

    fn why(&self, fault: &Fault) -> String {
        if *fault == Fault::Cancelled && self.clock.is_over() { Clock::too_slow().into() } else { fault.says() }
    }

    fn widened(&self, sides: f64) -> Area {
        let [w, s, e, n] = self.area.bbox;
        let (x, y) = ((e - w) * (sides - 1.0) / 2.0, (n - s) * (sides - 1.0) / 2.0);
        Area { crs: self.area.crs.clone(), bbox: [w - x, s - y, e + x, n + y] }
    }

    fn copies_among(&self, read: &[Json], meaning: &Meaning) -> Copies {
        let rows: Vec<&Json> = read.iter().filter(|row| fetch::kept(self.form, self.layer, row)).collect();
        let fields: BTreeSet<&String> = rows.iter().filter_map(|row| row["properties"].as_object()).flat_map(|p| p.keys()).collect();
        let numbers_each_row = |field: &str| {
            let values: BTreeSet<String> = rows.iter().filter_map(|row| meaning::text(&row["properties"][field])).collect();
            values.len() == rows.len() && values.iter().all(|value| is_a_number_or_moment(value))
        };
        let told = meaning.fields_told();
        let only_numbers = |f: &String| meaning.identifier.contains(f) || self.offered.identifier.as_ref() == Some(f) || numbers_each_row(f);
        let compared: Vec<&String> = fields.into_iter().filter(|f| told.contains(*f) || !only_numbers(f)).collect();
        let mut alike: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for row in rows.iter().filter(|row| !row["geometry"].is_null()) {
            let values: Vec<&Json> = compared.iter().map(|f| &row["properties"][f.as_str()]).collect();
            let called = meaning.identifier.iter().filter_map(|f| meaning::text(if f == "@id" { &row["id"] } else { &row["properties"][f.as_str()] })).collect::<Vec<_>>().join("/");
            alike.entry(format!("{} {}", row["geometry"], json!(values))).or_default().push(called);
        }
        let repeated: Vec<Vec<String>> = alike.into_values().filter(|ids| ids.len() > 1).collect();
        let copies = repeated.iter().map(|ids| ids.len() - 1).sum();
        Copies { copies, of: rows.len(), alike: repeated.into_iter().take(REPEATS_SHOWN).collect() }
    }

    pub fn on_each_other(&self) -> Judged {
        if self.kind.is_some_and(|k| k.text_only) {
            return Judged::Good;
        }
        let near = self.around.get().and_then(|a| a.as_ref().ok()).filter(|rows| rows.len() > self.all_read.len());
        let rows: Vec<Json> = near.map_or(self.all_read, Vec::as_slice).iter().filter(|row| fetch::kept(self.form, self.layer, row)).cloned().collect();
        let things = match meaning::objects(self.form, self.layer, &self.form.kinds, &rows) {
            Ok(read) => read.things,
            Err(why) => return Judged::NotLookedAt(why),
        };
        let mut places: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for thing in things.iter().filter(|t| !t.parts.is_empty()) {
            places.entry(format!("{} {:?}", thing.kind, thing.parts)).or_default().push(thing.identifier.clone().unwrap_or_default());
        }
        let stacked: Vec<&Vec<String>> = places.values().filter(|ids| ids.len() > 1).collect();
        let extra: usize = stacked.iter().map(|ids| ids.len() - 1).sum();
        if extra * 100 <= things.len() {
            return Judged::Good;
        }
        Judged::Doubtful(format!("{extra} {} {} {}: {}", tr("van de", "of the"), things.len(), tr("objecten liggen precies op een ander van dezelfde soort", "objects lie exactly on another of the same kind"),
            stacked.iter().take(3).map(|ids| ids.iter().take(3).cloned().collect::<Vec<_>>().join(" = ")).collect::<Vec<_>>().join("; ")))
    }

    fn nearby(&self) -> Result<&Vec<Json>, String> {
        self.around.get_or_init(|| self.around()).as_ref().map_err(String::clone)
    }

    fn around(&self) -> Result<Vec<Json>, String> {
        if self.clock.is_over() {
            return Err(Clock::too_slow().into());
        }
        let mut form = self.form.clone();
        form.filter.clear();
        form.layers.iter_mut().for_each(|l| l.filter.clear());
        let judged_by: Vec<String> = self.filters().map(|f| f.field.clone()).filter(|field| !field.starts_with('@')).collect();
        for meaning in form.meaning.iter_mut().chain(form.layers.iter_mut().filter_map(|l| l.meaning.as_mut())) {
            meaning.keep.get_or_insert_default().extend(judged_by.iter().cloned());
        }
        let read = fetch::fetch(Request { form: &form, layer: self.layer, together: self.together, area: self.widened(NEARBY_SIDES), key: self.key, most: Some(NEARBY_OBJECTS), large: true, cancelled: self.stop, progress: &|_| {} }).map_err(|fault| self.why(&fault))?;
        match read.short.iter().find(|short| matches!(short, Short::Cancelled | Short::Failed { .. })) {
            Some(Short::Cancelled) => Err(self.why(&Fault::Cancelled)),
            Some(short) => Err(short.says()),
            None => Ok(self.with_empty_filter_fields(read.features)),
        }
    }

    fn with_empty_filter_fields(&self, mut rows: Vec<Json>) -> Vec<Json> {
        for filter in self.form.filter.iter().chain(self.form.layer(self.layer).into_iter().flat_map(|l| &l.filter)) {
            if rows.iter().any(|row| row["properties"].get(&filter.field).is_some()) {
                for properties in rows.iter_mut().filter_map(|row| row["properties"].as_object_mut()) {
                    properties.entry(filter.field.clone()).or_insert(Json::Null);
                }
            }
        }
        rows
    }

    fn whole_layer(&self, question: &Question) -> Result<Option<Whole>, Fault> {
        let mut whole = self.whole_layer_with_people(question)?;
        for found in whole.iter_mut().map(|whole| &mut whole.found) {
            let mut left_out = 0;
            found.retain(|_, (raw, rows)| {
                let stays = !self.tells_of_a_person(&question.field, raw);
                left_out += if stays { 0 } else { *rows };
                stays
            });
            if left_out > 0 {
                found.insert(people::LEFT_OUT.to_owned(), (json!(people::LEFT_OUT), left_out));
            }
        }
        Ok(whole)
    }

    fn whole_layer_with_people(&self, question: &Question) -> Result<Option<Whole>, Fault> {
        let filter = |op: Op, value: &Json| Filter { field: question.field.clone(), op, value: Some(value.clone()) };
        match &question.wanted {
            Wanted::Words(known) => {
                match self.tally_with_people_for(question) {
                    Some(Ok(tally)) => {
                        let mut all = Found::new();
                        for (row, n) in &tally.rows {
                            let raw = row.get(&question.field).unwrap_or(&Json::Null);
                            if let Some(word) = meaning::text(raw).filter(|_| !known.iter().any(|k| question.knows(k, raw))) {
                                all.insert(word, (raw.clone(), n.unwrap_or(1) as usize));
                            }
                        }
                        return Ok(Some(Whole { found: all, unfinished: !tally.whole, error: None }));
                    }
                    Some(Err(fault)) if !fault.is_refusal() => return Err(fault),
                    _ => {}
                }
                let mut excluded = known.clone();
                let mut all = Found::new();
                for _ in 0..ROUNDS {
                    let rows = match self.everywhere(question, excluded.iter().map(|word| filter(Op::NotEqual, word)).collect()) {
                        Ok(Some(rows)) => rows,
                        Err(error) if !all.is_empty() => return Ok(Some(Whole { found: all, unfinished: true, error: Some(error) })),
                        other => return other.map(|_| None),
                    };
                    let fresh: Found = found(&rows.features, &question.field).into_iter().filter(|(word, (raw, _))| !all.contains_key(word) && !excluded.iter().any(|known| meaning::same(known, raw))).collect();
                    let last = fresh.is_empty();
                    excluded.extend(fresh.values().map(|(raw, _)| raw.clone()));
                    all.extend(fresh.into_iter().filter(|(_, (raw, _))| !known.iter().any(|k| question.knows(k, raw))));
                    if last || rows.error.is_some() {
                        return Ok(Some(Whole { found: all, unfinished: rows.error.is_some(), error: rows.error }));
                    }
                }
                Ok(Some(Whole { found: all, unfinished: true, error: None }))
            }
            Wanted::Outermost { markers, lowest, highest } => {
                let mut all = Found::new();
                let mut error = None;
                for (op, end) in [(Op::Less, lowest), (Op::Greater, highest)] {
                    let limits = markers.iter().map(|m| filter(Op::NotEqual, m)).chain([filter(op, end)]).collect();
                    let Some(rows) = self.everywhere(question, limits)? else { return Ok(None) };
                    all.extend(found(&rows.features, &question.field));
                    error = error.or(rows.error);
                }
                Ok(Some(Whole { found: all, unfinished: true, error }))
            }
        }
    }

    fn within(&self, question: &Question, rows: &[Json]) -> Found {
        let rows: Vec<Json> = rows.iter().filter(|f| question.past_the_filter || fetch::kept(self.form, self.layer, f)).cloned().collect();
        let mut found = found(&rows, &question.field);
        found.retain(|_, (raw, _)| match &question.wanted {
            Wanted::Words(known) => !known.iter().any(|k| question.knows(k, raw)),
            Wanted::Outermost { markers, lowest, highest } => !markers.iter().any(|m| meaning::same(m, raw)) && (ordered(raw, lowest).is_lt() || ordered(raw, highest).is_gt()),
        });
        found
    }

    fn listed(&self, question: &Question) -> Option<Vec<String>> {
        let Wanted::Words(known) = &question.wanted else { return None };
        let field = self.offered.fields.iter().find(|f| f.name == question.field && f.name.contains('@') && !f.values.is_empty())?;
        Some(field.values.iter().filter(|v| !known.iter().any(|k| meaning::same(k, &json!(v)))).cloned().collect())
    }

    pub fn answers(&self, meaning: &Meaning) -> Vec<Beyond> {
        let mut unanswered: Vec<String> = Vec::new();
        let mut answers = Vec::new();
        for question in self.questions(meaning) {
            let (what, claim, field) = (question.what(), question.claim.clone(), question.field.clone());
            if let Some(values) = self.listed(&question) {
                answers.push(Beyond { what, claim, field, looked: Looked::ListOfTheSupplier, values, more: false, error: None, refused: false });
                continue;
            }
            let mut refused = false;
            let whole = match unanswered.last().filter(|_| unanswered.len() >= UNANSWERED) {
                Some(error) => Err(error.clone()),
                None => self.whole_layer(&question).map_err(|fault| {
                    let error = self.why(&fault);
                    refused = fault.is_refusal();
                    if matches!(fault, Fault::Unreachable(_) | Fault::Answered { status: 429 | 500.., .. }) {
                        unanswered.push(error.clone());
                    }
                    error
                }),
            };
            let (looked, outcome, error) = match whole {
                Ok(Some(whole)) => (Looked::WholeLayer, Ok((whole.found, whole.unfinished)), whole.error.map(|e| self.why(&e))),
                unasked => {
                    (Looked::AroundTheSample, self.nearby().map(|rows| (self.within(&question, rows), true)), unasked.err())
                }
            };
            answers.push(match outcome {
                Ok((found, unfinished)) => {
                    let values = if what == What::LowerOrHigherThanTheSample { outermost(&found) } else { most_common(&found, SHOWN) };
                    Beyond { what, claim, field, looked, more: unfinished || values.len() < found.len(), values: values.into_iter().cloned().collect(), error, refused }
                }
                Err(error) => Beyond { what, claim, field, looked: Looked::NotAnswered, values: Vec::new(), more: true, error: Some(error), refused: false },
            });
        }
        answers
    }
}

impl Beyond {
    pub fn judged(&self) -> Judged {
        match (&self.error, self.looked) {
            (Some(why), _) if !self.refused => Judged::NotLookedAt(why.clone()),
            (_, Looked::AroundTheSample) => Judged::OnlyAroundTheSample,
            _ => Judged::Good,
        }
    }
}

fn with_its_edge([w, s, e, n]: [f64; 4]) -> [f64; 4] {
    let (x, y) = ((e - w) * EDGE + LEAST_EDGE, (n - s) * EDGE + LEAST_EDGE);
    [(w - x).max(WORLD[0]).min(w), (s - y).max(WORLD[1]).min(s), (e + x).min(WORLD[2]).max(e), (n + y).min(WORLD[3]).max(n)]
}

fn cannot_search_by_the_identifier() -> String {
    tr("de dienst kan niet op het nummer zoeken", "the service cannot search by the identifier").into()
}

pub fn without_meaning(answers: &[Beyond]) -> impl Iterator<Item = &Beyond> {
    answers.iter().filter(|a| a.what == What::WordsWithoutMeaning && !a.values.is_empty())
}
