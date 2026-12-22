use roxmltree::{Document, Node};
use serde_json::{json, Value as Json};

use crate::gis::http::{self, Caller};
use crate::sources::forms::readable;
use crate::sources::recognise;

const SHOWN: usize = 20;
const ABOUT: usize = 240;

#[derive(Clone, Debug, PartialEq)]
pub struct Listing {
    pub kind: &'static str,
    pub entries: Vec<Json>,
    pub matched: Option<u64>,
    pub about: Option<Json>,
}

fn origin(address: &str) -> Option<String> {
    let (scheme, rest) = address.split_once("://")?;
    let host = rest.split(['/', '?', '#']).next().filter(|h| !h.is_empty())?;
    Some(format!("{scheme}://{host}"))
}

fn short(text: &str) -> String {
    let text = readable(text).split_whitespace().collect::<Vec<_>>().join(" ");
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

pub fn directory(address: &str, words: &[String]) -> Result<Listing, String> {
    let base = address.split(['?', '#']).next().unwrap_or(address).trim_end_matches('/');
    let lower = base.to_ascii_lowercase();
    let root_end = lower.find("/rest/services").map(|i| i + "/rest/services".len()).ok_or_else(|| base.to_owned())?;
    let root = &base[..root_end];
    let json = Caller::ANONYMOUS.get_json(&format!("{base}?f=json"))?;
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
    Ok(Listing { kind: "arcgis_directory", matched: Some(matched), entries, about: None })
}

fn asked(words: &[String], name: &str) -> String {
    if words.is_empty() { String::new() } else { format!("&{name}={}", http::encode(&words.join(" "))) }
}

fn hub(origin: &str, words: &[String]) -> Option<Listing> {
    let url = format!("{origin}/api/search/v1/collections/all/items?limit={SHOWN}{}", asked(words, "q"));
    let json = Caller::ANONYMOUS.get_json(&url).ok()?;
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
            "metadata": f["links"].as_array().and_then(|l| l.iter().find(|l| l["rel"] == "self")).and_then(|l| l["href"].as_str()),
        })
    }).collect();
    Some(Listing { kind: "arcgis_hub", matched: json["numberMatched"].as_u64(), entries, about: None })
}

fn ckan(origin: &str, words: &[String]) -> Option<Listing> {
    let url = format!("{origin}/api/3/action/package_search?rows={SHOWN}{}", asked(words, "q"));
    let json = Caller::ANONYMOUS.get_json(&url).ok()?;
    let result = json.get("result")?;
    let entries = result["results"].as_array()?.iter().map(|p| {
        let resources: Vec<Json> = p["resources"].as_array().into_iter().flatten().map(|r| {
            let url = r["url"].as_str().unwrap_or_default();
            json!({"format": r["format"], "url": url, "technique": readable_by(url)})
        }).collect();
        json!({
            "title": p["title"],
            "publisher": p["organization"]["title"],
            "about": short(p["notes"].as_str().unwrap_or_default()),
            "page": format!("{origin}/dataset/{}", p["name"].as_str().unwrap_or_default()),
            "resources": resources,
        })
    }).collect();
    Some(Listing { kind: "ckan", matched: result["count"].as_u64(), entries, about: None })
}

pub fn search(address: &str, words: &[String]) -> Option<Listing> {
    let origin = origin(address)?;
    hub(&origin, words).or_else(|| ckan(&origin, words))
}

fn segment_after<'a>(address: &'a str, marker: &str) -> Option<&'a str> {
    let path = address.split(['?', '#']).next()?;
    let at = path.find(marker)? + marker.len();
    path[at..].split('/').next().filter(|s| !s.is_empty())
}

fn offered(url: &str, format: &str) -> Json {
    json!({"format": format, "url": url, "technique": readable_by(url)})
}

pub(crate) fn said(text: Option<&str>) -> Option<String> {
    let once = readable(text?);
    let shown = if once.contains("</") { readable(&once) } else { once };
    Some(shown.split_whitespace().collect::<Vec<_>>().join(" ")).filter(|t| !t.is_empty())
}

fn terms<'a>(read_at: &str, said_of: impl IntoIterator<Item = (&'a str, Option<String>)>) -> Vec<Json> {
    said_of.into_iter().filter_map(|(of, says)| Some(json!({"of": of, "at": format!("page {read_at}"), "says": says?}))).collect()
}

fn ckan_listing(package: &Json, read_at: &str, page: String) -> Listing {
    let entries = package["resources"].as_array().into_iter().flatten()
        .filter_map(|r| Some(offered(r["url"].as_str().filter(|u| u.starts_with("http"))?, r["format"].as_str().filter(|f| !f.trim().is_empty()).or(r["name"].as_str()).unwrap_or_default())))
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
    Listing { kind: "dataset", matched: None, entries, about: Some(about) }
}

fn ckan_dataset(address: &str, json: Option<&Json>) -> Option<Listing> {
    if let Some(package) = json.map(|j| &j["result"]).filter(|p| p["resources"].is_array()) {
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
        let json = Caller::ANONYMOUS.get_json(&asked).ok()?;
        (json["success"].as_bool() == Some(true)).then(|| ckan_listing(&json["result"], &asked, address.to_owned()))
    })
}

fn hub_dataset(address: &str) -> Option<Listing> {
    let named = recognise::decoded(segment_after(address, "/datasets/")?);
    let origin = origin(address)?;
    let by_id = named.len() >= 32 && named[..32].chars().all(|c| c.is_ascii_hexdigit());
    let filter = match (by_id, named.contains('_')) {
        (true, false) => format!("filter%5Bid%5D={named}_{}", layer_asked(address).unwrap_or(0)),
        (true, true) => format!("filter%5Bid%5D={named}"),
        (false, _) => format!("filter%5Bslug%5D={}", http::encode(&named)),
    };
    let asked = format!("{origin}/api/v3/datasets?{filter}");
    let json = Caller::ANONYMOUS.get_json(&asked).ok()?;
    let attributes = &json["data"].as_array()?.first()?["attributes"];
    let entries = attributes["url"].as_str().map(|url| vec![offered(url, attributes["type"].as_str().unwrap_or_default())]).unwrap_or_default();
    let about = json!({
        "title": attributes["name"],
        "publisher": attributes["orgName"].as_str().or(attributes["source"].as_str()),
        "terms": terms(&asked, ["license", "licenseInfo", "accessInformation"].map(|of| (of, said(attributes[of].as_str())))),
        "page": address,
    });
    Some(Listing { kind: "dataset", matched: None, entries, about: Some(about) })
}

fn layer_asked(address: &str) -> Option<u64> {
    address.split_once('?')?.1.split('&').find_map(|pair| pair.strip_prefix("layer=")?.parse().ok())
}

fn download_list(json: &Json) -> Option<Listing> {
    let items = json.as_array().or(json["downloads"].as_array())?;
    let entries: Vec<Json> = items.iter()
        .filter_map(|d| Some(offered(d["url"].as_str().filter(|u| u.starts_with("http"))?, d["format"].as_str().or(d["fileName"].as_str()).unwrap_or_default())))
        .collect();
    (!entries.is_empty()).then_some(Listing { kind: "dataset", matched: None, entries, about: None })
}

fn words_in(node: Node) -> Option<String> {
    let text: String = node.descendants().filter(Node::is_text).filter_map(|n| n.text()).collect::<Vec<_>>().join(" ");
    said(Some(&text))
}

fn named<'a, 'i, 'n>(node: Node<'a, 'i>, name: &'n str) -> impl Iterator<Item = Node<'a, 'i>> + use<'a, 'i, 'n> {
    node.descendants().filter(move |n| n.tag_name().name() == name)
}

fn resource_of(node: Node) -> Option<String> {
    let named = |n: Node, attribute: &str| n.attributes().find(|a| a.name() == attribute).map(|a| a.value().to_owned());
    named(node, "resource").or_else(|| words_in(node)).or_else(|| node.descendants().find_map(|d| named(d, "about")))
}

fn record(text: &str, address: &str) -> Option<Listing> {
    let document = Document::parse(text).ok()?;
    let root = document.root();
    let iso = named(root, "MD_Metadata").next();
    let dcat = root.descendants().find(|n| (n.tag_name().name() == "Dataset" && n.tag_name().namespace() == Some(DCAT))
        || n.children().any(|t| t.tag_name().name() == "type" && t.attributes().any(|a| a.name() == "resource" && a.value() == format!("{DCAT}Dataset"))));
    let (entries, about): (Vec<Json>, Json) = if let Some(record) = iso {
        let distributed = named(record, "distributionInfo").next().unwrap_or(record);
        let entries = named(distributed, "CI_OnlineResource").filter_map(|r| {
            let url = named(r, "linkage").next().and_then(words_in).filter(|u| u.starts_with("http"))?;
            let format = named(r, "protocol").next().and_then(words_in).or_else(|| named(r, "name").next().and_then(words_in)).unwrap_or_default();
            Some(offered(&url, &format))
        }).collect();
        let terms: Vec<Json> = ["useLimitation", "otherConstraints", "accessConstraints", "useConstraints"].iter()
            .flat_map(|of| named(record, of).filter_map(move |n| Some(json!({"of": of, "at": format!("page {address}"), "says": words_in(n)?}))))
            .collect();
        let about = json!({
            "title": named(record, "title").next().and_then(words_in),
            "publisher": named(record, "organisationName").next().and_then(words_in),
            "terms": terms,
            "page": address,
        });
        (entries, about)
    } else {
        let dataset = dcat?;
        let property = |node: Node, name: &str| node.children().find(|c| c.tag_name().name() == name).and_then(resource_of);
        let entries = root.descendants().filter(|n| n.is_element()).filter_map(|d| {
            let url = property(d, "downloadURL").or_else(|| property(d, "accessURL")).filter(|u| u.starts_with("http"))?;
            let format = property(d, "format").or_else(|| property(d, "mediaType")).unwrap_or_default();
            Some(offered(&url, format.rsplit('/').next().unwrap_or_default()))
        }).collect();
        let mut terms: Vec<Json> = Vec::new();
        for (at, says) in root.descendants().filter(|n| matches!(n.tag_name().name(), "license" | "rights" | "accessRights")).filter_map(|n| Some((n.tag_name().name(), resource_of(n)?))) {
            let term = json!({"of": at, "at": format!("page {address}"), "says": says});
            if !terms.contains(&term) {
                terms.push(term);
            }
        }
        let about = json!({
            "title": property(dataset, "title"),
            "publisher": dataset.children().find(|n| n.tag_name().name() == "publisher").and_then(|p| named(p, "name").next().and_then(words_in).or_else(|| resource_of(p))),
            "terms": terms,
            "page": address,
        });
        (entries, about)
    };
    Some(Listing { kind: "dataset", matched: None, entries, about: Some(about) })
}

const DCAT: &str = "http://www.w3.org/ns/dcat#";

pub fn dataset(address: &str, json: Option<&Json>, body: &[u8]) -> Option<Listing> {
    let head = String::from_utf8_lossy(&body[..body.len().min(4096)]);
    let recorded = || (head.trim_start().starts_with('<') && (head.contains("MD_Metadata") || head.contains(DCAT))).then(|| record(&http::decode_text(body.to_vec()), address)).flatten();
    let mut found = json.and_then(|j| ckan_dataset(address, Some(j)).or_else(|| download_list(j)))
        .or_else(recorded)
        .or_else(|| ckan_dataset(address, None))
        .or_else(|| hub_dataset(address))?;
    let mut seen = Vec::new();
    found.entries.retain(|e| {
        let fresh = !seen.contains(&e["url"]);
        seen.push(e["url"].clone());
        fresh
    });
    Some(found)
}
