use serde_json::{json, Value as Json};

use crate::gis::http::{self, Caller};
use crate::sources::fetch::{Fault, OwnerSays, Server};
use crate::sources::form::Form;
use crate::sources::forms::readable;

const NOT_KEPT_ON_THE_WAY: &str = "pjson";

fn json_at(caller: &Caller, url: &str) -> Option<Json> {
    caller.get(url, &[("Accept", "application/json")]).ok().and_then(|f| serde_json::from_slice(&f.body).ok())
}

pub(super) fn described(server: &Server, at: &str, answer: fn(&Server, &str) -> Result<Json, Fault>) -> Result<Json, Fault> {
    let written = |format: &str| answer(server, &http::with_params(at, &[("f", format.to_owned())]));
    match written("json") {
        Err(Fault::Failed(_) | Fault::Refused(_) | Fault::Page(_)) => written(NOT_KEPT_ON_THE_WAY),
        settled => settled,
    }
}

fn same_address(a: &str, b: &str) -> bool {
    let tidy = |s: &str| s.trim().trim_end_matches('/').trim_start_matches("https://").trim_start_matches("http://").to_ascii_lowercase();
    tidy(a) == tidy(b)
}

fn service_of(form: &Form) -> Option<&str> {
    let end = ["/MapServer", "/FeatureServer", "/ImageServer"].iter().filter_map(|s| form.url.find(s).map(|i| i + s.len())).min()?;
    Some(&form.url[..end])
}

fn shown(item: &Json, key: &str) -> Option<String> {
    item[key].as_str().map(|t| readable(t).trim().to_owned()).filter(|t| !t.is_empty())
}

fn portal_item(caller: &Caller, form: &Form, service: &str) -> Option<Json> {
    let layer = form.layers.first().map(|l| format!("{service}/{}", l.name)).unwrap_or_else(|| service.to_owned());
    let about = json_at(caller, &http::with_params(service, &[("f", "json".into())]))?;
    let server = service.find("/rest/services").map(|i| &service[..i + 5]);
    let owning = server.and_then(|s| json_at(caller, &format!("{s}/info?f=json"))).and_then(|i| i["owningSystemUrl"].as_str().map(str::to_owned));
    let name = service.trim_end_matches(|c: char| c != '/').trim_end_matches('/').rsplit('/').next().unwrap_or_default().to_owned();
    let portals: Vec<String> = owning.into_iter().chain(std::iter::once("https://www.arcgis.com".to_owned())).collect();
    portals.into_iter().find_map(|portal| {
        let search = http::with_params(&format!("{portal}/sharing/rest/search"), &[("q", name.clone()), ("f", "json".into()), ("num", "100".into())]);
        let results = json_at(caller, &search).and_then(|r| r["results"].as_array().cloned()).unwrap_or_default();
        let found = results.iter().find(|r| r["url"].as_str().is_some_and(|u| same_address(u, &layer)))
            .or_else(|| results.iter().find(|r| r["url"].as_str().is_some_and(|u| same_address(u, service)) || r["id"] == about["serviceItemId"]));
        let address = format!("{portal}/sharing/rest/content/items/{}?f=json", found?["id"].as_str()?);
        let item = json_at(caller, &address)?;
        Some(json!({"cite": format!("page {address}"), "title": shown(&item, "title"), "licenseInfo": shown(&item, "licenseInfo"), "accessInformation": shown(&item, "accessInformation"), "snippet": shown(&item, "snippet"), "description": shown(&item, "description")}))
    })
}

pub fn owner_says(form: &Form, caller: &Caller) -> OwnerSays {
    let Some(service) = service_of(form) else { return OwnerSays::default() };
    let item = portal_item(caller, form, service);
    let address = format!("{service}/info/itemInfo?f=json");
    let info = json_at(caller, &address);
    let words = item.iter().flat_map(|i| ["licenseInfo", "accessInformation", "description"].map(|k| i[k].as_str().map(str::to_owned)))
        .chain(info.iter().flat_map(|i| ["licenseInfo", "accessInformation"].into_iter().flat_map(|k| [shown(i, k), i[k].as_str().map(str::to_owned)])))
        .flatten().collect();
    let names = item.iter().flat_map(|i| {
        let id = i["cite"].as_str().and_then(|c| c.rsplit("/items/").next()).map(|c| c.trim_end_matches("?f=json").to_owned());
        id.into_iter().chain(i["title"].as_str().map(str::to_owned))
    }).collect();
    let portal = info.map(|i| json!({"address": address, "licenseInfo": shown(&i, "licenseInfo"), "accessInformation": shown(&i, "accessInformation")}));
    OwnerSays { item, portal, words, names, documents: Vec::new() }
}
