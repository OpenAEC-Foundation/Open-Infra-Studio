use chrono::format::{parse, Item, Numeric, Parsed, StrftimeItems};
use std::collections::BTreeMap;

use chrono::{Datelike, DateTime, FixedOffset, NaiveDate, NaiveDateTime, NaiveTime, SecondsFormat, TimeZone};
use chrono_tz::Tz;
use serde::{Deserialize, Serialize};

const FOUR_DIGITS: std::ops::RangeInclusive<i32> = 1000..=9999;
const DAYS: [&str; 6] = ["%d/%m/%Y", "%m/%d/%Y", "%d-%m-%Y", "%m-%d-%Y", "%d.%m.%Y", "%Y/%m/%d"];
const CLOCKS: [&str; 6] = ["", " %H:%M", " %H:%M:%S", " %I:%M %p", " %I:%M:%S %p", " %H:%M:%S %z"];
const AT_GREENWICH: [&str; 3] = ["UTC", "GMT", "Z"];
const LAST_YEAR_COUNTED_TO: i32 = 2500;
const COULD_BE_DAYS: f64 = 1e5;
const COULD_BE_SECONDS: f64 = 1e10;

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum DateFrom {
    Iso,
    EpochS,
    EpochMs,
    #[serde(untagged)]
    Pattern(String),
}

impl DateFrom {
    pub fn can_be_read(&self) -> bool {
        let DateFrom::Pattern(pattern) = self else { return true };
        let sound = StrftimeItems::new(pattern).all(|item| item != Item::Error);
        let example = || DateTime::from_timestamp(1_234_567_890, 0).map(|at| at.format(pattern).to_string());
        sound && !names_a_zone(pattern) && example().and_then(|text| by_pattern(&text, pattern)).is_some_and(|read| read.starts_with("2009"))
    }
}

fn names_a_zone(pattern: &str) -> bool {
    let after_the_clock = StrftimeItems::new(pattern).skip_while(|item| !matches!(item, Item::Numeric(Numeric::Hour | Numeric::Hour12, _) | Item::Fixed(_)));
    let written = after_the_clock.map(|item| match item {
        Item::Literal(text) => text.to_owned(),
        Item::OwnedLiteral(text) => text.into_string(),
        _ => " ".to_owned(),
    }).collect::<String>();
    let is_a_zone = |word: &str| AT_GREENWICH.contains(&word) || (3..=5).contains(&word.len()) && word.bytes().all(|b| b.is_ascii_uppercase());
    let named = letters(&written).any(|(_, word)| is_a_zone(word));
    named
}

fn letters(text: &str) -> impl Iterator<Item = (usize, &str)> {
    text.split(|c: char| !c.is_alphabetic()).filter(|word| !word.is_empty()).map(|word| (word.as_ptr() as usize - text.as_ptr() as usize, word))
}

enum Moment {
    Part(String),
    Day(NaiveDate),
    Clock(NaiveDateTime),
    Placed(DateTime<FixedOffset>),
}

fn day(text: &str) -> Option<Moment> {
    let digits = text.bytes().filter(|b| *b != b'-').all(|b| b.is_ascii_digit());
    let known = |text: &str| NaiveDate::parse_from_str(text, "%Y-%m-%d").ok();
    match text.len() {
        _ if !digits => None,
        4 => known(&format!("{text}-01-01")).map(|_| Moment::Part(text.to_owned())),
        7 => known(&format!("{text}-01")).map(|_| Moment::Part(text.to_owned())),
        8 => NaiveDate::parse_from_str(text, "%Y%m%d").ok().map(Moment::Day),
        10 => known(text).map(Moment::Day),
        _ => None,
    }
}

fn offset(text: &str) -> Option<FixedOffset> {
    let text = text.trim();
    if AT_GREENWICH.iter().any(|zero| text.eq_ignore_ascii_case(zero)) {
        return FixedOffset::east_opt(0);
    }
    let (west, digits) = text.strip_prefix('-').map(|rest| (true, rest)).or_else(|| text.strip_prefix('+').map(|rest| (false, rest)))?;
    let digits = digits.replace(':', "");
    if !matches!(digits.len(), 2 | 4) || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let (hours, minutes): (i32, i32) = (digits[..2].parse().ok()?, digits.get(2..).filter(|m| !m.is_empty()).map_or(Some(0), |m| m.parse().ok())?);
    let seconds = (minutes < 60).then_some(hours * 3600 + minutes * 60)?;
    FixedOffset::east_opt(if west { -seconds } else { seconds })
}

fn moment(text: &str) -> Option<Moment> {
    let text = text.trim();
    let Some((date, rest)) = text.split_once(['T', 't', ' ']) else { return day(text) };
    let Moment::Day(date) = day(date)? else { return None };
    let rest = rest.trim();
    let clock_ends = rest.find(|c: char| !(c.is_ascii_digit() || matches!(c, ':' | '.' | ','))).unwrap_or(rest.len());
    let (clock, zone) = rest.split_at(clock_ends);
    let clock = clock.replace(',', ".");
    let clock = ["%H:%M:%S%.f", "%H:%M", "%H%M%S%.f", "%H%M"].iter().find_map(|form| NaiveTime::parse_from_str(&clock, form).ok())?;
    let there = date.and_time(clock);
    if zone.is_empty() {
        return Some(Moment::Clock(there));
    }
    there.and_local_timezone(offset(zone)?).single().map(Moment::Placed)
}

fn written(moment: Moment) -> String {
    let short = |text: String| match text.split_once('.') {
        Some((whole, fraction)) => {
            let end = fraction.find(|c: char| !c.is_ascii_digit()).unwrap_or(fraction.len());
            let (digits, zone) = fraction.split_at(end);
            let digits = digits.trim_end_matches('0');
            if digits.is_empty() { format!("{whole}{zone}") } else { format!("{whole}.{digits}{zone}") }
        }
        None => text,
    };
    match moment {
        Moment::Part(text) => text,
        Moment::Day(day) => day.format("%Y-%m-%d").to_string(),
        Moment::Clock(at) => short(at.format("%Y-%m-%dT%H:%M:%S%.f").to_string()),
        Moment::Placed(at) => short(at.to_rfc3339_opts(SecondsFormat::AutoSi, true)),
    }
}

pub(crate) fn local(text: &str) -> Option<DateTime<chrono::Local>> {
    let Moment::Placed(at) = moment(text)? else { return None };
    Some(at.with_timezone(&chrono::Local))
}

pub fn iso(text: &str) -> Option<String> {
    moment(text).map(written)
}

pub fn since_1970(count: f64, from: &DateFrom, also_around_1970: bool) -> Option<String> {
    let (milliseconds, could_be_something_else) = if *from == DateFrom::EpochS { (count * 1000.0, COULD_BE_DAYS) } else { (count, COULD_BE_SECONDS) };
    if count.abs() < could_be_something_else && !also_around_1970 {
        return None;
    }
    let at = DateTime::from_timestamp_millis(milliseconds.round() as i64)?;
    (*FOUR_DIGITS.start()..=LAST_YEAR_COUNTED_TO).contains(&at.year()).then(|| written(Moment::Placed(at.fixed_offset())))
}

pub fn zone(name: &str) -> Option<Tz> {
    name.parse().ok()
}

fn day_begun(at: &DateTime<FixedOffset>, zone: Tz) -> Option<NaiveDate> {
    let there = at.with_timezone(&zone);
    let day = there.date_naive();
    let begins = |clock: NaiveTime| zone.from_local_datetime(&day.and_time(clock)).earliest();
    let first = begins(NaiveTime::MIN).or_else(|| begins(NaiveTime::from_hms_opt(1, 0, 0)?))?;
    (first == there).then_some(day)
}

pub fn day_in(written_moment: &str, zone: Tz) -> Option<String> {
    let Moment::Placed(at) = moment(written_moment)? else { return None };
    day_begun(&at, zone).map(|day| written(Moment::Day(day)))
}

pub struct DaysIn {
    pub zone: String,
    pub clocks: BTreeMap<String, usize>,
}

const FEWEST_DAYS_THAT_SHOW_A_ZONE: usize = 2;

pub fn zone_of_the_days(moments: &[String], near: [f64; 2]) -> Option<DaysIn> {
    let at: Vec<DateTime<FixedOffset>> = moments.iter().map(|text| match moment(text) {
        Some(Moment::Placed(at)) => Some(at),
        _ => None,
    }).collect::<Option<_>>()?;
    if at.iter().map(DateTime::timestamp).collect::<std::collections::BTreeSet<_>>().len() < FEWEST_DAYS_THAT_SHOW_A_ZONE {
        return None;
    }
    let fits = |name: &str| zone(name).is_some_and(|zone| at.iter().all(|at| day_begun(at, zone).is_some()));
    let away = |[x, y]: [f64; 2]| {
        let turned = (x - near[0]).rem_euclid(360.0);
        (turned.min(360.0 - turned) * near[1].to_radians().cos()).hypot(y - near[1])
    };
    let nearest = || include_str!("../../assets/time_zones.txt").lines().filter_map(|line| {
        let (name, place) = line.split_once(' ')?;
        let (x, y) = place.split_once(' ')?;
        Some((name, away([x.parse().ok()?, y.parse().ok()?])))
    }).filter(|(name, _)| fits(name)).min_by(|(_, a), (_, b)| a.total_cmp(b)).map(|(name, _)| name);
    let zone = if fits("UTC") { "UTC" } else { nearest()? };
    let mut clocks = BTreeMap::new();
    for at in &at {
        *clocks.entry(at.to_utc().format("%H:%M UTC").to_string()).or_default() += 1;
    }
    Some(DaysIn { zone: zone.to_owned(), clocks })
}

fn zone_as_an_offset(text: &str, pattern: &str) -> Option<(String, String)> {
    if !pattern.contains("%Z") {
        return Some((text.to_owned(), pattern.to_owned()));
    }
    let (at, zone) = letters(text).find(|(_, word)| AT_GREENWICH.contains(word))?;
    Some((format!("{}+0000{}", &text[..at], &text[at + zone.len()..]), pattern.replace("%Z", "%z")))
}

pub fn by_pattern(text: &str, pattern: &str) -> Option<String> {
    let (text, pattern) = zone_as_an_offset(text.trim(), pattern)?;
    let mut parsed = Parsed::new();
    parse(&mut parsed, &text, StrftimeItems::new(&pattern)).ok()?;
    let says_a_clock = [parsed.hour_div_12(), parsed.hour_mod_12(), parsed.minute(), parsed.second(), parsed.nanosecond()].iter().any(Option::is_some);
    let says_a_day = [parsed.day(), parsed.ordinal(), parsed.week_from_sun(), parsed.week_from_mon(), parsed.isoweek()].iter().any(Option::is_some) || parsed.weekday().is_some();
    let day = says_a_day.then(|| parsed.to_naive_date()).transpose().ok()?;
    let clock = says_a_clock.then(|| parsed.to_naive_time()).transpose().ok()?;
    let moment = match (day, clock, parsed.offset()) {
        (Some(_), Some(_), Some(_)) => Moment::Placed(parsed.to_datetime().ok()?),
        (Some(day), Some(clock), None) => Moment::Clock(day.and_time(clock)),
        (Some(day), None, None) => Moment::Day(day),
        (None, None, None) if parsed.quarter().is_none() => {
            let year = parsed.year()?;
            Moment::Part(parsed.month().map_or_else(|| format!("{year:04}"), |month| format!("{year:04}-{month:02}")))
        }
        _ => return None,
    };
    let year = day.map(|day| day.year()).or(parsed.year())?;
    FOUR_DIGITS.contains(&year).then(|| written(moment))
}

fn known_patterns() -> impl Iterator<Item = String> {
    DAYS.iter().flat_map(|day| CLOCKS.iter().map(move |clock| format!("{day}{clock}")))
}

pub(crate) fn date_in_list(text: &str) -> String {
    let mut parts = text.split_whitespace();
    let mut date = parts.next().unwrap_or_default().to_owned();
    if let Some(time) = parts.next().filter(|s| s.contains(':')) {
        date.push(' ');
        date.push_str(time);
        if let Some(half) = parts.next().filter(|s| s.eq_ignore_ascii_case("am") || s.eq_ignore_ascii_case("pm")) {
            date.push(' ');
            date.push_str(half);
        }
    }
    date
}

fn listed_moment(text: &str) -> Option<String> {
    let end = text.rsplit_once('/').filter(|(start, end)| iso(start).is_some() && iso(end).is_some())
        .or_else(|| text.split_once('-').filter(|(start, end)| start.len() == 4 && end.len() == 4 && day(start).is_some()));
    let text = end.map_or(text, |(_, end)| end);
    if let Some(at) = moment(text) {
        return Some(written(match at {
            Moment::Placed(at) => Moment::Clock(at.naive_utc()),
            local => local,
        }));
    }
    let count = text.parse::<f64>().ok()?;
    let unit = match count.abs() {
        1e8..1e10 => DateFrom::EpochS,
        1e11..1e13 => DateFrom::EpochMs,
        _ => return None,
    };
    since_1970(count, &unit, false).map(|s| s.trim_end_matches('Z').to_owned())
}

pub(crate) fn list_date(text: &str) -> [Option<String>; 2] {
    let date = date_in_list(text);
    if date.is_empty() {
        return [None, None];
    }
    let read = |day: &str| CLOCKS.iter().find_map(|clock| by_pattern(&date, &format!("{day}{clock}")));
    if let Some(one) = listed_moment(&date).or_else(|| read("%d-%b-%Y")).or_else(|| read("%Y/%m/%d")) {
        return [Some(one.clone()), Some(one)];
    }
    let Some(separator) = date.chars().find(|c| matches!(c, '/' | '-' | '.')) else { return [None, None] };
    [read(&format!("%d{separator}%m{separator}%Y")), read(&format!("%m{separator}%d{separator}%Y"))]
}

fn only_pattern(seen: &[&str]) -> Option<DateFrom> {
    let mut fitting = known_patterns().filter(|pattern| seen.iter().all(|text| by_pattern(text, pattern).is_some()));
    let first = fitting.next()?;
    fitting.next().is_none().then_some(DateFrom::Pattern(first))
}

pub fn guess(seen: &[serde_json::Value]) -> Option<DateFrom> {
    let all = |fits: &dyn Fn(&serde_json::Value) -> bool| !seen.is_empty() && seen.iter().all(fits);
    let within = |low: f64, high: f64| all(&|value| value.as_f64().is_some_and(|n| (low..high).contains(&n.abs())));
    if all(&|value| value.as_str().is_some_and(|text| iso(text).is_some())) {
        Some(DateFrom::Iso)
    } else if within(1e8, 1e10) {
        Some(DateFrom::EpochS)
    } else if within(1e11, 1e13) {
        Some(DateFrom::EpochMs)
    } else {
        only_pattern(&seen.iter().map(serde_json::Value::as_str).collect::<Option<Vec<_>>>().filter(|texts| !texts.is_empty())?)
    }
}

#[derive(Debug, PartialEq)]
pub enum Shown {
    OnlyThisWay,
    AnotherWayToo(String),
    NotThisWay,
}

pub fn shown_by(seen: &[serde_json::Value], date: &DateFrom) -> Shown {
    let DateFrom::Pattern(pattern) = date else {
        return if guess(seen).as_ref() == Some(date) { Shown::OnlyThisWay } else { Shown::NotThisWay };
    };
    let Some(texts) = seen.iter().map(serde_json::Value::as_str).collect::<Option<Vec<_>>>().filter(|texts| !texts.is_empty()) else { return Shown::NotThisWay };
    let read = |pattern: &str| texts.iter().map(|text| by_pattern(text, pattern)).collect::<Option<Vec<_>>>();
    let Some(ours) = read(pattern) else { return Shown::NotThisWay };
    known_patterns().find(|other| read(other).is_some_and(|theirs| theirs != ours)).map_or(Shown::OnlyThisWay, Shown::AnotherWayToo)
}

pub fn for_people(text: &str, language: &str) -> String {
    let dutch = language == "nl";
    let day = if dutch { "%d-%m-%Y" } else { "%Y-%m-%d" };
    match moment(text) {
        None | Some(Moment::Part(_)) => text.to_owned(),
        Some(Moment::Day(date)) => date.format(day).to_string(),
        Some(Moment::Clock(at)) => at.format(&format!("{day} %H:%M")).to_string(),
        Some(Moment::Placed(at)) if at.offset().local_minus_utc() == 0 => at.format(&format!("{day} %H:%M UTC")).to_string(),
        Some(Moment::Placed(at)) => at.format(&format!("{day} %H:%M %:z")).to_string(),
    }
}
