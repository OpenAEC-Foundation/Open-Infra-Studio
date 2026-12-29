use crate::gis::http::Caller;
use serde_json::Value as Json;

use super::{resource, Listing, Portal};
use crate::sources::fetch::Answer;

pub struct Reader;

impl Portal for Reader {
    fn dataset(&self, _: &Caller, _: &str, answer: &Answer) -> Option<Listing> {
        download_list(answer.json)
    }
}

fn download_list(json: &Json) -> Option<Listing> {
    let items = json.as_array().or(json["downloads"].as_array())?;
    let entries: Vec<Json> = items.iter()
        .filter_map(|d| Some(resource(d["url"].as_str().filter(|u| u.starts_with("http"))?, d["format"].as_str().or(d["fileName"].as_str()).unwrap_or_default())))
        .collect();
    (!entries.is_empty()).then_some(Listing { entries, ..Listing::default() })
}
