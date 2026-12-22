use std::cell::OnceCell;
use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use serde::Serialize;
use serde_json::{json, Value as Json};

use super::fetch::{self, Area, End, Fault, Offered, Request, Server, Together};
use super::form::{Filter, Form, Meaning, Op, PropertySource};
use super::meaning;
use crate::gis::crs::Transformer;
use crate::gis::site::envelope;
use crate::lang::tr;

const ROOM: u64 = 200;
const ROUNDS: usize = 4;
const SHOWN: usize = 20;
const ENDS: usize = 5;
const UNANSWERED: usize = 2;
const WORLD: [f64; 4] = [-180.0, -85.0, 180.0, 85.0];
const NEARBY_SIDES: f64 = 5.0;
const NEARBY_OBJECTS: u64 = 2000;
const LONGEST: Duration = Duration::from_secs(180);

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
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct LeftOut {
    pub objects: u64,
    pub of: u64,
    pub looked: Looked,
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
    pub sample: &'a [Json],
    pub area: &'a Area,
    pub key: Option<&'a str>,
    pub together: &'a Together,
    pub cancelled: &'a dyn Fn() -> bool,
    pub around: OnceCell<Result<Vec<Json>, String>>,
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

impl Question {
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
        let numbers = self.sample.iter().any(|f| f["properties"][field].is_number());
        words.map(|word| word.parse::<serde_json::Number>().ok().filter(|_| numbers).map_or(Json::String(word), Json::Number)).collect()
    }

    fn of_property(&self, name: &str, source: &PropertySource, questions: &mut Vec<Question>) {
        let markers = || source.missing.iter().filter_map(|m| m.marker()).filter_map(|m| serde_json::to_value(m).ok());
        if let Some(field) = &source.from {
            let claim = format!("properties.{name}");
            if !source.map.is_empty() {
                let known = source.map.keys().cloned().chain(markers().filter_map(|m| meaning::text(&m)));
                questions.push(Question { claim, field: field.clone(), wanted: Wanted::Words(self.typed(field, known)), past_the_filter: false });
            } else {
                let seen: Vec<&Json> = self.sample.iter().map(|f| &f["properties"][field.as_str()]).filter(|raw| raw.is_number() || day(raw)).collect();
                let ends = seen.iter().min_by(|a, b| ordered(a, b)).zip(seen.iter().max_by(|a, b| ordered(a, b)));
                if let Some((lowest, highest)) = ends {
                    let markers = markers().filter(|m| m.is_number() == highest.is_number()).collect();
                    questions.push(Question { claim, field: field.clone(), wanted: Wanted::Outermost { markers, lowest: (*lowest).clone(), highest: (*highest).clone() }, past_the_filter: false });
                }
            }
        }
        if let Some(field) = source.datum_field.as_ref().filter(|_| !source.datum_map.is_empty()) {
            questions.push(Question { claim: format!("properties.{name}.datum"), field: field.clone(), wanted: Wanted::Words(self.typed(field, source.datum_map.keys().cloned())), past_the_filter: false });
        }
        if let Some(next) = &source.otherwise {
            self.of_property(&format!("{name}.otherwise"), next, questions);
        }
    }

    fn questions(&self, meaning: &Meaning) -> Vec<Question> {
        let mut questions = Vec::new();
        let mut words = |claim: String, field: &str, known: Vec<String>, past_the_filter: bool| {
            questions.push(Question { claim, field: field.to_owned(), wanted: Wanted::Words(self.typed(field, known.into_iter())), past_the_filter });
        };
        if let Some(from) = &meaning.kind_from {
            words("kind".into(), &from.field, from.map.keys().cloned().collect(), false);
        }
        if let Some(status) = &meaning.status {
            for rule in status.rules() {
                words(status.claim(rule), &rule.field, rule.map.keys().cloned().collect(), false);
            }
        }
        if let Some(super::form::LineStart::Field(from)) = &meaning.start {
            words("start".into(), &from.field, from.map.keys().cloned().collect(), false);
        }
        for filter in self.form.filter.iter().chain(self.form.layer(self.layer).into_iter().flat_map(|l| &l.filter)) {
            if matches!(filter.op, Op::Equal | Op::NotEqual | Op::In) {
                let known = match filter.value.as_ref().and_then(Json::as_array) {
                    Some(each) => each.iter().filter_map(meaning::text).collect(),
                    None => filter.value.iter().filter_map(meaning::text).collect(),
                };
                words("filter".into(), &filter.field, known, true);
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
        let layer = form.layer(self.layer).ok_or(self.layer)?;
        let server = Server::new(&form, layer, self.key, self.cancelled).remembering(self.together);
        let mut session = server.open()?;
        if session.filtered_there().is_empty() || !session.divisible() || form.limits.max_area.is_some() {
            return Ok(None);
        }
        let Some(bbox) = self.whole_box(session.area_crs()) else { return Ok(None) };
        let part = session.fetch(bbox, ROOM);
        match part.end {
            End::Failed(fault) if part.features.is_empty() => Err(fault.told(|says| server.clean(says))),
            End::Cancelled => Err(Fault::Cancelled),
            End::Failed(fault) => Ok(Some(Rows { features: part.features, error: Some(fault.told(|says| server.clean(says))) })),
            _ => Ok(Some(Rows { features: part.features, error: None })),
        }
    }

    fn whole_box(&self, crs: &str) -> Option<[f64; 4]> {
        let extent = self.offered.extent.or(self.form.coverage.as_ref().map(|c| c.bbox)).unwrap_or(WORLD);
        Transformer::new("EPSG:4326", crs).and_then(|t| envelope(extent, &t)).ok()
    }

    fn left_out_of_the_layer(&self) -> Option<LeftOut> {
        let layer = self.form.layer(self.layer)?;
        let server = Server::new(self.form, layer, self.key, self.cancelled).remembering(self.together);
        let session = server.open().ok()?;
        let filters = server.filters();
        if !filters.iter().all(|f| session.filtered_there().contains(f)) || self.form.limits.max_area.is_some() {
            return None;
        }
        let bbox = self.whole_box(session.area_crs())?;
        let (of, kept) = (session.count_where(bbox, &[])?, session.count_where(bbox, &filters)?);
        Some(LeftOut { objects: of.checked_sub(kept)?, of, looked: Looked::WholeLayer })
    }

    pub fn left_out(&self) -> Option<Result<LeftOut, String>> {
        if self.form.filter.is_empty() && self.form.layer(self.layer)?.filter.is_empty() {
            return None;
        }
        Some(self.left_out_of_the_layer().map_or_else(|| self.nearby().map(|rows| LeftOut {
            objects: rows.iter().filter(|row| !fetch::kept(self.form, self.layer, row)).count() as u64,
            of: rows.len() as u64,
            looked: Looked::AroundTheSample,
        }), Ok))
    }

    fn nearby(&self) -> Result<&Vec<Json>, String> {
        self.around.get_or_init(|| self.around()).as_ref().map_err(String::clone)
    }

    fn around(&self) -> Result<Vec<Json>, String> {
        let mut form = self.form.clone();
        form.filter.clear();
        form.layers.iter_mut().for_each(|l| l.filter.clear());
        let [w, s, e, n] = self.area.bbox;
        let (x, y) = ((e - w) * (NEARBY_SIDES - 1.0) / 2.0, (n - s) * (NEARBY_SIDES - 1.0) / 2.0);
        let area = Area { crs: self.area.crs.clone(), bbox: [w - x, s - y, e + x, n + y] };
        fetch::fetch(Request { form: &form, layer: self.layer, together: self.together, area, key: self.key, most: Some(NEARBY_OBJECTS), cancelled: self.cancelled }).map(|d| self.with_empty_filter_fields(d.features)).map_err(String::from)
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
        let filter = |op: Op, value: &Json| Filter { field: question.field.clone(), op, value: Some(value.clone()) };
        match &question.wanted {
            Wanted::Words(known) => {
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
                    all.extend(fresh);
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
            Wanted::Words(known) => !known.iter().any(|k| meaning::same(k, raw)),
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
        let started = Instant::now();
        let mut unanswered: Vec<String> = Vec::new();
        let mut answers = Vec::new();
        for question in self.questions(meaning) {
            let (what, claim, field) = (question.what(), question.claim.clone(), question.field.clone());
            if let Some(values) = self.listed(&question) {
                answers.push(Beyond { what, claim, field, looked: Looked::ListOfTheSupplier, values, more: false, error: None });
                continue;
            }
            if (self.cancelled)() {
                break;
            }
            let whole = match unanswered.last().filter(|_| unanswered.len() >= UNANSWERED) {
                Some(error) => Err(error.clone()),
                None if started.elapsed() > LONGEST => Err(tr("de dienst is te traag; niet meer gevraagd", "the service is too slow; not asked any more").to_owned()),
                None => self.whole_layer(&question).map_err(|fault| {
                    let error = fault.says();
                    if matches!(fault, Fault::Unreachable(_) | Fault::Answered { status: 429 | 500.., .. }) {
                        unanswered.push(error.clone());
                    }
                    error
                }),
            };
            let (looked, outcome, error) = match whole {
                Ok(Some(whole)) => (Looked::WholeLayer, Ok((whole.found, whole.unfinished)), whole.error.map(|e| e.says())),
                unasked => {
                    (Looked::AroundTheSample, self.nearby().map(|rows| (self.within(&question, rows), true)), unasked.err())
                }
            };
            answers.push(match outcome {
                Ok((found, unfinished)) => {
                    let values = if what == What::LowerOrHigherThanTheSample { outermost(&found) } else { most_common(&found, SHOWN) };
                    Beyond { what, claim, field, looked, more: unfinished || values.len() < found.len(), values: values.into_iter().cloned().collect(), error }
                }
                Err(error) => Beyond { what, claim, field, looked: Looked::NotAnswered, values: Vec::new(), more: true, error: Some(error) },
            });
        }
        answers
    }
}

pub fn not_checked(answers: &[Beyond]) -> impl Iterator<Item = String> + use<'_> {
    answers.iter().filter_map(|a| Some(format!("{} ({}): {}", a.claim, a.field, a.error.as_ref()?)))
}

pub fn only_around(answers: &[Beyond]) -> impl Iterator<Item = String> + use<'_> {
    answers.iter().filter(|a| a.looked == Looked::AroundTheSample && a.error.is_none()).map(|a| format!("{} ({})", a.claim, a.field))
}

pub fn without_meaning(answers: &[Beyond]) -> impl Iterator<Item = &Beyond> {
    answers.iter().filter(|a| a.what == What::WordsWithoutMeaning && !a.values.is_empty())
}
