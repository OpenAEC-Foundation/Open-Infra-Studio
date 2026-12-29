use serde_json::{json, Value as Json};

use super::{about, dataset_entry, origin, resource, said, segment_after, terms, Listing, Portal, SHOWN};
use crate::gis::http::{self, Caller};
use crate::sources::fetch::Answer;

pub struct Reader;

impl Portal for Reader {
    fn search(&self, caller: &Caller, address: &str, words: &[String]) -> Option<Listing> {
        let origin = origin(address)?;
        let asked = [("q", words.join(" AND ")), ("limit", SHOWN.to_string()), ("filter", "dataset".into())];
        let json = caller.get_json(&http::with_params(&format!("{origin}/api/hub/search/search"), &asked)).ok()?;
        let entries = json["result"]["results"].as_array()?.iter().filter_map(|d| {
            let page = format!("{origin}/api/hub/search/datasets/{}", d["id"].as_str()?);
            Some(dataset_entry(&spoken(&d["title"]).unwrap_or_default(), spoken(&d["publisher"]["name"]), &spoken(&d["description"]).unwrap_or_default(), &page, offers(d)))
        }).collect();
        Some(Listing { matched: json["result"]["count"].as_u64(), entries, ..Listing::default() })
    }

    fn dataset(&self, caller: &Caller, address: &str, answer: &Answer) -> Option<Listing> {
        let described = answer.json["result"]["distributions"].is_array();
        let page = match described {
            true => address.to_owned(),
            false => format!("{}/api/hub/search/datasets/{}", origin(address)?, segment_after(address, "/datasets/")?),
        };
        let json = if described { answer.json.clone() } else { caller.get_json(&page).ok()? };
        let dataset = &json["result"];
        let distributions = dataset["distributions"].as_array()?;
        let words = distributions.iter().flat_map(|d| ["label", "description", "resource"].map(|k| ("license", said(d["license"][k].as_str()))));
        let mut terms = terms(&page, words);
        terms.dedup();
        Some(Listing { entries: offers(dataset), about: about(json!(spoken(&dataset["title"])), json!(spoken(&dataset["publisher"]["name"])), terms, &page), ..Listing::default() })
    }
}

fn spoken(text: &Json) -> Option<String> {
    let chosen = match text {
        Json::Object(by_language) => by_language.get("en").or_else(|| by_language.values().next())?,
        one => one,
    };
    said(chosen.as_str())
}

fn offers(dataset: &Json) -> Vec<Json> {
    let addresses = |d: &Json, key: &str| d[key].as_array().into_iter().flatten().filter_map(Json::as_str).map(str::to_owned).collect::<Vec<_>>();
    let mut offered: Vec<Json> = Vec::new();
    for d in dataset["distributions"].as_array().into_iter().flatten() {
        let format = d["format"]["label"].as_str().or(d["format"]["id"].as_str()).unwrap_or_default();
        for url in addresses(d, "download_url").into_iter().chain(addresses(d, "access_url")).filter(|u| u.starts_with("http")) {
            if !offered.iter().any(|o| o["url"] == url.as_str()) {
                offered.push(resource(&url, format));
            }
        }
    }
    offered
}
