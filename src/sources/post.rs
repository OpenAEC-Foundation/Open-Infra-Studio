use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use serde_json::Value as Json;

use crate::gis::http;
use crate::lang::tr;
use super::fetch::Fault;
use super::find::text;
use super::form::{Form, KeyIn, Place};
use super::techniques::area_in_address::{at, filled, holds, is_of_the_area, Written};

const MAX_BYTES: usize = 16 * 1024;

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Post {
    pub body: Json,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub headers: BTreeMap<String, String>,
}

fn length(body: &str) -> Result<(), String> {
    if body.len() > MAX_BYTES {
        return Err(format!("{} bytes · {}", body.len(), tr("hoogstens 16 kB per zoekvraag", "at most 16 kB per search")));
    }
    Ok(())
}

fn visit(value: &mut Json, replace: &impl Fn(&str) -> Result<Json, String>) -> Result<(), String> {
    match value {
        Json::Object(fields) => fields.values_mut().try_for_each(|field| visit(field, replace)),
        Json::Array(items) => items.iter_mut().try_for_each(|item| visit(item, replace)),
        Json::String(template) => {
            *value = replace(template)?;
            Ok(())
        }
        _ => Ok(()),
    }
}

impl Post {
    pub(super) fn written(&self) -> String {
        self.body.as_str().map_or_else(|| self.body.to_string(), str::to_owned)
    }

    pub fn asks_per_area(&self) -> bool {
        let body = self.written();
        ["west", "south", "east", "north", "radius", "polygon"].iter().any(|name| holds(&body, name))
    }

    pub fn check(&self, form: &Form, n: usize) -> Result<(), String> {
        if !self.body.is_object() && !self.body.is_string() {
            return Err(tr("body is een object of tekst", "body must be an object or text").into());
        }
        if form.own_file || super::own_file::is_name(&form.url) {
            return Err(tr("geen zoekvraag vanuit een eigen bestand", "no search from a local file").into());
        }
        length(&self.written())?;
        let forbidden = |name: &str| name.starts_with("proxy-") || matches!(name, "host" | "origin" | "referer" | "user-agent" | "content-length" | "transfer-encoding");
        if let Some(key) = form.key.as_ref().filter(|key| key.place == KeyIn::Header) {
            if forbidden(&key.name.to_ascii_lowercase()) || key.name.parse::<ureq::http::HeaderName>().is_err() {
                return Err(tr("ongeldige header in key", "invalid header in key").into());
            }
        }
        let mut names = BTreeSet::new();
        for (name, value) in &self.headers {
            let lower = name.to_ascii_lowercase();
            if matches!(lower.as_str(), "authorization" | "cookie" | "x-api-key" | "api-key" | "x-auth-token")
                || forbidden(&lower) || !names.insert(lower) || name.parse::<ureq::http::HeaderName>().is_err()
                || value.parse::<ureq::http::HeaderValue>().is_err() || form.key.as_ref().is_some_and(|key| key.name.eq_ignore_ascii_case(name)) {
                return Err(format!("{name} · {}", tr("geen geldige, vrije header. Geef een sleutel alleen via key", "not an available header. Supply credentials only through key")));
            }
        }
        let claim = format!("find[{n}].post");
        let proof = form.layers.iter().filter_map(|layer| form.meaning(&layer.name)).find_map(|m| m.evidence.get(&claim));
        if !proof.is_some_and(|e| e.holds() && e.measured.is_none() && matches!(e.place(), Some(Place::Page(_)))) {
            return Err(format!("meaning.evidence.{claim} · {}", tr("geef de woorden van de leverancier dat dit adres voor zoeken is, met at: page https://…", "give the supplier's words that this address is for searches, with at: page https://…")));
        }
        Ok(())
    }

    pub(super) fn identity(url: &str, post: Option<&Post>) -> String {
        match post {
            Some(post) => format!("{url}#post-{}", super::techniques::file::short(&serde_json::json!(post).to_string())),
            None => url.to_owned(),
        }
    }

    pub(super) fn fill(&self, written: &Written, area: [f64; 4], before: &Json) -> Result<Post, String> {
        let template = self.written();
        let mut post = self.clone();
        let json = self.body.is_object();
        let bytes = std::cell::Cell::new(0usize);
        visit(&mut post.body, &|part| {
            let missing = std::cell::RefCell::new(None);
            let value = filled(part, &|hole| {
                let name = hole.written();
                let value = if is_of_the_area(&template, hole) {
                    written.area(&template, hole, area).map(|value| super::recognise::decoded(&value))
                } else {
                    text(before, &name)
                };
                if value.is_none() {
                    missing.replace(Some(name));
                }
                bytes.set(bytes.get().saturating_add(value.as_ref().map_or(0, String::len)));
                value.filter(|_| bytes.get() <= MAX_BYTES)
            });
            if bytes.get() > MAX_BYTES {
                return Err(tr("hoogstens 16 kB per zoekvraag", "at most 16 kB per search").into());
            }
            if let Some(name) = missing.into_inner() {
                return Err(format!("{{{name}}} · {}", tr("ontbreekt in de stap ervoor", "missing from the previous step")));
            }
            length(&value)?;
            if json && part.starts_with('{') && part.ends_with('}') && part.matches('{').count() == 1 {
                if let Ok(number) = value.parse::<serde_json::Number>() {
                    return Ok(Json::Number(number));
                }
            }
            Ok(Json::String(value))
        })?;
        length(&post.written())?;
        if !post.headers.keys().any(|name| name.eq_ignore_ascii_case("content-type")) {
            post.headers.insert("Content-Type".into(), if json { "application/json" } else { "text/plain; charset=utf-8" }.into());
        }
        Ok(post)
    }

    pub fn next(&self, address: &str, answer: &Json, path: &str) -> Result<Option<Post>, Fault> {
        let invalid = || Fault::Failed(tr("find[].next · POST mag alleen hetzelfde zoekadres en dezelfde zoekvraag gebruiken, met één ander paginaveld", "find[].next · POST needs the same search address and body with only one page field changed").into());
        let (target, page_field) = match path.rsplit_once(".body.") {
            Some((link, field)) => (link, Some(field)),
            None => (path.strip_suffix(".href").unwrap_or(path), None),
        };
        let Some(link) = at(answer, target).filter(|link| !link.is_null()) else { return Ok(None) };
        let href = link["href"].as_str().ok_or_else(invalid)?;
        if http::joined(address, href) != http::joined(address, "") || link["method"].as_str().is_some_and(|s| !s.eq_ignore_ascii_case("POST")) || !link["headers"].is_null() {
            return Err(invalid());
        }
        let fields = link["body"].as_object().ok_or_else(invalid)?;
        let mut next = self.clone();
        let body = next.body.as_object_mut().ok_or_else(invalid)?;
        let mut changed = false;
        for (name, value) in fields {
            if body.get(name) == Some(value) {
                continue;
            }
            let page = page_field.map_or_else(|| matches!(name.as_str(), "page" | "token" | "cursor" | "offset" | "pageToken" | "search_after"), |field| field == name);
            if changed || !page || !(value.is_number() || value.as_str().is_some_and(|s| !s.is_empty())) {
                return Err(invalid());
            }
            body.insert(name.clone(), value.clone());
            changed = true;
        }
        if !changed {
            return Err(invalid());
        }
        length(&next.written())?;
        Ok(Some(next))
    }

    pub fn description(&self, form: &Form, url: &str) -> String {
        let mut lines = vec![format!("POST {url}")];
        lines.extend(self.headers.iter().map(|(name, value)| format!("{name}: {value}")));
        if let Some(key) = form.key.as_ref().filter(|_| http::origin(url).is_some_and(|origin| form.named_origins().contains(&origin))) {
            let at = if key.place == KeyIn::Header { "header" } else { "query" };
            lines.push(format!("{at} {}: {}", key.name, tr("jouw sleutel", "your key")));
        }
        lines.push(self.written());
        lines.join("\n")
    }
}
