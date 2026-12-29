use std::collections::BTreeMap;

use super::file;
use crate::gis::{http, web};
use crate::lang::tr;
use crate::sources::fetch::{meets, Fault, Server};
use crate::sources::form::{folder_and_file, NEWEST};

const SHOWN: usize = 5;
const TAKEN: &str = "taken.json";

enum Piece<'t> {
    Text(&'t str),
    Any,
    Newest,
}

fn pieces(name: &str) -> Vec<Piece<'_>> {
    let mut out = Vec::new();
    for (i, text) in name.split(NEWEST).enumerate() {
        if i > 0 {
            out.push(Piece::Newest);
        }
        for (i, text) in text.split('*').enumerate() {
            if i > 0 {
                out.push(Piece::Any);
            }
            if !text.is_empty() {
                out.push(Piece::Text(text));
            }
        }
    }
    out
}

fn is_version(text: &str) -> bool {
    text.split(['-', '_', '.', 'T']).all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
}

#[derive(Default)]
struct Reading<'n> {
    any: Vec<&'n str>,
    version: &'n str,
}

fn read<'n>(pieces: &[Piece], name: &'n str) -> Option<Reading<'n>> {
    let ends = || (1..=name.len()).filter(|end| name.is_char_boundary(*end));
    match pieces {
        [] => name.is_empty().then(Reading::default),
        [Piece::Text(text), rest @ ..] => read(rest, name.strip_prefix(text)?),
        [Piece::Any, rest @ ..] => ends().find_map(|end| {
            let mut found = read(rest, &name[end..])?;
            found.any.insert(0, &name[..end]);
            Some(found)
        }),
        [Piece::Newest, rest @ ..] => ends().rev().filter(|end| is_version(&name[..*end])).find_map(|end| Some(Reading { version: &name[..end], ..read(rest, &name[end..])? })),
    }
}

fn is_date(year: u64, month: u64, day: u64) -> bool {
    (1900..2100).contains(&year) && (1..=12).contains(&month) && (1..=31).contains(&day)
}

fn age(version: &str) -> Vec<u64> {
    let parts: Vec<&str> = version.split(['-', '_', '.', 'T']).collect();
    let numbers: Vec<u64> = parts.iter().filter_map(|part| part.parse().ok()).collect();
    if let [day, month, year, ref rest @ ..] = numbers[..] {
        if is_date(year, month, day) {
            return [&[year, month, day][..], rest].concat();
        }
    }
    let Some((first, number)) = parts.first().zip(numbers.first().copied()) else { return numbers };
    let day_first = [number % 10_000, number / 10_000 % 100, number / 1_000_000];
    let split = match first.len() {
        8 if is_date(number / 10_000, number / 100 % 100, number % 100) => vec![number / 10_000, number / 100 % 100, number % 100],
        8 if is_date(day_first[0], day_first[1], day_first[2]) => day_first.to_vec(),
        6 if is_date(number / 100, number % 100, 1) => vec![number / 100, number % 100],
        _ => vec![number],
    };
    [&split[..], &numbers[1..]].concat()
}

struct Sheet {
    called: String,
    url: String,
    rank: (bool, Vec<u64>),
}

fn without_scheme(url: &str) -> &str {
    url.split_once("://").map_or(url, |(_, rest)| rest)
}

fn newest(pattern: &str, index: &str, listed: &str) -> Result<Vec<Sheet>, Vec<String>> {
    let (folder, name) = folder_and_file(pattern);
    let asked_with = &pattern[(folder.len() + 1 + name.len()).min(pattern.len())..];
    let own_folder = http::joined(folder, "").unwrap_or_else(|| folder.to_owned());
    let elsewhere = |link: &str| http::joined(index, link).map(|to| folder_and_file(&to).0.to_owned()).filter(|to| link.contains('/') && without_scheme(to) != without_scheme(&own_folder));
    let pieces = pieces(name);
    let ending = file::suffix(name);
    let mut found: BTreeMap<String, Sheet> = BTreeMap::new();
    let mut beside: Vec<String> = Vec::new();
    for named in listed.split(|c: char| c.is_whitespace() || "\"'<>=,;&?#\\()".contains(c)) {
        let link = named;
        let begins = link.as_ptr() as usize - listed.as_ptr() as usize;
        let is_part_of_a_query = listed[..begins].ends_with(['?', '&', '=', ';']);
        let named = link.rsplit('/').next().unwrap_or(link);
        if named.is_empty() {
            continue;
        }
        let Some(reading) = read(&pieces, named) else {
            if ending.is_some() && file::suffix(named) == ending && !beside.iter().any(|b| b == named) {
                beside.push(named.to_owned());
            }
            continue;
        };
        let called = reading.any.join("/");
        let other = elsewhere(link);
        let from = other.as_deref().filter(|_| !is_part_of_a_query).unwrap_or(folder);
        let sheet = Sheet { called: called.clone(), url: format!("{from}/{named}{asked_with}"), rank: (other.is_none(), age(reading.version)) };
        match found.get(&called) {
            Some(known) if known.rank >= sheet.rank => {}
            _ => drop(found.insert(called, sheet)),
        }
    }
    if found.is_empty() { Err(beside) } else { Ok(found.into_values().collect()) }
}

pub struct Here {
    pub urls: Vec<String>,
    pub absent: Vec<String>,
}

fn index(server: &Server) -> String {
    let form = server.form;
    form.tiles.as_ref().and_then(|tiles| tiles.index.clone()).unwrap_or_else(|| folder(&form.url))
}

pub fn folder(pattern: &str) -> String {
    format!("{}/", folder_and_file(pattern).0)
}

pub fn forget(server: &Server) {
    server.forget(&index(server));
}

fn keep_only(pattern: &str, sheets: &[Sheet]) {
    let folder = file::folder_for(pattern);
    let kept = folder.join(TAKEN);
    let earlier: BTreeMap<String, String> = std::fs::read(&kept).ok().and_then(|bytes| serde_json::from_slice(&bytes).ok()).unwrap_or_default();
    let now: BTreeMap<&str, &str> = sheets.iter().map(|sheet| (sheet.called.as_str(), sheet.url.as_str())).collect();
    for (_, old) in earlier.iter().filter(|(called, old)| now.get(called.as_str()).is_some_and(|url| url != old)) {
        let _ = std::fs::remove_dir_all(file::folder_for(old));
    }
    if let Ok(text) = serde_json::to_vec(&now) {
        let _ = std::fs::create_dir_all(&folder).and_then(|()| std::fs::write(kept, text));
    }
}

pub fn here(server: &Server, area: Option<[f64; 4]>) -> Result<Here, Fault> {
    let (form, index) = (server.form, index(server));
    let fetched = server.get(&index)?;
    let listed = http::decode_text(fetched.body);
    let listed = if web::is_page(&listed) {
        web::anchors(&listed, &fetched.url).into_iter().map(|link| link.href).collect::<Vec<_>>().join("\n")
    } else {
        listed
    };
    let sheets = newest(&form.url, &index, &listed).map_err(|beside| {
        let wanted = file::file_name(&form.url);
        let more = beside.len().saturating_sub(SHOWN);
        let shown = beside.iter().take(SHOWN).cloned().collect::<Vec<_>>().join(", ");
        Fault::Failed(match (beside.is_empty(), more) {
            (true, _) => format!("{index} · {wanted} · {}", tr("deze lijst noemt geen bestand met zo een naam", "this list names no file with such a name")),
            (false, 0) => format!("{index} · {wanted} · {} {shown}", tr("deze lijst noemt geen bestand met zo een naam, wel", "this list names no file with such a name, but does name")),
            (false, more) => format!("{index} · {wanted} · {} {shown} (+{more})", tr("deze lijst noemt geen bestand met zo een naam, wel", "this list names no file with such a name, but does name")),
        })
    })?;
    if form.url.contains(NEWEST) {
        keep_only(&form.url, &sheets);
    }
    let no_areas = BTreeMap::new();
    let areas = form.tiles.as_ref().map_or(&no_areas, |tiles| &tiles.areas);
    let touches = |called: &str| area.zip(areas.get(called)).is_none_or(|(area, lies)| meets(area, *lies));
    let absent = areas.keys().filter(|called| touches(called) && !sheets.iter().any(|sheet| sheet.called == **called)).cloned().collect();
    Ok(Here { urls: sheets.into_iter().filter(|sheet| touches(&sheet.called)).map(|sheet| sheet.url).collect(), absent })
}
