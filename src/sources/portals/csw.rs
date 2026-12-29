use roxmltree::{Document, Node};
use serde_json::{json, Value as Json};

use super::xml::{first_words, named, words_in};
use super::{about, dataset_entry, resource, Listing, Portal, SHOWN};
use crate::gis::http::{self, Caller};
use crate::sources::fetch::Answer;

const GMD: &str = "http://www.isotc211.org/2005/gmd";

pub struct Reader;

impl Portal for Reader {
    fn search(&self, caller: &Caller, address: &str, words: &[String]) -> Option<Listing> {
        let service = service_of(address)?;
        let mut asked = vec![
            ("service", "CSW".to_owned()), ("version", "2.0.2".into()), ("request", "GetRecords".into()), ("resultType", "results".into()),
            ("typeNames", "gmd:MD_Metadata".into()), ("namespace", format!("xmlns(gmd={GMD})")), ("outputSchema", GMD.into()),
            ("elementSetName", "full".into()), ("startPosition", "1".into()), ("maxRecords", SHOWN.to_string()),
        ];
        if !words.is_empty() {
            let every: Vec<String> = words.iter().map(|w| format!("AnyText LIKE '%{}%'", w.replace('\'', "''"))).collect();
            asked.extend([("constraintLanguage", "CQL_TEXT".to_owned()), ("constraint_language_version", "1.1.0".into()), ("constraint", every.join(" AND "))]);
        }
        let text = caller.get_text(&http::with_params(&service, &asked)).ok()?;
        let document = Document::parse(&text).ok()?;
        let results = named(document.root(), "SearchResults").next()?;
        let entries = records(results).map(|record| {
            let page = first_words(record, "fileIdentifier").map(|id| record_address(&service, &id)).unwrap_or_default();
            let abstracted = first_words(record, "abstract").unwrap_or_default();
            dataset_entry(&title(record).unwrap_or_default(), first_words(record, "organisationName"), &abstracted, &page, offers(record))
        }).collect();
        Some(Listing { matched: results.attribute("numberOfRecordsMatched").and_then(|n| n.parse().ok()), entries, ..Listing::default() })
    }

    fn dataset(&self, _: &Caller, address: &str, answer: &Answer) -> Option<Listing> {
        if !answer.text.contains("MD_Metadata") {
            return None;
        }
        let document = Document::parse(answer.text).ok()?;
        let record = records(document.root()).next()?;
        Some(Listing { entries: offers(record), about: about(json!(title(record)), json!(first_words(record, "organisationName")), constraints(record, address), address), ..Listing::default() })
    }
}

fn records<'a, 'i>(root: Node<'a, 'i>) -> impl Iterator<Item = Node<'a, 'i>> {
    root.descendants().filter(|n| n.tag_name().name().ends_with("MD_Metadata"))
}

fn service_of(address: &str) -> Option<String> {
    let path = address.split(['?', '#']).next()?.trim_end_matches('/');
    let lower = address.to_ascii_lowercase();
    (lower.contains("service=csw") || path.to_ascii_lowercase().split('/').any(|step| step == "csw" || step.starts_with("csw-"))).then(|| path.to_owned())
}

fn record_address(service: &str, id: &str) -> String {
    http::with_params(service, &[("service", "CSW".into()), ("version", "2.0.2".into()), ("request", "GetRecordById".into()), ("id", id.to_owned()), ("outputSchema", GMD.into()), ("elementSetName", "full".into())])
}

fn title(record: Node) -> Option<String> {
    let citation = named(record, "identificationInfo").next().and_then(|i| named(i, "citation").next()).unwrap_or(record);
    first_words(citation, "title")
}

fn offers(record: Node) -> Vec<Json> {
    let distributed = named(record, "distributionInfo").next().unwrap_or(record);
    named(distributed, "CI_OnlineResource").filter_map(|r| {
        let url = first_words(r, "linkage").filter(|u| u.starts_with("http"))?;
        let mut offer = resource(&url, &first_words(r, "protocol").or_else(|| first_words(r, "name")).unwrap_or_default());
        offer["layer"] = json!(first_words(r, "name"));
        Some(offer)
    }).collect()
}

fn constraints(record: Node, address: &str) -> Vec<Json> {
    ["useLimitation", "otherConstraints", "accessConstraints", "useConstraints"].iter()
        .flat_map(|of| named(record, of).filter_map(move |n| Some(json!({"of": of, "at": format!("page {address}"), "says": words_in(n)?}))))
        .collect()
}
