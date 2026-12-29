use serde_json::{json, Value as Json};

use super::{matches, readable_by, Listing, Portal};
use crate::gis::http::Caller;

pub struct Reader;

impl Portal for Reader {
    fn search(&self, caller: &Caller, address: &str, words: &[String]) -> Option<Listing> {
        let base = address.split(['?', '#']).next().unwrap_or(address).trim_end_matches('/');
        let lower = base.to_ascii_lowercase();
        let root_end = lower.find("/rest/services").map(|i| i + "/rest/services".len())?;
        let root = &base[..root_end];
        let json = caller.get_json(&format!("{base}?f=json")).ok()?;
        let mut entries: Vec<Json> = Vec::new();
        for folder in json["folders"].as_array().into_iter().flatten().filter_map(Json::as_str) {
            entries.push(json!({"folder": folder, "url": format!("{root}/{folder}")}));
        }
        for service in json["services"].as_array().into_iter().flatten() {
            let (Some(name), Some(kind)) = (service["name"].as_str(), service["type"].as_str()) else { continue };
            let url = format!("{root}/{name}/{kind}");
            entries.push(json!({"service": name, "type": kind, "url": url, "technique": readable_by(&url)}));
        }
        let fitting: Vec<Json> = entries.iter().filter(|e| matches(words, &format!("{} {}", e["folder"].as_str().unwrap_or_default(), e["service"].as_str().unwrap_or_default()))).cloned().collect();
        let matched = fitting.len() as u64;
        let entries = if fitting.is_empty() { entries } else { fitting };
        Some(Listing { matched: Some(matched), entries, ..Listing::default() })
    }

    fn next(&self) -> &'static str {
        ">GIS_FORM_FIND ADDRESS=<url of a folder or service> SEARCH=<words> searches its layers; services are often named by theme, so when no name holds your words all of them are listed"
    }
}
