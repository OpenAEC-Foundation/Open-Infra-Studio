use serde_json::{json, Value as Json};

use super::{about, dataset_entry, origin, said, terms, Listing, Portal, SHOWN};
use crate::gis::http::{self, Caller};
use crate::sources::fetch::Answer;
use crate::sources::recognise;

pub struct Reader;

const PLACED: &[&str] = &["point", "multipoint", "line", "multiline", "polygon", "multipolygon", "location"];

impl Portal for Reader {
    fn search(&self, caller: &Caller, address: &str, words: &[String]) -> Option<Listing> {
        let origin = origin(address)?;
        let host = origin.split("://").nth(1)?;
        let asked = [("domains", host.to_owned()), ("only", "dataset".into()), ("limit", SHOWN.to_string()), ("q", words.join(" "))];
        let json = caller.get_json(&http::with_params(&format!("{origin}/api/catalog/v1"), &asked)).ok()?;
        let entries = json["results"].as_array()?.iter().filter_map(|found| {
            let dataset = &found["resource"];
            let page = format!("{origin}/d/{}", dataset["id"].as_str()?);
            let placed = dataset["columns_datatype"].as_array().into_iter().flatten().filter_map(Json::as_str).any(|t| PLACED.contains(&t.to_ascii_lowercase().as_str()));
            let technique = if placed { recognise::technique_of(&page) } else { None };
            Some(dataset_entry(dataset["name"].as_str().unwrap_or_default(), said(dataset["attribution"].as_str()), dataset["description"].as_str().unwrap_or_default(), &page, vec![json!({"format": "Socrata", "url": page, "technique": technique})]))
        }).collect();
        Some(Listing { matched: json["resultSetSize"].as_u64(), entries, ..Listing::default() })
    }

    fn dataset(&self, caller: &Caller, address: &str, answer: &Answer) -> Option<Listing> {
        let described = |json: &Json| json["viewType"].is_string() && json["id"].is_string();
        let origin = origin(address)?;
        let json = if described(answer.json) {
            answer.json.clone()
        } else {
            let id = address.split(['?', '#']).next()?.rsplit('/').find(|step| step.len() == 9 && step.as_bytes()[4] == b'-')?;
            caller.get_json(&format!("{origin}/api/views/{id}.json")).ok().filter(described)?
        };
        let page = format!("{origin}/d/{}", json["id"].as_str()?);
        let licence = [("license", said(json["license"]["name"].as_str())), ("license_url", said(json["license"]["termsLink"].as_str()))];
        let offers = vec![json!({"format": "Socrata", "url": page, "technique": recognise::technique_of(&page)})];
        Some(Listing { entries: offers, about: about(json["name"].clone(), json["attribution"].clone(), terms(&page, licence), &page), ..Listing::default() })
    }
}
