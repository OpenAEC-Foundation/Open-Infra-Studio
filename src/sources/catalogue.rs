use std::cmp::Reverse;

use serde_json::Value as Json;

use crate::gis::http::{self, Caller};
use crate::sources::answers::Shape;
use crate::sources::fetch::may_be_cut_off;
use crate::sources::find::{extent_in, text};
use crate::sources::form::{Filter, Op, Step};
use crate::sources::meaning;
use crate::sources::recognise::decoded;
use crate::sources::techniques::area_in_address::{self, at, names_an_area};
use crate::sources::techniques::file;

const SAMPLED: usize = 10;
const FILE_CHOICES: usize = 21;
const ITEMS_SAMPLED: usize = 3;
const DEEPEST: usize = 4;
const ASKED_AT_ONCE: &str = "100";
const LONGEST_WORD: usize = 80;
const DOCUMENTS: [&str; 10] = ["xml", "html", "htm", "pdf", "json", "txt", "png", "jpg", "jpeg", "gif"];
const DATES: [&str; 12] = ["datetime", "end_datetime", "publicationdate", "publication_date", "date", "acquisition_date", "year", "published", "modified", "lastupdated", "updated", "created"];
const SIDES: [&[&str]; 4] = [
    &["west", "minx", "xmin", "minlon", "lonmin", "westbound", "westboundlongitude", "left"],
    &["south", "miny", "ymin", "minlat", "latmin", "southbound", "southboundlatitude", "bottom"],
    &["east", "maxx", "xmax", "maxlon", "lonmax", "eastbound", "eastboundlongitude", "right"],
    &["north", "maxy", "ymax", "maxlat", "latmax", "northbound", "northboundlatitude", "top"],
];
const OUTLINES: [&str; 6] = ["bbox", "geometry", "extent", "bounds", "boundingBox", "footprint"];

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Catalogue {
    pub url: String,
    pub technique: &'static str,
    pub find: Vec<Step>,
    pub lies: Option<[f64; 4]>,
    pub other_files: Vec<String>,
    pub other_rows: Vec<String>,
    pub is_a_layer: bool,
    pub may_hold_more: Option<usize>,
    pub title: Option<String>,
    pub covers: Option<[f64; 4]>,
    pub said: String,
}

impl Catalogue {
    fn of_the_collection(self, json: &Json) -> Catalogue {
        let sides = &json["extent"]["spatial"]["bbox"][0];
        let said = ["description", "license"].iter().filter_map(|key| json[*key].as_str()).collect::<Vec<_>>().join("\n");
        Catalogue { title: json["title"].as_str().map(str::to_owned), covers: extent_in(sides, "."), said, ..self }
    }

    pub fn says_where_files_lie(&self) -> bool {
        self.find.iter().any(|step| step.extent.is_some() || step.ask.as_deref().is_some_and(names_an_area))
    }
}

struct Link {
    path: String,
    technique: &'static str,
    is_the_data: bool,
    is_named_after_the_file: bool,
}

impl Link {
    fn leads_somewhere(&self, row: &Json) -> bool {
        let beside = self.path.rsplit_once('.').map_or(".", |(before, _)| before);
        text(row, &self.path).is_some_and(|url| technique_of(&url, at(row, beside).unwrap_or(&Json::Null)) == Some(self.technique))
    }
}

fn technique_of(url: &str, beside: &Json) -> Option<&'static str> {
    let name = decoded(url.split(['?', '#']).next().unwrap_or(url)).to_ascii_lowercase();
    let media = ["type", "format", "mediaType", "mimetype", "mimeType"].iter().filter_map(|key| beside[*key].as_str()).collect::<Vec<_>>().join(" ").to_ascii_lowercase();
    let says = |words: &[&str]| media.split(|c: char| !c.is_ascii_alphanumeric()).any(|word| words.contains(&word));
    match file::reader_of(&name) {
        _ if name.rsplit_once('.').is_some_and(|(_, ending)| DOCUMENTS.contains(&ending)) => None,
        _ if says(&["las", "laz", "laszip", "copc"]) => Some("points"),
        _ if says(&["tiff", "geotiff"]) => Some("cog"),
        None if says(&["gpkg", "geopackage", "shapefile", "shp"]) => Some("file"),
        named => named,
    }
}

fn is_an_address(key: &str, text: &str) -> bool {
    text.contains("://") || ["href", "url", "link", "file", "filename", "key", "path", "line"].iter().any(|word| key.to_ascii_lowercase().ends_with(word))
}

fn beneath(path: &str, name: &str) -> String {
    if path.is_empty() { name.to_owned() } else { format!("{path}.{name}") }
}

fn words_of(item: &Json) -> Vec<(&String, String)> {
    let is_plain = |word: &str| word.len() <= LONGEST_WORD && !word.contains(['[', ']', '=']) && !word.contains("://");
    let mut words: Vec<(&String, String)> = item.as_object().into_iter().flatten().filter(|(key, _)| !key.contains(['[', ']', '='])).filter_map(|(key, value)| Some((key, meaning::text(value).filter(|word| is_plain(word))?))).collect();
    words.sort_by_key(|(key, _)| key.as_str() != "type");
    words
}

fn selectors(items: &[&Json], one: &Json) -> Vec<String> {
    if items.len() == 1 {
        return vec!["[]".to_owned()];
    }
    let words = words_of(one);
    let is = |item: &Json, (key, word): &(&String, String)| item.get(key.as_str()).and_then(meaning::text).as_ref() == Some(word);
    let written = |(key, word): &(&String, String)| format!("[{key}={word}]");
    let first = words.first().filter(|(key, _)| key.as_str() == "type");
    let alone = words.iter().map(|word| vec![word]);
    let together = first.into_iter().flat_map(|first| words[1..].iter().map(move |word| vec![first, word]));
    let mut found: Vec<String> = alone.chain(together).filter(|chosen| items.iter().filter(|item| chosen.iter().all(|word| is(item, word))).count() == 1)
        .map(|chosen| chosen.into_iter().map(written).collect()).collect();
    found.extend(first.map(written));
    found
}

fn links_in(value: &Json, path: &str, deepest: usize, found: &mut Vec<Link>) {
    let Some(fields) = value.as_object() else { return };
    let is_the_data = value["roles"].as_array().is_none_or(|roles| roles.iter().any(|role| role == "data"));
    if let Some(words) = value["words"].as_array().filter(|_| value["line"].is_string()) {
        for (n, word) in words.iter().enumerate() {
            if let Some(technique) = word.as_str().and_then(|word| technique_of(word, &Json::Null)) {
                found.push(Link { path: format!("words.{n}"), technique, is_the_data, is_named_after_the_file: false });
            }
        }
    }
    for (key, field) in fields.iter().filter(|(key, _)| !key.contains(['[', ']', '='])) {
        let here = beneath(path, key);
        let items: Vec<&Json> = match field {
            Json::String(text) => {
                if key == "line" && value["words"].is_array() && text.split_whitespace().count() > 1 {
                    continue;
                }
                if let Some(technique) = technique_of(text, value).filter(|_| is_an_address(key, text)) {
                    found.push(Link { is_named_after_the_file: path.rsplit_once('/').map_or(path, |(_, last)| last).to_ascii_lowercase().split('.').skip(1).any(|part| file::reader_of(&format!("_.{part}")).is_some()), path: here, technique, is_the_data });
                }
                continue;
            }
            _ if deepest == 0 => continue,
            Json::Array(items) => items.iter().collect(),
            Json::Object(named) => {
                named.iter().filter(|(_, item)| item.is_object()).for_each(|(name, item)| links_in(item, &beneath(&here, name), deepest - 1, found));
                links_in(&Json::Object(named.iter().filter(|(_, field)| !field.is_object()).map(|(name, field)| (name.clone(), field.clone())).collect()), &here, deepest - 1, found);
                named.values().collect()
            }
            _ => continue,
        };
        for item in items.iter().filter(|item| item.is_object()) {
            for selector in selectors(&items, item) {
                links_in(item, &format!("{here}{selector}"), deepest - 1, found);
            }
        }
    }
}

fn chosen(rows: &[&Json]) -> Option<(Link, Vec<String>)> {
    let first = rows.iter().find_map(|row| {
        let mut links = Vec::new();
        links_in(row, "", DEEPEST, &mut links);
        (!links.is_empty()).then_some((*row, links))
    });
    let (row, links) = first?;
    let fits = |link: &Link| rows.iter().filter(|row| link.leads_somewhere(row)).count();
    let mut ranked: Vec<(usize, Link)> = links.into_iter().map(|link| (fits(&link), link)).collect();
    ranked.sort_by_key(|(fits, link)| {
        let address = text(row, &link.path).is_some_and(|url| url.contains("://")) || link.path.ends_with("href");
        (!link.is_the_data, link.is_named_after_the_file, Reverse(*fits), !address)
    });
    let mut seen = Vec::new();
    ranked.retain(|(_, link)| {
        let url = text(row, &link.path);
        let is_new = !seen.contains(&url);
        if is_new {
            seen.push(url);
        }
        is_new
    });
    let mut each = ranked.into_iter().map(|(_, link)| link);
    let best = each.next()?;
    Some((best, each.map(|link| link.path).take(20).collect()))
}

fn sides_in(row: &Json, path: &str, deepest: usize) -> Option<String> {
    let fields = if path.is_empty() { row.as_object()? } else { at(row, path)?.as_object()? };
    let plain = |name: &str| name.to_ascii_lowercase().replace(['_', '-', ' '], "");
    let sides: Option<Vec<String>> = SIDES.iter().map(|names| fields.keys().find(|key| names.contains(&plain(key).as_str())).map(|key| beneath(path, key))).collect();
    sides.map(|sides| sides.join(",")).filter(|sides| extent_in(row, sides).is_some())
        .or_else(|| fields.iter().filter(|(_, field)| deepest > 0 && field.is_object()).find_map(|(name, _)| sides_in(row, &beneath(path, name), deepest - 1)))
}

fn extent_of(row: &Json) -> Option<String> {
    let outline = OUTLINES.iter().flat_map(|name| [(*name).to_owned(), format!("properties.{name}")]).find(|path| extent_in(row, path).is_some());
    outline.or_else(|| sides_in(row, "", 2))
}

fn newest_of(row: &Json) -> Option<String> {
    let is_a_date = |path: &String| text(row, path).is_some_and(|said| crate::things::moment::list_date(&said).iter().any(Option::is_some));
    let named = |of: &Json, path: &str| DATES.iter().find_map(|date| of.as_object()?.keys().find(|key| key.eq_ignore_ascii_case(date)).map(|key| beneath(path, key)).filter(is_a_date));
    named(&row["properties"], "properties").or_else(|| named(row, ""))
}

fn lists_in<'j>(json: &'j Json, path: &str, deepest: usize, found: &mut Vec<(String, &'j Vec<Json>)>) {
    match json {
        Json::Array(rows) if rows.iter().any(Json::is_object) => found.push((path.to_owned(), rows)),
        Json::Object(fields) if deepest > 0 => fields.iter().filter(|(name, _)| name.as_str() != "links").for_each(|(name, field)| lists_in(field, &beneath(path, name), deepest - 1, found)),
        _ => {}
    }
}

fn is_stac(json: &Json) -> bool {
    json["stac_version"].is_string() || json["features"][0]["assets"].is_object()
}

fn links_to<'j>(json: &'j Json, rel: &'j str, address: &'j str) -> impl Iterator<Item = String> + 'j {
    json["links"].as_array().into_iter().flatten().filter(move |link| link["rel"] == rel).filter_map(move |link| http::joined(address, link["href"].as_str()?))
}

fn asking_per_area(address: &str) -> String {
    let (path, query) = address.split_once('?').unwrap_or((address, ""));
    let is_set_here = |pair: &str| ["limit", "bbox"].iter().any(|name| pair.split('=').next().is_some_and(|key| key.eq_ignore_ascii_case(name)));
    let kept = query.split('&').filter(|pair| !pair.is_empty() && !is_set_here(pair)).map(|pair| format!("{pair}&")).collect::<String>();
    format!("{path}?{kept}limit={ASKED_AT_ONCE}&bbox={{west}},{{south}},{{east}},{{north}}")
}

pub(super) fn edition_of(name: &str, common: usize) -> Option<(&str, &str, String)> {
    let (stem, _) = name.rsplit_once('.')?;
    let separator = |c: char| matches!(c, '_' | '-' | '.' | ' ');
    for (start, _) in stem.char_indices().filter(|(at, _)| *at == 0 || stem[..*at].ends_with(separator)) {
        for end in ((start + 2).max(common)..=(start + 10).min(stem.len())).rev() {
            let Some(word) = stem.get(start..end) else { continue };
            if end < stem.len() && !stem[end..].starts_with(separator) { continue }
            for prefix in ["v", "V", "edition", "version"] {
                if let Some(version) = word.strip_prefix(prefix).and_then(|n| n.parse::<u32>().ok()) {
                    return Some((&name[..start + prefix.len()], &name[end..], format!("{version:010}")));
                }
            }
            if word.get(..4).and_then(|year| year.parse::<u16>().ok()).is_some_and(|year| (1900..=2100).contains(&year)) {
                if let Some(date) = crate::things::moment::iso(word) {
                    return Some((&name[..start], &name[end..], date));
                }
            }
        }
    }
    None
}

fn by_edition<'a>(rows: &'a [Json], link: &Link) -> Option<Vec<&'a Json>> {
    let files = rows.iter().filter(|row| link.leads_somewhere(row));
    let name = files.clone().next()?["name"].as_str()?;
    let shared = |other: &str| name.bytes().zip(other.bytes()).take_while(|(a, b)| a == b).count();
    let common = files.clone().filter_map(|row| row["name"].as_str()).map(shared).min()?;
    let (before, after, _) = edition_of(name, common)?;
    let mut one_product = true;
    let mut ranked = Vec::new();
    for row in files {
        let (prefix, suffix, edition) = edition_of(row["name"].as_str()?, common)?;
        one_product &= (prefix, suffix) == (before, after);
        ranked.push((edition, row));
    }
    let keep_first = usize::from(!one_product);
    ranked[keep_first..].sort_by(|a, b| b.0.cmp(&a.0));
    Some(ranked.into_iter().take(FILE_CHOICES).map(|(_, row)| row).collect())
}

fn in_rows(address: &str, ask: Option<String>, rows: &[Json], path: Option<String>, json: &Json) -> Option<Catalogue> {
    let sampled: Vec<&Json> = rows.iter().filter(|row| {
        row["after"].is_null() || row["href"].as_str().is_none_or(|url| technique_of(url, row).is_some())
    }).take(SAMPLED).collect();
    let (link, other_files) = chosen(&sampled)?;
    let holding = rows.iter().find(|row| link.leads_somewhere(row))?;
    let extent = extent_of(holding);
    let lies = extent.as_ref().and_then(|path| extent_in(holding, path)).filter(|b| b.iter().all(|side| side.abs() <= 360.0));
    let next = area_in_address::next_in(json).or_else(|| is_stac(json).then(|| "links[rel=next].href".to_owned()));
    let may_hold_more = (next.is_none() && (area_in_address::holds_more(json, rows.len()) || may_be_cut_off(rows.len() as u64, u64::MAX))).then_some(rows.len());
    let folder = link.technique == "cog" && holding["after"].is_string();
    let is_chosen_by_name = extent.is_none() && ask.is_none() && (rows.len() > 1 || folder);
    let (only, other_rows) = if is_chosen_by_name {
        let ordered = if folder { by_edition(rows, &link) } else { None };
        let choices = ordered.unwrap_or_else(|| rows.iter().filter(|row| link.leads_somewhere(row)).take(FILE_CHOICES).collect());
        let (selected, others) = choices.split_first()?;
        let only = match named_alone(rows, selected) {
            Some(filter) => vec![filter],
            None if selected["line"].is_string() || selected["Key"].is_string() => Vec::new(),
            None => return None,
        };
        let alternatives = if only.is_empty() { Vec::new() } else {
            others.iter().filter_map(|row| serde_json::to_string(&named_alone(rows, row)?).ok()).collect()
        };
        (only, alternatives)
    } else { (Vec::new(), Vec::new()) };
    let newest = if is_chosen_by_name { None } else { sampled.iter().filter(|row| link.leads_somewhere(row)).find_map(|row| newest_of(row)) };
    let crs = if path.as_deref() == Some("features") && extent.is_some() && !json["crs"].is_null() {
        crate::gis::files::geojson_system(&json["crs"]).ok()?
    } else { None };
    let step = Step { ask, rows: path, only, newest, link: link.path, extent, next, crs, ..Step::default() };
    Some(Catalogue { url: address.to_owned(), technique: link.technique, find: vec![step], lies, other_files, other_rows, may_hold_more: may_hold_more.filter(|_| !is_chosen_by_name), ..Catalogue::default() })
}

pub fn of_a_layer(address: &str, technique: &str, layer: &str, rows: &[&Json]) -> Option<Catalogue> {
    let (link, other_files) = chosen(rows)?;
    let holding = rows.iter().find(|row| link.leads_somewhere(row))?;
    let is_a_day = |path: &String| text(holding, path).is_some_and(|said| said.get(..10).is_some_and(|day| chrono::NaiveDate::parse_from_str(day, "%Y-%m-%d").is_ok()));
    let newest = newest_of(holding).or_else(|| holding.as_object()?.keys().find(|key| is_a_day(key)).cloned());
    let other_rows = words_of(holding).into_iter().map(|(key, word)| format!("{key} = {word}")).take(20).collect();
    let step = Step { technique: Some(technique.to_owned()), layers: vec![layer.to_owned()], newest, link: link.path, ..Step::default() };
    Some(Catalogue { url: address.to_owned(), technique: link.technique, find: vec![step], other_files, other_rows, is_a_layer: true, ..Catalogue::default() })
}

fn named_alone(rows: &[Json], one: &Json) -> Option<Filter> {
    let rank = |key: &str| ["name", "title", "id"].iter().position(|name| key.eq_ignore_ascii_case(name)).unwrap_or(3);
    if one["after"].is_string() && one["name"].is_string() {
        let field = ["name", "href"].into_iter().find(|&key| one[key].is_string() && rows.iter().filter(|row| row[key] == one[key]).count() == 1)?;
        return Some(Filter { field: field.into(), op: Op::Equal, value: Some(one[field].clone()) });
    }
    let mut words = words_of(one);
    words.sort_by_key(|(key, _)| rank(key));
    let (field, word) = words.into_iter().find(|(key, word)| rows.iter().filter(|row| row.get(key.as_str()).and_then(meaning::text).as_ref() == Some(word)).count() == 1)?;
    Some(Filter { field: field.clone(), op: Op::Equal, value: Some(word.into()) })
}

fn in_answer(address: &str, json: &Json) -> Option<Catalogue> {
    let opened = area_in_address::with_only_the_area_open(address);
    let ask = opened.or_else(|| is_stac(json).then(|| asking_per_area(address)));
    let mut lists = Vec::new();
    lists_in(json, "", DEEPEST - 1, &mut lists);
    let in_a_list = lists.into_iter().find_map(|(path, rows)| in_rows(address, ask.clone(), rows, Some(path).filter(|path| !path.is_empty()), json));
    in_a_list.or_else(|| in_rows(address, ask.clone(), std::slice::from_ref(json), None, json))
}

pub fn linked_index(caller: &Caller, address: &str, xml: &str) -> Option<Catalogue> {
    let feed = Shape::Xml.rows(xml, address).ok()?;
    let link = at(&feed, "link[rel=index].href").or_else(|| at(&feed, "entry.link[rel=index].href"))?;
    let index = http::joined(address, link.as_str()?)?;
    let fetched = caller.get_start(&index, &[("Accept", "application/geo+json, application/json")], 8 << 20).ok()?;
    let json: Json = serde_json::from_slice(&fetched.body).ok()?;
    in_answer(&index, &json).filter(Catalogue::says_where_files_lie)
}

pub fn index(address: &str, shape: Shape, json: &Json) -> Option<Catalogue> {
    let mut found = match shape {
        Shape::Xml => ["entry", "Contents", "item", "Blobs.Blob"].iter().find_map(|name| {
            let one = at(json, name)?;
            let rows = one.as_array().map_or_else(|| std::slice::from_ref(one), Vec::as_slice);
            in_rows(address, None, rows, Some(name.to_string()), json)
        }),
        _ => None,
    }.or_else(|| in_answer(address, json));
    if let Some(step) = found.as_mut().and_then(|catalogue| catalogue.find.first_mut()) {
        step.shape = Some(shape);
        if shape == Shape::Xml {
            if at(json, "link[rel=next].href").is_some() {
                step.next = Some("link[rel=next].href".to_owned());
            }
            if step.link == "link.href" && at(json, "entry.link[rel=enclosure].href").is_some() {
                step.link = "link[rel=enclosure].href".into();
            }
        }
    }
    found
}

fn each_item(address: &str, items: &[Json]) -> Option<Catalogue> {
    let found = in_rows(address, None, items, None, &Json::Null)?;
    let items = Step { rows: Some("links".into()), only: vec![Filter { field: "rel".into(), op: Op::Equal, value: Some("item".into()) }], link: "href".into(), ..Step::default() };
    let [file] = <[Step; 1]>::try_from(found.find).ok()?;
    Some(Catalogue { find: vec![items, Step { next: None, ..file }], may_hold_more: None, ..found })
}

pub fn read(caller: &Caller, address: &str, json: &Json) -> Option<Catalogue> {
    let asked = |url: &str| caller.get(url, &[("Accept", "application/geo+json, application/json;q=0.9")]).ok().and_then(|fetched| serde_json::from_slice::<Json>(&fetched.body).ok());
    if is_stac(json) && json["features"].is_null() && json["type"] != "Feature" {
        if let Some(items) = links_to(json, "items", address).next() {
            let few = http::with_params(&items, &[("limit", SAMPLED.to_string())]);
            return in_answer(&items, &asked(&few)?).map(|found| Catalogue { url: address.to_owned(), may_hold_more: None, ..found }.of_the_collection(json));
        }
        let items: Vec<Json> = links_to(json, "item", address).take(ITEMS_SAMPLED).filter_map(|item| asked(&item)).collect();
        return each_item(address, &items).map(|found| found.of_the_collection(json));
    }
    in_answer(address, json)
}
