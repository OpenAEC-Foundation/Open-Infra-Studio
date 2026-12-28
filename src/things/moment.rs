use chrono::{DateTime, FixedOffset, NaiveDate, NaiveDateTime, NaiveTime, SecondsFormat};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum DateFrom {
    Iso,
    EpochS,
    EpochMs,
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
    if ["Z", "UTC", "GMT"].iter().any(|zero| text.eq_ignore_ascii_case(zero)) {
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

pub fn iso(text: &str) -> Option<String> {
    moment(text).map(written)
}

pub fn since_1970(count: f64, from: DateFrom) -> Option<String> {
    let milliseconds = if from == DateFrom::EpochS { count * 1000.0 } else { count };
    let at = DateTime::from_timestamp_millis(milliseconds.round() as i64)?;
    (1000..=9999).contains(&chrono::Datelike::year(&at)).then(|| written(Moment::Placed(at.fixed_offset())))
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
        None
    }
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
