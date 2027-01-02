use serde_json::{json, Value as Json};

use crate::gis::http::{self, Caller};
use crate::sources::fetch::Answer;
use crate::sources::forms::readable;
use crate::sources::{people, recognise, techniques};

macro_rules! portals {
    ($($name:ident),+) => {
        $(mod $name;)+
        const ALL: &[(&str, &dyn Portal)] = &[$((stringify!($name), &$name::Reader)),+];
    };
}

portals!(arcgis_directory, arcgis_hub, ckan, opendatasoft, piveau, socrata, csw, dcat, downloads);

mod xml;

pub trait Portal: Sync {
    fn search(&self, _caller: &Caller, _address: &str, _words: &[String]) -> Option<Listing> {
        None
    }
    fn dataset(&self, _caller: &Caller, _address: &str, _answer: &Answer) -> Option<Listing> {
        None
    }
    fn next(&self) -> &'static str {
        ">GIS_FORM_DRAFT ADDRESS=<url with a technique> DATASET=<page> LAYER=<layer> KIND=<kind> BY=<who fills it in> starts the form; >GIS_FORM_FIND ADDRESS=<url> names the layers of an address first"
    }
}

const SHOWN: usize = 20;
const ABOUT: usize = 240;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Listing {
    pub portal: &'static str,
    pub entries: Vec<Json>,
    pub matched: Option<u64>,
    pub about: Option<Json>,
}

pub fn search(caller: &Caller, address: &str, words: &[String]) -> Option<Listing> {
    ALL.iter().find_map(|(name, portal)| portal.search(caller, address, words).map(|found| Listing { portal: name, ..found }))
}

pub fn dataset(caller: &Caller, address: &str, answer: &Answer) -> Option<Listing> {
    let (name, found) = ALL.iter().find_map(|(name, portal)| portal.dataset(caller, address, answer).map(|found| (*name, found)))?;
    let mut entries: Vec<Json> = Vec::new();
    for entry in found.entries {
        if !entries.iter().any(|e| e["url"] == entry["url"]) {
            entries.push(entry);
        }
    }
    Some(Listing { portal: name, entries, ..found })
}

pub fn holding(caller: &Caller, address: &str) -> Option<Listing> {
    dataset(caller, address, &Answer { json: &Json::Null, text: "" })
}

pub fn next(name: &str) -> &'static str {
    ALL.iter().find(|(known, _)| *known == name).map_or("", |(_, portal)| portal.next())
}

fn about(title: Json, publisher: Json, terms: Vec<Json>, page: &str) -> Option<Json> {
    Some(json!({"title": title, "publisher": publisher, "terms": terms, "page": page}))
}

fn dataset_entry(title: &str, publisher: Option<String>, abstracted: &str, page: &str, resources: Vec<Json>) -> Json {
    json!({"title": title, "publisher": publisher, "about": short(abstracted), "page": page, "resources": resources})
}

fn origin(address: &str) -> Option<String> {
    let (scheme, rest) = address.split_once("://")?;
    let host = rest.split(['/', '?', '#']).next().filter(|h| !h.is_empty())?;
    Some(format!("{scheme}://{host}"))
}

fn short(text: &str) -> String {
    let text = people::without_contacts(&readable(text)).split_whitespace().collect::<Vec<_>>().join(" ");
    match text.char_indices().nth(ABOUT) {
        Some((at, _)) => format!("{}…", &text[..at]),
        None => text,
    }
}

fn readable_by(url: &str) -> Option<&'static str> {
    recognise::technique_of(url)
}

fn matches(words: &[String], said: &str) -> bool {
    let said = said.to_lowercase();
    words.iter().all(|w| said.contains(w.as_str()))
}

fn asked(words: &[String], name: &str) -> String {
    if words.is_empty() { String::new() } else { format!("&{name}={}", http::encode(&words.join(" "))) }
}

fn segment_after<'a>(address: &'a str, marker: &str) -> Option<&'a str> {
    let path = address.split(['?', '#']).next()?;
    let at = path.find(marker)? + marker.len();
    path[at..].split('/').next().filter(|s| !s.is_empty())
}

fn resource(url: &str, format: &str) -> Json {
    json!({"format": format, "url": url, "technique": readable_by(url).or_else(|| techniques::reading(format))})
}

pub(crate) fn said(text: Option<&str>) -> Option<String> {
    let once = readable(text?);
    let shown = if once.contains("</") { readable(&once) } else { once };
    Some(shown.split_whitespace().collect::<Vec<_>>().join(" ")).filter(|t| !t.is_empty())
}

fn terms<'a>(read_at: &str, said_of: impl IntoIterator<Item = (&'a str, Option<String>)>) -> Vec<Json> {
    said_of.into_iter().filter_map(|(of, says)| Some(json!({"of": of, "at": format!("page {read_at}"), "says": says?}))).collect()
}
