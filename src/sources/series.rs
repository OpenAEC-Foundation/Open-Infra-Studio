use std::cell::Cell;
use std::collections::hash_map::Entry;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::atomic::{AtomicU64, Ordering};

use chrono::{DateTime, FixedOffset, NaiveDate, NaiveDateTime, Utc};
use serde_json::{Map, Value as Json};

use crate::gis::{files, http};
use crate::lang::tr;
use crate::sources::fetch::{self, Fault, Request, Server};
use crate::sources::form::{Decimal, Form, Meaning, Op, RowFormat, Rows, Series};
use crate::sources::meaning;

pub const RESULTS: [&str; 11] = ["last", "last_time", "last_status", "highest", "highest_time", "lowest", "lowest_time", "count", "first_time", "below", "above"];
const FAILED: &str = "failed";
const MOST_OBJECTS: usize = 50;
const MOST_MEGABYTES: u64 = 200;
const FAILURES_IN_A_ROW: usize = 3;
const NAMED: usize = 3;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Moment {
    Zoned(DateTime<FixedOffset>),
    Local(NaiveDateTime),
    Day(NaiveDate),
}

enum Stated {
    Moment(Moment),
    Since1970(i64),
}

impl Stated {
    fn read(raw: &Json) -> Option<Stated> {
        const LONGEST_DATE_IN_DIGITS: usize = 8;
        let digits = raw.as_str().map(str::trim).filter(|text| text.len() > LONGEST_DATE_IN_DIGITS).and_then(|text| text.parse().ok());
        raw.as_i64().or(digits).map(Stated::Since1970).or_else(|| Moment::read(raw).map(Stated::Moment))
    }

    fn moment(&self, milliseconds_in_one: i64) -> Option<Moment> {
        match self {
            Stated::Moment(moment) => Some(*moment),
            Stated::Since1970(time) => time.checked_mul(milliseconds_in_one).and_then(DateTime::from_timestamp_millis).map(|at| Moment::Zoned(at.fixed_offset())),
        }
    }
}

fn milliseconds_in_one<'a>(times: impl Iterator<Item = &'a Stated>) -> i64 {
    const YEAR_2286_IN_SECONDS: u64 = 10_000_000_000;
    let mut sizes: Vec<u64> = times.filter_map(|time| if let Stated::Since1970(time) = time { Some(time.unsigned_abs()) } else { None }).collect();
    sizes.sort_unstable();
    let middle = sizes.get(sizes.len().saturating_sub(1) / 2);
    if middle.is_some_and(|size| *size >= YEAR_2286_IN_SECONDS) { 1 } else { 1000 }
}

impl Moment {
    fn read(raw: &Json) -> Option<Moment> {
        let text = raw.as_str()?.trim();
        if let Ok(at) = DateTime::parse_from_rfc3339(text) {
            return Some(Moment::Zoned(at));
        }
        let with_offset = text.strip_suffix('Z').map_or_else(|| text.to_owned(), |rest| format!("{rest}+0000"));
        let zoned = ["%Y-%m-%dT%H:%M:%S%.f%z", "%Y-%m-%d %H:%M:%S%.f%z", "%Y-%m-%dT%H:%M%z", "%Y-%m-%d %H:%M%z"].iter().find_map(|form| DateTime::parse_from_str(&with_offset, form).ok());
        if let Some(at) = zoned {
            return Some(Moment::Zoned(at));
        }
        let local = ["%Y-%m-%dT%H:%M:%S%.f", "%Y-%m-%d %H:%M:%S%.f", "%Y-%m-%dT%H:%M", "%Y-%m-%d %H:%M"].iter().find_map(|form| NaiveDateTime::parse_from_str(text, form).ok());
        local.map(Moment::Local).or_else(|| text.parse().ok().map(Moment::Day))
    }

    fn at(self) -> i64 {
        match self {
            Moment::Zoned(at) => at.timestamp_millis(),
            Moment::Local(at) => at.and_utc().timestamp_millis(),
            Moment::Day(day) => day.and_time(chrono::NaiveTime::MIN).and_utc().timestamp_millis(),
        }
    }

    fn day(self) -> NaiveDate {
        match self {
            Moment::Zoned(at) => at.date_naive(),
            Moment::Local(at) => at.date(),
            Moment::Day(day) => day,
        }
    }

    fn is_after(self, now: DateTime<Utc>) -> bool {
        const CLOCK_DIFFERENCE: chrono::TimeDelta = chrono::TimeDelta::minutes(5);
        const FURTHEST_TIME_ZONE: chrono::TimeDelta = chrono::TimeDelta::hours(14);
        let margin = if matches!(self, Moment::Zoned(_)) { CLOCK_DIFFERENCE } else { FURTHEST_TIME_ZONE };
        self.at() > (now + margin).timestamp_millis()
    }

    fn written(self) -> String {
        match self {
            Moment::Zoned(at) => at.format("%Y-%m-%d %H:%M %:z").to_string(),
            Moment::Local(at) => at.format("%Y-%m-%d %H:%M").to_string(),
            Moment::Day(day) => day.to_string(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Measured {
    Value(f64),
    Below(Option<f64>),
    Above(Option<f64>),
}

impl Measured {
    fn order(self) -> (u8, f64) {
        match self {
            Measured::Value(value) => (0, value),
            Measured::Below(limit) => (1, limit.unwrap_or(f64::NEG_INFINITY)),
            Measured::Above(limit) => (2, limit.unwrap_or(f64::INFINITY)),
        }
    }
}

#[derive(Clone, Debug)]
struct Reading {
    moment: Moment,
    measured: Option<Measured>,
    word: Option<String>,
    preference: usize,
}

impl Reading {
    fn goes_before(&self, other: &Reading) -> bool {
        let (Some(own), Some(others)) = (self.measured, other.measured) else { return self.measured.is_some() };
        let ((kind, value), (other_kind, other_value)) = (own.order(), others.order());
        self.preference.cmp(&other.preference).then(kind.cmp(&other_kind)).then(value.total_cmp(&other_value)).then_with(|| self.word.cmp(&other.word)).is_lt()
    }
}

enum Row {
    Unread,
    Refused(String),
    Counts(Option<Measured>, Option<String>, usize),
}

#[derive(Clone, Debug, Default)]
struct Read {
    readings: Vec<Reading>,
    refused: BTreeMap<String, usize>,
    ahead: usize,
    unread: usize,
}

fn unusable(why: &str) -> String {
    format!("{}: {why}", tr("het antwoord heeft niet de rijen die het formulier noemt", "the answer does not hold the rows the form names"))
}

fn step<'a>(from: &'a Json, path: &str) -> Option<&'a Json> {
    if let Some(whole) = from.get(path) {
        return Some(whole);
    }
    path.split('.').try_fold(from, |at, name| match name.parse::<usize>() {
        Ok(index) if at.is_array() => at.get(index),
        _ => at.get(name),
    })
}

fn each_csv_row(rows: &Rows, body: &str, needed: &BTreeSet<&String>, take: &mut dyn FnMut(Option<&dyn Fn(&str) -> Json>)) -> Result<(), String> {
    let mut records = files::csv_records(body, rows.separator.unwrap_or(','), &mut Vec::new()).into_iter().map(|(_, fields)| fields);
    let columns = if rows.columns.is_empty() { records.next().unwrap_or_default() } else { rows.columns.clone() };
    if let Some(missing) = needed.iter().find(|name| !columns.iter().any(|column| column == **name)) {
        return Err(unusable(&format!("{} «{missing}»", tr("geen kolom", "no column"))));
    }
    let places: HashMap<&str, usize> = columns.iter().enumerate().map(|(at, name)| (name.as_str(), at)).collect();
    for fields in records.filter(|fields| fields.iter().any(|field| !field.trim().is_empty())) {
        if fields.len() != columns.len() {
            take(None);
            continue;
        }
        take(Some(&|name| places.get(name).map(|at| fields[*at].trim()).filter(|text| !text.is_empty()).map_or(Json::Null, Json::from)));
    }
    Ok(())
}

fn each_json_row(rows: &Rows, body: &str, take: &mut dyn FnMut(Option<&dyn Fn(&str) -> Json>)) -> Result<(), String> {
    let answer: Json = serde_json::from_str(body).map_err(|e| unusable(&e.to_string()))?;
    let listed = match &rows.path {
        Some(path) => step(&answer, path),
        None => Some(&answer),
    };
    let listed = listed.and_then(Json::as_array).ok_or_else(|| unusable(&format!("{} «{}»", tr("geen lijst bij", "no list at"), rows.path.as_deref().unwrap_or("."))))?;
    for row in listed {
        match row {
            Json::Array(cells) if cells.len() == rows.columns.len() => {
                take(Some(&|name| rows.columns.iter().position(|column| column == name).map_or(Json::Null, |at| cells[at].clone())));
            }
            Json::Object(_) => take(Some(&|name| step(row, name).cloned().unwrap_or(Json::Null))),
            _ => take(None),
        }
    }
    Ok(())
}

fn number(raw: &Json, decimal: Option<Decimal>) -> Option<f64> {
    match (raw, decimal) {
        (Json::String(written), Some(decimal)) => decimal.plain(written)?.parse().ok().filter(|value: &f64| value.is_finite()),
        _ => meaning::number(raw),
    }
}

impl Series {
    fn preference(&self, status: &Json) -> usize {
        let listed = self.use_only.iter().find(|filter| filter.op == Op::In && Some(&filter.field) == self.status.as_ref());
        listed.and_then(|filter| filter.accepted().position(|word| meaning::same(word, status))).unwrap_or_default()
    }

    fn row(&self, row: &dyn Fn(&str) -> Json) -> Row {
        if let Some(filter) = self.use_only.iter().find(|filter| !fetch::passes(filter, &row(&filter.field))) {
            let word = meaning::text(&row(&filter.field)).unwrap_or_else(|| tr("leeg", "empty").to_owned());
            return Row::Refused(format!("{} = {word}", filter.field));
        }
        let status = self.status.as_deref().map(row).unwrap_or_default();
        let raw = row(&self.value);
        let value = number(&raw, self.decimal);
        let beyond = self.limits.as_ref().and_then(|limits| {
            let reason = meaning::text(&row(&limits.reason))?;
            let limit = || limits.value.as_deref().and_then(|column| number(&row(column), self.decimal)).or(value);
            let measured = if limits.below.contains(&reason) { Measured::Below(limit()) } else if limits.above.contains(&reason) { Measured::Above(limit()) } else { return None };
            Some((measured, reason))
        });
        let (measured, word) = match beyond {
            Some((measured, reason)) => (Some(measured), Some(reason)),
            None => (value.map(Measured::Value), meaning::text(&status)),
        };
        if measured.is_none() && !meaning::blank(&raw) {
            return Row::Unread;
        }
        Row::Counts(measured, word, self.preference(&status))
    }

    fn read(&self, body: &str, now: DateTime<Utc>, until: Option<NaiveDate>) -> Result<Read, String> {
        let body = body.trim_start_matches('\u{feff}');
        let mut read = Read::default();
        if body.trim().is_empty() {
            return Ok(read);
        }
        let mut rows: Vec<(Option<Stated>, Row)> = Vec::new();
        let mut take = |row: Option<&dyn Fn(&str) -> Json>| rows.push(row.map_or((None, Row::Unread), |row| (Stated::read(&row(&self.time)), self.row(row))));
        match self.rows.format {
            RowFormat::Csv => each_csv_row(&self.rows, body, &self.columns_read(), &mut take)?,
            RowFormat::Json => each_json_row(&self.rows, body, &mut take)?,
        }
        let milliseconds_in_one = milliseconds_in_one(rows.iter().filter_map(|(time, _)| time.as_ref()));
        for (time, row) in rows {
            let Some(moment) = time.and_then(|time| time.moment(milliseconds_in_one)) else {
                read.unread += 1;
                continue;
            };
            if until.is_some_and(|last| moment.day() > last) {
                continue;
            }
            if moment.is_after(now) {
                read.ahead += 1;
                continue;
            }
            match row {
                Row::Unread => read.unread += 1,
                Row::Refused(word) => {
                    *read.refused.entry(word).or_default() += 1;
                    read.readings.push(Reading { moment, measured: None, word: None, preference: 0 });
                }
                Row::Counts(measured, word, preference) => read.readings.push(Reading { moment, measured, word, preference }),
            }
        }
        if read.unread > 0 && read.readings.is_empty() && read.ahead == 0 {
            return Err(unusable(&format!("{} {}", read.unread, tr("rijen, geen enkele met een leesbare tijd en waarde", "rows, not one with a readable time and value"))));
        }
        Ok(read)
    }
}

struct Settled {
    found: Map<String, Json>,
    in_doubt: usize,
}

fn settled(in_order_of_preference: Vec<Vec<Reading>>) -> Settled {
    let mut known: HashMap<i64, Reading> = HashMap::new();
    let mut in_doubt = BTreeSet::new();
    for readings in in_order_of_preference {
        let mut own: HashMap<i64, Reading> = HashMap::new();
        for reading in readings.into_iter().filter(|reading| !known.contains_key(&reading.moment.at())) {
            match own.entry(reading.moment.at()) {
                Entry::Vacant(place) => {
                    place.insert(reading);
                }
                Entry::Occupied(mut place) => {
                    if place.get().measured.is_some() && reading.measured.is_some() && place.get().measured != reading.measured {
                        in_doubt.insert(reading.moment.at());
                    }
                    if reading.goes_before(place.get()) {
                        place.insert(reading);
                    }
                }
            }
        }
        known.extend(own);
    }
    let mut used: Vec<(Measured, Reading)> = known.into_values().filter_map(|reading| Some((reading.measured?, reading))).collect();
    used.sort_by_key(|(_, reading)| reading.moment.at());
    let mut found: Map<String, Json> = RESULTS.iter().map(|name| ((*name).to_owned(), Json::Null)).collect();
    found["count"] = Json::from(used.len());
    let in_doubt = in_doubt.len();
    let (Some((_, first)), Some((last, newest))) = (used.first(), used.last()) else { return Settled { found, in_doubt } };
    found["first_time"] = Json::from(first.moment.written());
    found["last_time"] = Json::from(newest.moment.written());
    found["last_status"] = Json::from(newest.word.clone());
    if let Measured::Value(value) = last {
        found["last"] = Json::from(*value);
    }
    let ran = |wanted: fn(&Measured) -> Option<Option<f64>>| -> Option<Vec<f64>> {
        let limits: Vec<Option<f64>> = used.iter().filter_map(|(measured, _)| wanted(measured)).collect();
        (!limits.is_empty()).then(|| limits.into_iter().flatten().collect())
    };
    let below = ran(|m| if let Measured::Below(limit) = m { Some(*limit) } else { None });
    let above = ran(|m| if let Measured::Above(limit) = m { Some(*limit) } else { None });
    let values = || used.iter().filter_map(|(measured, reading)| if let Measured::Value(value) = measured { Some((*value, reading.moment)) } else { None });
    let mut outermost = |name: &str, of: Option<(f64, Moment)>| {
        if let Some((value, moment)) = of {
            found[name] = Json::from(value);
            found[format!("{name}_time").as_str()] = Json::from(moment.written());
        }
    };
    if above.is_none() {
        outermost("highest", values().reduce(|a, b| if b.0 > a.0 { b } else { a }));
    }
    if below.is_none() {
        outermost("lowest", values().reduce(|a, b| if b.0 < a.0 { b } else { a }));
    }
    found["below"] = Json::from(below.and_then(|limits| limits.into_iter().reduce(f64::min)));
    found["above"] = Json::from(above.and_then(|limits| limits.into_iter().reduce(f64::max)));
    Settled { found, in_doubt }
}

fn field(name: &str, result: &str) -> String {
    format!("@{name}.{result}")
}

pub fn is_result(field: &str) -> bool {
    field.rsplit_once('.').is_some_and(|(_, result)| result == FAILED || RESULTS.contains(&result))
}

fn write(feature: &mut Json, name: &str, found: Map<String, Json>) {
    if let Some(properties) = feature["properties"].as_object_mut() {
        properties.extend(found.into_iter().map(|(result, value)| (field(name, &result), value)));
    }
}

fn write_failure(feature: &mut Json, name: &str, why: &str) {
    write(feature, name, RESULTS.iter().map(|result| ((*result).to_owned(), Json::Null)).chain([(FAILED.to_owned(), Json::from(why))]).collect());
}

pub fn without_results(mut feature: Json, meaning: Option<&Meaning>) -> Json {
    if let (Some(meaning), Some(properties)) = (meaning.filter(|m| !m.series.is_empty()), feature["properties"].as_object_mut()) {
        properties.retain(|name, _| meaning.series_behind(name).is_none());
    }
    feature
}

pub fn not_read_now(meaning: &Meaning, feature: &Json, property: &str) -> bool {
    meaning.series_of_property(property).is_some_and(|name| !feature["properties"][field(name, FAILED)].is_null())
}

fn address(series: &Series, template: &str, properties: &Json) -> Option<Result<String, String>> {
    let mut address = String::new();
    let mut rest = template;
    while let Some((before, after)) = rest.split_once('{') {
        let (field, after) = after.split_once('}')?;
        address.push_str(before);
        let value = meaning::text(&properties[field])?;
        address.push_str(&if address.is_empty() { value } else { http::encode(&value) });
        rest = after;
    }
    address.push_str(rest);
    let allowed = series.origin.as_deref().and_then(http::origin);
    if template.starts_with('{') && http::origin(&address) != allowed {
        return Some(Err(format!("{address} · {} {}", tr("wijst niet naar de server die het formulier noemt:", "does not lead to the server the form names:"), series.origin.as_deref().unwrap_or_default())));
    }
    Some(Ok(address))
}

struct Pending {
    row: usize,
    parts: Vec<Option<Vec<Reading>>>,
    waiting: usize,
}

#[derive(Default)]
struct Tally {
    failures: Vec<(String, String)>,
    refused: BTreeMap<String, usize>,
    ahead: usize,
    unread: usize,
    in_doubt: usize,
}

fn objects(count: usize) -> String {
    if count == 1 { tr("1 object", "1 object").to_owned() } else { format!("{count} {}", tr("objecten", "objects")) }
}

fn megabytes(bytes: u64) -> String {
    format!("{:.1} MB", bytes as f64 / 1e6)
}

impl Tally {
    fn missing(&self, asked: usize) -> Option<String> {
        (!self.failures.is_empty()).then(|| {
            let mut by_reason: Vec<(&String, Vec<String>)> = Vec::new();
            for (object, why) in &self.failures {
                match by_reason.iter_mut().find(|(known, _)| *known == why) {
                    Some((_, objects)) => objects.push(object.clone()),
                    None => by_reason.push((why, vec![object.clone()])),
                }
            }
            let named: Vec<String> = by_reason.iter().take(NAMED).map(|(why, objects)| format!("{}{}: {why}", objects[..objects.len().min(NAMED)].join(", "), if objects.len() > NAMED { ", …" } else { "" })).collect();
            format!("{} {} {} {}; {}: {}{}", tr("Van", "Of"), objects(self.failures.len()), tr("kwam de meetreeks niet, van de", "the series of measurements did not come, out of"), asked,
                tr("hun meetwaarden zijn nu niet gelezen", "their measured values were not read now"), named.join("; "), if by_reason.len() > NAMED { "; …" } else { "" })
        })
    }

    fn says(self) -> Vec<String> {
        let mut said = Vec::new();
        if !self.refused.is_empty() {
            let named = self.refused.iter().map(|(word, rows)| format!("{rows} × {word}")).collect::<Vec<_>>().join(", ");
            said.push(format!("{}: {named}.", tr("Metingen die niet meetellen volgens het formulier", "Measurements that do not count by the form")));
        }
        if self.ahead > 0 {
            said.push(format!("{} {}", self.ahead, tr("rijen liggen in de toekomst en zijn geen meting.", "rows lie in the future and are no measurement.")));
        }
        if self.unread > 0 {
            said.push(format!("{} {}", self.unread, tr("rijen van de meetreeksen zijn niet te lezen en tellen niet mee.", "rows of the series of measurements cannot be read and do not count.")));
        }
        if self.in_doubt > 0 {
            said.push(format!("{} {}", self.in_doubt, tr("tijdstippen hebben in één reeks twee verschillende waarden; de status die het formulier het eerst noemt telt, en bij gelijke status de laagste waarde.", "moments have two different values in one series; the status the form names first counts, and with equal status the lowest value.")));
        }
        said
    }
}

fn called(form: &Form, layer: &str, feature: &Json) -> String {
    meaning::identifier_of(form, layer, feature).or_else(|| meaning::text(&feature["id"])).unwrap_or_else(|| "?".to_owned())
}

#[derive(Debug, Default)]
pub struct Gathered {
    pub says: Vec<String>,
    pub missing: Vec<String>,
}

impl Gathered {
    pub fn lines(self) -> Vec<String> {
        [self.missing, self.says].concat()
    }
}

pub fn gather(request: &Request, features: &mut [Json], until: Option<NaiveDate>) -> Result<Gathered, Fault> {
    let mut gathered = Gathered::default();
    let Some(meaning) = request.form.meaning(request.layer).filter(|m| !m.series.is_empty()) else { return Ok(gathered) };
    let unproven = meaning.unproven();
    for (name, series) in &meaning.series {
        let known = field(name, "count");
        let wanted: Vec<usize> = (0..features.len()).filter(|row| {
            let feature = &features[*row];
            feature["properties"].is_object() && feature["properties"].get(&known).is_none() && !feature["geometry"].is_null() && fetch::kept(request.form, request.layer, feature)
        }).collect();
        if wanted.is_empty() {
            continue;
        }
        if crate::sources::form::series_claims(name, series).iter().any(|claim| unproven.contains(claim)) {
            wanted.iter().for_each(|row| write_failure(&mut features[*row], name, "unproven"));
            continue;
        }
        let most = series.most_objects.unwrap_or(MOST_OBJECTS);
        if wanted.len() > most {
            let why = format!("{} {}; {} {most}. {}", objects(wanted.len()), tr("met een meetreeks in dit gebied", "with a series of measurements in this area"),
                tr("per keer worden er opgehaald, hoogstens:", "fetched at a time, at most:"), tr("Er is geen meetreeks opgehaald. Kies een kleiner gebied; staan de objecten er al, dan haalt GIS_UPDATE met AREA de meetwaarden van dat deel.", "No series was fetched. Choose a smaller area; for objects that are already there, GIS_UPDATE with AREA fetches the measured values of that part."));
            wanted.iter().for_each(|row| write_failure(&mut features[*row], name, &why));
            gathered.missing.push(why);
            continue;
        }
        let of_each = of_each(request, name, series, features, wanted, until)?;
        gathered.says.extend(of_each.says);
        gathered.missing.extend(of_each.missing);
    }
    Ok(gathered)
}

fn of_each(request: &Request, name: &str, series: &Series, features: &mut [Json], wanted: Vec<usize>, until: Option<NaiveDate>) -> Result<Gathered, Fault> {
    let server = fetch::server(request)?;
    let budget = series.most_megabytes.unwrap_or(MOST_MEGABYTES) * 1_000_000;
    let asked = wanted.len();
    let mut tally = Tally::default();
    let mut pending: HashMap<usize, Pending> = HashMap::new();
    let mut jobs = Vec::new();
    let mut fail = |features: &mut [Json], row: usize, why: String| {
        tally.failures.push((called(request.form, request.layer, &features[row]), why.clone()));
        write_failure(&mut features[row], name, &why);
    };
    for row in wanted {
        let addresses: Result<Vec<String>, String> = series.addresses.iter().filter_map(|template| address(series, template, &features[row]["properties"])).collect();
        match addresses {
            Ok(addresses) => {
                let waiting = addresses.len();
                if waiting == 0 {
                    write(&mut features[row], name, settled(Vec::new()).found);
                    continue;
                }
                pending.insert(row, Pending { row, parts: vec![None; waiting], waiting });
                jobs.extend(addresses.into_iter().enumerate().map(|(part, address)| (row, part, address)));
            }
            Err(why) => fail(features, row, why),
        }
    }
    server.tell(format!("{} {} {} {} MB…", tr("meetreeksen ophalen van", "fetching the series of measurements of"), objects(pending.len()), tr("en ten hoogste", "and at most"), budget / 1_000_000));
    let now = Utc::now();
    let (allowance, in_a_row) = (AtomicU64::new(budget), Cell::new(0));
    let fetched_so_far = || budget - allowance.load(Ordering::Relaxed);
    let (mut refused, mut ahead, mut unread, mut in_doubt) = (BTreeMap::<String, usize>::new(), 0, 0, 0);
    let mut stopped = None;
    let mut settle = |(row, part, _): (usize, usize, String), answer: Result<http::Fetched, Fault>| {
        let read = match answer.and_then(|fetched| server.data(fetched)) {
            Err(Fault::Cancelled) => return Err(Fault::Cancelled),
            Err(fault) => {
                in_a_row.set(in_a_row.get() + usize::from(matches!(fault, Fault::Unreachable(_) | Fault::Answered { status: 500.., .. })));
                let used_up = allowance.load(Ordering::Relaxed) == 0;
                if used_up || fault.ends_the_asking() || in_a_row.get() >= FAILURES_IN_A_ROW {
                    stopped = Some(if used_up { format!("{} {} MB", tr("gestopt bij de grens van", "stopped at the limit of"), budget / 1_000_000) } else { fault.says() });
                    return Err(fault);
                }
                Err(fault.says())
            }
            Ok(fetched) => {
                in_a_row.set(0);
                server.tell(format!("{}: {}", tr("meetreeksen ophalen", "fetching the series of measurements"), megabytes(fetched_so_far())));
                series.read(&http::decode_text(fetched.body), now, until)
            }
        };
        let Entry::Occupied(mut held) = pending.entry(row) else { return Ok(()) };
        match read {
            Err(why) => {
                held.remove();
                fail(features, row, why);
            }
            Ok(read) => {
                read.refused.into_iter().for_each(|(word, rows)| *refused.entry(word).or_default() += rows);
                ahead += read.ahead;
                unread += read.unread;
                let of = held.get_mut();
                of.parts[part] = Some(read.readings);
                of.waiting -= 1;
                if of.waiting == 0 {
                    let whole = held.remove();
                    let settled = settled(whole.parts.into_iter().flatten().collect());
                    in_doubt += settled.in_doubt;
                    write(&mut features[whole.row], name, settled.found);
                }
            }
        }
        Ok(())
    };
    let get = |server: &Server, (_, _, address): &(usize, usize, String)| server.once_within(address, &allowance);
    let mut waiting = jobs.into_iter();
    let mut ended = Ok(());
    while let (Ok(()), Some(job)) = (&ended, waiting.next()) {
        ended = server.each(vec![job], get, &mut settle);
        if ended.is_ok() && in_a_row.get() == 0 {
            ended = server.each(waiting.by_ref().collect(), get, &mut settle);
        }
    }
    if (request.cancelled)() {
        return Err(Fault::Cancelled);
    }
    if let (Err(fault), None) = (&ended, &stopped) {
        return Err(fault.clone());
    }
    let mut left: Vec<usize> = pending.into_keys().collect();
    left.sort_unstable();
    for row in left {
        fail(features, row, stopped.clone().unwrap_or_default());
    }
    (tally.refused, tally.ahead, tally.unread, tally.in_doubt) = (refused, ahead, unread, in_doubt);
    let came = asked - tally.failures.len();
    let missing = tally.missing(asked).into_iter().collect();
    let mut says = tally.says();
    says.insert(0, format!("{} {}, {}.", tr("Meetreeksen gelezen:", "Series of measurements read:"), objects(came), megabytes(fetched_so_far())));
    Ok(Gathered { says, missing })
}
