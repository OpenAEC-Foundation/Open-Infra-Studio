use serde_json::json;

use super::{asked, origin, readable_by, resource, said, segment_after, short, terms, Listing, Portal, SHOWN};
use crate::gis::http::{self, Caller};
use crate::sources::fetch::Answer;
use crate::sources::recognise;

pub struct Reader;

impl Portal for Reader {
    fn search(&self, caller: &Caller, address: &str, words: &[String]) -> Option<Listing> {
        hub(caller, &origin(address)?, words)
    }

    fn dataset(&self, caller: &Caller, address: &str, _: &Answer) -> Option<Listing> {
        hub_dataset(caller, address)
    }
}

fn hub(caller: &Caller, origin: &str, words: &[String]) -> Option<Listing> {
    let url = format!("{origin}/api/search/v1/collections/all/items?limit={SHOWN}{}", asked(words, "q"));
    let json = caller.get_json(&url).ok()?;
    let features = json["features"].as_array()?;
    let entries = features.iter().map(|f| {
        let p = &f["properties"];
        let service = p["url"].as_str();
        json!({
            "title": p["title"],
            "type": p["type"],
            "about": short(p["description"].as_str().or(p["snippet"].as_str()).unwrap_or_default()),
            "url": service,
            "technique": service.and_then(readable_by),
            "page": f["id"].as_str().map(|id| format!("{origin}/datasets/{id}")),
            "metadata": f["links"].as_array().and_then(|l| l.iter().find(|l| l["rel"] == "self")).and_then(|l| l["href"].as_str()),
        })
    }).collect();
    Some(Listing { matched: json["numberMatched"].as_u64(), entries, ..Listing::default() })
}

fn hub_dataset(caller: &Caller, address: &str) -> Option<Listing> {
    let named = recognise::decoded(segment_after(address, "/datasets/")?);
    let origin = origin(address)?;
    let by_id = named.get(..32).is_some_and(|start| start.chars().all(|c| c.is_ascii_hexdigit()));
    let filter = match (by_id, named.contains('_')) {
        (true, false) => format!("filter%5Bid%5D={named}_{}", layer_asked(address).unwrap_or(0)),
        (true, true) => format!("filter%5Bid%5D={named}"),
        (false, _) => format!("filter%5Bslug%5D={}", http::encode(&named)),
    };
    let asked = format!("{origin}/api/v3/datasets?{filter}");
    let json = caller.get_json(&asked).ok()?;
    let attributes = &json["data"].as_array()?.first()?["attributes"];
    let entries = attributes["url"].as_str().map(|url| vec![resource(url, attributes["type"].as_str().unwrap_or_default())]).unwrap_or_default();
    let about = json!({
        "title": attributes["name"],
        "publisher": attributes["orgName"].as_str().or(attributes["source"].as_str()),
        "terms": terms(&asked, ["license", "licenseInfo", "accessInformation"].map(|of| (of, said(attributes[of].as_str())))),
        "page": address,
    });
    Some(Listing { entries, about: Some(about), ..Listing::default() })
}

fn layer_asked(address: &str) -> Option<u64> {
    address.split_once('?')?.1.split('&').find_map(|pair| pair.strip_prefix("layer=")?.parse().ok())
}
