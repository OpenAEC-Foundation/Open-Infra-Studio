use serde_json::{json, Value as Json};

use super::{about, dataset_entry, origin, said, segment_after, terms, Listing, Portal, SHOWN};
use crate::gis::http::{self, Caller};
use crate::sources::fetch::Answer;
use crate::sources::recognise;

pub struct Reader;

impl Portal for Reader {
    fn search(&self, caller: &Caller, address: &str, words: &[String]) -> Option<Listing> {
        let datasets = format!("{}/api/explore/v2.1/catalog/datasets", origin(address)?);
        let mut asked = vec![("limit", SHOWN.to_string())];
        if !words.is_empty() {
            asked.push(("where", words.iter().map(|w| format!("\"{}\"", w.replace('"', ""))).collect::<Vec<_>>().join(" and ")));
        }
        let json = caller.get_json(&http::with_params(&datasets, &asked)).ok()?;
        let entries = json["results"].as_array()?.iter().filter_map(|d| {
            let page = format!("{datasets}/{}", d["dataset_id"].as_str()?);
            let meta = &d["metas"]["default"];
            Some(dataset_entry(meta["title"].as_str().unwrap_or_default(), said(meta["publisher"].as_str()), meta["description"].as_str().unwrap_or_default(), &page, vec![offer(d, &page)]))
        }).collect();
        Some(Listing { matched: json["total_count"].as_u64(), entries, ..Listing::default() })
    }

    fn dataset(&self, caller: &Caller, address: &str, answer: &Answer) -> Option<Listing> {
        let described = answer.json["dataset_id"].is_string() && answer.json["metas"].is_object();
        let page = match described {
            true => address.split('?').next()?.to_owned(),
            false => format!("{}/api/explore/v2.1/catalog/datasets/{}", origin(address)?, segment_after(address, "/explore/dataset/").or_else(|| segment_after(address, "/explore/assets/")).or_else(|| segment_after(address, "/catalog/datasets/"))?),
        };
        let json = if described { answer.json.clone() } else { caller.get_json(&page).ok()? };
        let meta = &json["metas"]["default"];
        let words = ["license", "license_url", "attributions"].map(|of| (of, said(meta[of].as_str().or(meta[of][0].as_str()))));
        Some(Listing { entries: vec![offer(&json, &page)], about: about(meta["title"].clone(), meta["publisher"].clone(), terms(&page, words), &page), ..Listing::default() })
    }
}

fn offer(dataset: &Json, page: &str) -> Json {
    let placed = dataset["features"].as_array().into_iter().flatten().any(|f| f == "geo");
    json!({"format": "Opendatasoft", "url": page, "technique": if placed { recognise::technique_of(page) } else { None }})
}
