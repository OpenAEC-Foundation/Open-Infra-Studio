use serde_json::{json, Value as Json};

use super::{asked, origin, resource, said, segment_after, short, terms, Listing, Portal, SHOWN};
use crate::gis::http::{self, Caller};
use crate::sources::fetch::Answer;
use crate::sources::recognise;

pub struct Reader;

impl Portal for Reader {
    fn search(&self, caller: &Caller, address: &str, words: &[String]) -> Option<Listing> {
        let origin = origin(address)?;
        let given = address.split(['?', '#']).next()?.trim_end_matches('/');
        ckan(caller, &origin, words).or_else(|| (given != origin).then(|| ckan(caller, given, words)).flatten())
    }

    fn dataset(&self, caller: &Caller, address: &str, answer: &Answer) -> Option<Listing> {
        ckan_dataset(caller, address, answer.json)
    }
}

fn ckan(caller: &Caller, origin: &str, words: &[String]) -> Option<Listing> {
    let url = format!("{origin}/api/3/action/package_search?rows={SHOWN}{}", asked(words, "q"));
    let json = caller.get_json(&url).ok()?;
    let result = json.get("result")?;
    let entries = result["results"].as_array()?.iter().map(|p| {
        let resources: Vec<Json> = p["resources"].as_array().into_iter().flatten()
            .map(|r| resource(r["url"].as_str().unwrap_or_default(), r["format"].as_str().unwrap_or_default())).collect();
        json!({
            "title": p["title"],
            "publisher": p["organization"]["title"],
            "about": short(p["notes"].as_str().unwrap_or_default()),
            "page": format!("{origin}/api/3/action/package_show?id={}", p["name"].as_str().unwrap_or_default()),
            "resources": resources,
        })
    }).collect();
    Some(Listing { matched: result["count"].as_u64(), entries, ..Listing::default() })
}

fn ckan_listing(package: &Json, read_at: &str, page: String) -> Listing {
    let entries = package["resources"].as_array().into_iter().flatten()
        .filter_map(|r| Some(resource(r["url"].as_str().filter(|u| u.starts_with("http"))?, r["format"].as_str().filter(|f| !f.trim().is_empty()).or(r["name"].as_str()).unwrap_or_default())))
        .collect();
    let extras = package["extras"].as_array().into_iter().flatten()
        .filter(|e| e["key"].as_str().is_some_and(|k| ["licen", "rights", "constraint", "attribution", "access"].iter().any(|w| k.to_lowercase().contains(w))))
        .map(|e| (e["key"].as_str().unwrap_or_default(), said(e["value"].as_str())));
    let licence = ["license_title", "license_url"].map(|of| (of, said(package[of].as_str())));
    let about = json!({
        "title": package["title"],
        "publisher": package["organization"]["title"],
        "terms": terms(read_at, licence.into_iter().chain(extras)),
        "page": page,
    });
    Listing { entries, about: Some(about), ..Listing::default() }
}

fn ckan_dataset(caller: &Caller, address: &str, answer: &Json) -> Option<Listing> {
    if let Some(package) = Some(&answer["result"]).filter(|p| p["resources"].is_array()) {
        let page = format!("{}/dataset/{}", origin(address)?, package["name"].as_str().unwrap_or_default());
        return Some(ckan_listing(package, address, page));
    }
    let name = segment_after(address, "/dataset/")?;
    let before = &address[..address.find("/dataset/")?];
    let mut bases = vec![before];
    if let Some((root, language)) = before.rsplit_once('/') {
        if language.len() == 2 && language.chars().all(|c| c.is_ascii_lowercase()) {
            bases.push(root);
        }
    }
    bases.into_iter().find_map(|base| {
        let asked = format!("{base}/api/3/action/package_show?id={}", http::encode(&recognise::decoded(name)));
        let json = caller.get_json(&asked).ok()?;
        (json["success"].as_bool() == Some(true)).then(|| ckan_listing(&json["result"], &asked, address.to_owned()))
    })
}
