use roxmltree::{Document, Node};
use serde_json::{json, Value as Json};

use super::xml::{named, words_in};
use super::{about, dataset_entry, matches, origin, resource, said, terms, Listing, Portal, SHOWN};
use crate::gis::http::Caller;
use crate::sources::fetch::Answer;

const DCAT: &str = "http://www.w3.org/ns/dcat#";
const CATALOGUES: &[&str] = &["/data.json", "/catalog.rdf", "/catalog.xml", "/catalog.jsonld"];

pub struct Reader;

struct Dataset {
    title: Option<String>,
    publisher: Option<String>,
    says: String,
    page: Option<String>,
    offers: Vec<Json>,
    terms: Vec<(&'static str, String)>,
}

impl Portal for Reader {
    fn search(&self, caller: &Caller, address: &str, words: &[String]) -> Option<Listing> {
        let origin = origin(address)?;
        let named = std::iter::once(address.to_owned()).filter(|a| a.trim_end_matches('/') != origin);
        let found = named.chain(CATALOGUES.iter().map(|path| format!("{origin}{path}"))).find_map(|at| {
            let read = datasets(&caller.get_text(&at).ok()?);
            (!read.is_empty()).then_some((at, read))
        });
        let (at, all) = found?;
        let fitting: Vec<&Dataset> = all.iter().filter(|d| matches(words, &format!("{} {}", d.title.as_deref().unwrap_or_default(), d.says))).collect();
        let entries = fitting.iter().take(SHOWN).map(|d| {
            dataset_entry(d.title.as_deref().unwrap_or_default(), d.publisher.clone(), &d.says, d.page.as_deref().unwrap_or(&at), d.offers.clone())
        }).collect();
        Some(Listing { matched: Some(fitting.len() as u64), entries, ..Listing::default() })
    }

    fn dataset(&self, _: &Caller, address: &str, answer: &Answer) -> Option<Listing> {
        let mut read = datasets(answer.text);
        if read.len() != 1 {
            return None;
        }
        let one = read.remove(0);
        let terms = terms(address, one.terms.into_iter().map(|(of, says)| (of, Some(says))));
        Some(Listing { entries: one.offers, about: about(json!(one.title), json!(one.publisher), terms, address), ..Listing::default() })
    }
}

fn datasets(text: &str) -> Vec<Dataset> {
    let start = text.trim_start();
    if start.starts_with('<') {
        return if text.contains(DCAT) { Document::parse(text).map(|d| in_rdf(d.root())).unwrap_or_default() } else { Vec::new() };
    }
    serde_json::from_str::<Json>(text).map(|json| in_json(&json)).unwrap_or_default()
}

fn resource_of(node: Node) -> Option<String> {
    let named = |n: Node, attribute: &str| n.attributes().find(|a| a.name() == attribute).map(|a| a.value().to_owned());
    named(node, "resource").or_else(|| words_in(node)).or_else(|| node.descendants().find_map(|d| named(d, "about")))
}

fn is_a(node: Node, class: &str) -> bool {
    node.tag_name().name() == class && node.tag_name().namespace() == Some(DCAT)
        || node.children().any(|t| t.tag_name().name() == "type" && t.attributes().any(|a| a.name() == "resource" && a.value().strip_prefix(DCAT) == Some(class)))
}

fn in_rdf(root: Node) -> Vec<Dataset> {
    let property = |node: Node, name: &str| node.children().find(|c| c.tag_name().name() == name).and_then(resource_of);
    let identified = |node: Node| node.attributes().find(|a| a.name() == "about").map(|a| a.value().to_owned());
    let sets: Vec<Node> = root.descendants().filter(|n| is_a(*n, "Dataset")).collect();
    let alone = sets.len() == 1;
    let distributions: Vec<Node> = root.descendants().filter(|n| is_a(*n, "Distribution")).collect();
    sets.iter().map(|set| {
        let linked: Vec<String> = set.children().filter(|c| c.tag_name().name() == "distribution").filter_map(resource_of).collect();
        let own: Vec<Node> = distributions.iter().copied()
            .filter(|d| alone || d.ancestors().any(|a| a == *set) || identified(*d).is_some_and(|id| linked.contains(&id))).collect();
        let offers = own.iter().filter_map(|d| {
            let url = property(*d, "downloadURL").or_else(|| property(*d, "accessURL")).filter(|u| u.starts_with("http"))?;
            let format = property(*d, "format").or_else(|| property(*d, "mediaType")).unwrap_or_default();
            Some(resource(&url, format.rsplit('/').next().unwrap_or_default()))
        }).collect();
        let mut terms: Vec<(&'static str, String)> = Vec::new();
        for of in ["license", "rights", "accessRights"] {
            for says in std::iter::once(set).chain(&own).filter_map(|n| property(*n, of)) {
                if !terms.contains(&(of, says.clone())) {
                    terms.push((of, says));
                }
            }
        }
        Dataset {
            title: property(*set, "title"),
            publisher: set.children().find(|n| n.tag_name().name() == "publisher").and_then(|p| named(p, "name").next().and_then(words_in).or_else(|| resource_of(p))),
            says: property(*set, "description").unwrap_or_default(),
            page: property(*set, "landingPage").or_else(|| identified(*set)).filter(|p| p.starts_with("http")),
            offers,
            terms,
        }
    }).collect()
}

fn of<'a>(json: &'a Json, name: &str) -> &'a Json {
    ["", "dcat:", "dct:", "dcterms:", "foaf:"].iter().map(|prefix| &json[format!("{prefix}{name}")]).find(|v| !v.is_null()).unwrap_or(&Json::Null)
}

fn text_of(json: &Json) -> Option<String> {
    match json {
        Json::String(s) => said(Some(s)),
        Json::Array(items) => items.iter().find_map(text_of),
        Json::Object(map) => ["@value", "@id", "name", "foaf:name"].iter().find_map(|k| map.get(*k).and_then(text_of)),
        _ => None,
    }
}

fn many(json: &Json) -> Vec<&Json> {
    match json {
        Json::Array(items) => items.iter().collect(),
        Json::Null => Vec::new(),
        one => vec![one],
    }
}

fn in_json(json: &Json) -> Vec<Dataset> {
    let typed = |j: &Json, class: &str| many(&j["@type"]).iter().any(|t| t.as_str().is_some_and(|t| t.rsplit([':', '#']).next() == Some(class)));
    let graph = many(&json["@graph"]);
    let sets: Vec<&Json> = if !graph.is_empty() {
        graph.iter().copied().filter(|n| typed(n, "Dataset")).collect()
    } else if typed(json, "Dataset") {
        vec![json]
    } else {
        many(of(json, "dataset"))
    };
    let whole = |node: &'_ Json| -> Json {
        node["@id"].as_str().or(node.as_str()).and_then(|id| graph.iter().find(|g| g["@id"] == id)).map_or_else(|| node.clone(), |g| (*g).clone())
    };
    sets.into_iter().filter(|set| set.is_object()).map(|set| {
        let own: Vec<Json> = many(of(set, "distribution")).into_iter().map(whole).collect();
        let mut terms: Vec<(&'static str, String)> = Vec::new();
        for name in ["license", "rights", "accessRights", "accessLevel"] {
            for says in std::iter::once(set).chain(&own).filter_map(|n| text_of(of(n, name))) {
                if !terms.contains(&(name, says.clone())) {
                    terms.push((name, says));
                }
            }
        }
        Dataset {
            title: text_of(of(set, "title")),
            publisher: text_of(&whole(of(set, "publisher"))),
            says: text_of(of(set, "description")).unwrap_or_default(),
            page: text_of(of(set, "landingPage")).or_else(|| text_of(of(set, "identifier"))).or_else(|| text_of(&set["@id"])).filter(|p| p.starts_with("http")),
            offers: own.iter().filter_map(|d| {
                let url = text_of(of(d, "downloadURL")).or_else(|| text_of(of(d, "accessURL"))).filter(|u| u.starts_with("http"))?;
                Some(resource(&url, &text_of(of(d, "format")).or_else(|| text_of(of(d, "mediaType"))).unwrap_or_default()))
            }).collect(),
            terms,
        }
    }).collect()
}
