use serde_json::Value as Json;

use crate::gis::http;
use crate::lang::tr;
use crate::sources::catalogue::{self, Listing};
use crate::sources::fetch::Answer;
use crate::sources::techniques;

#[derive(Clone, Debug, PartialEq)]
pub struct Spot {
    pub technique: &'static str,
    pub url: String,
    pub layer: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Service {
    Wfs,
    Wms,
    Wmts,
    Wcs,
    Tiles,
    Stac,
    Image,
    Catalogue,
    Raster,
}

impl Service {
    pub fn says(self) -> String {
        let (nl, en) = match self {
            Service::Wfs => ("Dit is een WFS-dienst (objecten van het web)", "This is a WFS service (objects from the web)"),
            Service::Wms => ("Dit is een kaartbeeld-dienst (WMS)", "This is a map image service (WMS)"),
            Service::Wmts => ("Dit is een tegeldienst (WMTS)", "This is a tile service (WMTS)"),
            Service::Wcs => ("Dit is een rasterdienst (WCS)", "This is a raster service (WCS)"),
            Service::Tiles => ("Dit is een adres van kaarttegels", "This is an address of map tiles"),
            Service::Stac => ("Dit is een catalogus van beelden (STAC)", "This is a catalogue of images (STAC)"),
            Service::Image => ("Dit is een beelddienst van ArcGIS", "This is an ArcGIS image service"),
            Service::Catalogue => ("Dit is een lijst van ArcGIS-diensten", "This is a list of ArcGIS services"),
            Service::Raster => ("Dit is een rasterbestand (GeoTIFF)", "This is a raster file (GeoTIFF)"),
        };
        let then = if self == Service::Catalogue { "" } else { tr("; die kunnen we nog niet met een formulier lezen.", "; we cannot read that by form yet.") };
        format!("{}{then}", tr(nl, en))
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Found {
    Recognised(Spot),
    Choose(Vec<Spot>),
    Dataset(Listing),
    Unsupported(Service),
    NeedsKey(Option<Spot>),
    BrowserOnly,
    NotRecognised(String),
    Unreachable(String),
    Closed(u16),
    Missing(u16),
    Failed(u16),
}

impl Found {
    pub fn says(&self) -> String {
        match self {
            Found::Recognised(_) => tr("Herkend.", "Recognised.").into(),
            Found::Choose(spots) => format!("{} {}", spots.len(), tr("diensten gevonden; kies er één.", "services found; choose one.")),
            Found::Dataset(listing) => format!("{} {}", tr("Dit is een dataset in een catalogus; GIS_FORM_FIND noemt wat ze aanbiedt:", "This is a dataset in a catalogue; GIS_FORM_FIND names what it offers:"), listing.entries.len()),
            Found::Unsupported(service) => service.says(),
            Found::NeedsKey(_) => tr("Deze bron vraagt een sleutel. Geef hem mee met KEY; hij komt niet in het formulier.", "This source needs a key. Pass it with KEY; it does not go into the form.").into(),
            Found::BrowserOnly => tr("Dit adres werkt alleen in een browser (inloggen of een cookie). Zoek bij de leverancier het adres van de dienst zelf.", "This address only works in a browser (a login or a cookie). Ask the supplier for the address of the service itself.").into(),
            Found::NotRecognised(got) => format!("{} {got}", tr("Niet herkend: dit adres geeft geen kaartdienst of bestand dat we kunnen lezen. Er kwam:", "Not recognised: this address gives no map service or file we can read. What came back:")),
            Found::Unreachable(error) => format!("{} {error}", tr("Het adres gaf geen antwoord. Controleer het adres en de verbinding:", "The address did not answer. Check the address and the connection:")),
            Found::Closed(status) => format!("{} (HTTP {status}). {}", tr("Dit is een webpagina die een programma niet binnenlaat", "This is a web page that does not let a program read it"),
                tr("Zoek het adres van de kaartdienst zelf (met /rest/services/ of /collections erin), bijvoorbeeld in de catalogus van de leverancier.",
                   "Find the address of the map service itself (it contains /rest/services/ or /collections), for instance in the supplier's catalogue.")),
            Found::Missing(status) => format!("{} (HTTP {status}). {}", tr("Op dit adres staat niets", "There is nothing at this address"), tr("Controleer of je het hele adres hebt gekopieerd.", "Check that you copied the whole address.")),
            Found::Failed(status) => format!("{} (HTTP {status}). {}", tr("De server gaf een fout", "The server answered with an error"), tr("Probeer het later opnieuw of vraag het de leverancier.", "Try again later, or ask the supplier.")),
        }
    }
}

pub fn decoded(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = (bytes[i] == b'%' && i + 2 < bytes.len()).then(|| u8::from_str_radix(&text[i + 1..i + 3], 16).ok()).flatten();
        match hex {
            Some(b) => {
                out.push(b);
                i += 3;
            }
            None => {
                out.push(bytes[i]);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn settings(text: &str) -> Vec<(String, String)> {
    let mut pairs = Vec::new();
    let mut rest = text.trim();
    while let Some(eq) = rest.find('=') {
        let key = rest[..eq].trim().trim_start_matches(['&', ' ']).rsplit([' ', '&']).next().unwrap_or("").to_ascii_lowercase();
        let after = &rest[eq + 1..];
        let (value, next) = match after.chars().next() {
            Some(q @ ('\'' | '"')) => match after[1..].find(q) {
                Some(end) => (&after[1..1 + end], &after[2 + end..]),
                None => (&after[1..], ""),
            },
            _ => {
                let end = after.find(['&', ' ']).unwrap_or(after.len());
                (&after[..end], &after[end..])
            }
        };
        pairs.push((key, decoded(value)));
        rest = next;
    }
    pairs
}

fn addresses(text: &str) -> Vec<String> {
    let mut found = Vec::new();
    let mut rest = text;
    while let Some(start) = ["https://", "http://"].iter().filter_map(|s| rest.find(s)).min() {
        let tail = &rest[start..];
        let end = tail.find(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '<' | '>' | '`' | ')' | ']')).unwrap_or(tail.len());
        let address = tail[..end].trim_end_matches(['.', ',', ';']).to_owned();
        if !found.contains(&address) {
            found.push(address);
        }
        rest = &tail[end..];
    }
    found
}

pub fn clean(text: &str) -> (Vec<String>, Option<String>) {
    let text = text.trim();
    let qgis = settings(text);
    let named = |keys: &[&str]| qgis.iter().find(|(k, v)| keys.contains(&k.as_str()) && !v.is_empty()).map(|(_, v)| v.clone());
    let layer = named(&["typename", "layers", "layer", "layername"]);
    let mut found: Vec<String> = match named(&["url"]) {
        Some(url) if url.starts_with("http") => vec![url],
        _ => addresses(text),
    };
    for address in &mut found {
        if let Some(cut) = address.find('#') {
            address.truncate(cut);
        }
        let (path, query) = address.split_once('?').unwrap_or((address.as_str(), ""));
        let kept: Vec<&str> = query.split('&').filter(|kv| !kv.is_empty() && !kv.to_ascii_lowercase().starts_with("f=")).collect();
        *address = if kept.is_empty() { path.trim_end_matches('/').to_owned() } else { format!("{}?{}", path.trim_end_matches('/'), kept.join("&")) };
    }
    (found, layer)
}

fn path_of(address: &str) -> String {
    let rest = address.split_once("://").map_or(address, |(_, r)| r);
    rest.find('/').map_or(String::new(), |i| rest[i..].split('?').next().unwrap_or("").to_ascii_lowercase())
}

fn query_has(address: &str, key: &str, value: &str) -> bool {
    address.split_once('?').is_some_and(|(_, q)| q.split('&').any(|kv| {
        let (k, v) = kv.split_once('=').unwrap_or((kv, ""));
        k.eq_ignore_ascii_case(key) && v.eq_ignore_ascii_case(value)
    }))
}

fn by_address(address: &str) -> Option<Service> {
    let path = path_of(address);
    let lower = address.to_ascii_lowercase();
    for (value, service) in [("wfs", Service::Wfs), ("wms", Service::Wms), ("wmts", Service::Wmts), ("wcs", Service::Wcs)] {
        if query_has(address, "service", value) {
            return Some(service);
        }
    }
    let ends = |exts: &[&str]| exts.iter().any(|e| path.ends_with(e));
    if lower.contains("{z}") || lower.contains("{x}") || lower.contains("{-y}") {
        return Some(Service::Tiles);
    }
    if path.contains("/imageserver") {
        return Some(Service::Image);
    }
    if path.ends_with("/wmts") || path.contains("/wmts/") {
        return Some(Service::Wmts);
    }
    if ends(&[".tif", ".tiff"]) {
        return Some(Service::Raster);
    }
    None
}

fn by_answer(fetched: &http::Fetched) -> Option<Service> {
    let body = &fetched.body;
    if body.starts_with(b"II*\0") || body.starts_with(b"MM\0*") {
        return Some(Service::Raster);
    }
    let head = String::from_utf8_lossy(&body[..body.len().min(4096)]).to_ascii_lowercase();
    for (tag, service) in [("wfs_capabilities", Service::Wfs), ("wms_capabilities", Service::Wms), ("wmt_ms_capabilities", Service::Wms), ("wcs:capabilities", Service::Wcs), ("coveragedescriptions", Service::Wcs)] {
        if head.contains(tag) {
            return Some(service);
        }
    }
    if head.contains("<capabilities") && head.contains("wmts") {
        return Some(Service::Wmts);
    }
    let json: Json = serde_json::from_slice(body).ok()?;
    if json.get("stac_version").is_some() {
        return Some(Service::Stac);
    }
    if json.get("currentVersion").is_some() && (json.get("folders").is_some() || json.get("services").is_some()) && json.get("layers").is_none() {
        return Some(Service::Catalogue);
    }
    if json.get("currentVersion").is_some() && (json.get("bandCount").is_some() || json["serviceDataType"].as_str().is_some_and(|t| t.contains("Image"))) {
        return Some(Service::Image);
    }
    None
}

fn status(error: &str) -> Option<(u16, bool)> {
    let rest = error.strip_prefix("HTTP ")?;
    let code = rest.get(..3)?.parse().ok()?;
    let page = rest.split_once(" — ").is_some_and(|(_, detail)| detail.trim_start().starts_with('<'));
    Some((code, page))
}

fn refused(error: String) -> Found {
    match status(&error) {
        Some((code, true)) => Found::Closed(code),
        Some((code @ (404 | 410), false)) => Found::Missing(code),
        Some((code, false)) => Found::Failed(code),
        None => Found::Unreachable(error),
    }
}

fn asks_key(error: &str, json: Option<&Json>) -> bool {
    let code = json.and_then(|j| j["error"]["code"].as_i64());
    matches!(status(error), Some((401 | 403, false))) || matches!(code, Some(401 | 403 | 498 | 499))
}

fn shown(fetched: &http::Fetched) -> String {
    let text = http::decode_text(fetched.body.clone());
    let title = text.to_ascii_lowercase().find("<title>").and_then(|i| text.get(i + 7..)).and_then(|t| t.split('<').next()).map(str::trim).filter(|t| !t.is_empty());
    let kind = if fetched.content_type.is_empty() { "?".to_owned() } else { fetched.content_type.split(';').next().unwrap_or("").to_owned() };
    match title {
        Some(title) => format!("{kind} «{}»", title.chars().take(80).collect::<String>()),
        None => format!("{kind}, {} bytes", fetched.body.len()),
    }
}

fn known(address: &str, answer: Option<&Answer>) -> Option<Spot> {
    techniques::recognisers().into_iter().find_map(|(name, technique)| technique.recognise(address, answer).map(|(url, layer)| Spot { technique: name, url, layer }))
}

pub fn technique_of(address: &str) -> Option<&'static str> {
    known(address, None).map(|spot| spot.technique)
}

pub fn recognise(text: &str, key: Option<(&str, &str)>) -> Found {
    let (addresses, layer) = clean(text);
    let with_layer = |mut spot: Spot| {
        if spot.layer.is_none() {
            spot.layer.clone_from(&layer);
        }
        spot
    };
    let spots: Vec<Spot> = addresses.iter().filter_map(|a| known(a, None)).map(with_layer).collect();
    match (addresses.as_slice(), spots.len()) {
        ([], _) => return Found::NotRecognised(tr("geen webadres in de tekst", "no web address in the text").into()),
        (_, 1) => return Found::Recognised(spots.into_iter().next().unwrap()),
        (_, n) if n > 1 => return Found::Choose(spots),
        _ => {}
    }
    if addresses.len() > 1 {
        return Found::Choose(addresses.iter().filter(|a| by_address(a).is_none()).map(|a| Spot { technique: "", url: a.clone(), layer: None }).collect());
    }
    let address = &addresses[0];
    if let Some(service) = by_address(address) {
        return Found::Unsupported(service);
    }
    let asked = match key {
        Some((name, value)) => http::with_params(address, &[("f", "json".into()), (name, value.to_owned())]),
        None if address.contains('?') || !address.to_ascii_lowercase().contains("/rest/services") => address.clone(),
        None => format!("{address}?f=json"),
    };
    let fetched = match http::get_start(&asked, &[("Accept", "application/json, application/geo+json;q=0.9, text/html;q=0.5, */*;q=0.1")], 8 << 20) {
        Ok(fetched) => fetched,
        Err(error) if asks_key(&error, None) => return Found::NeedsKey(known(address, Some(&Answer { json: &Json::Null, text: "" })).map(with_layer)),
        Err(error) => return refused(redact(&error, key)),
    };
    let json: Option<Json> = serde_json::from_slice(&fetched.body).ok();
    if asks_key("", json.as_ref()) {
        return Found::NeedsKey(None);
    }
    let head = String::from_utf8_lossy(&fetched.body[..fetched.body.len().min(65_536)]);
    if let Some(spot) = known(address, Some(&Answer { json: json.as_ref().unwrap_or(&Json::Null), text: &head })) {
        return Found::Recognised(with_layer(spot));
    }
    if let Some(service) = by_answer(&fetched) {
        return Found::Unsupported(service);
    }
    if let Some(listing) = catalogue::dataset(address, json.as_ref(), &fetched.body) {
        return Found::Dataset(listing);
    }
    if head.contains("ExceptionReport") || head.contains("ServiceException") {
        let asked = http::with_params(address, &[("SERVICE", "WFS".into()), ("REQUEST", "GetCapabilities".into())]);
        if let Ok(capabilities) = http::get(&asked) {
            let text = String::from_utf8_lossy(&capabilities.body[..capabilities.body.len().min(65_536)]);
            if let Some(spot) = known(&asked, Some(&Answer { json: &Json::Null, text: &text })) {
                return Found::Recognised(with_layer(spot));
            }
        }
    }
    if fetched.content_type.contains("html") {
        let text = http::decode_text(fetched.body.clone());
        let linked: Vec<Spot> = clean(&text).0.iter().filter_map(|a| known(a, None)).collect();
        if !linked.is_empty() {
            return if linked.len() == 1 { Found::Recognised(linked.into_iter().next().unwrap()) } else { Found::Choose(linked) };
        }
        let lower = text.to_ascii_lowercase();
        if lower.contains("type=\"password\"") || lower.contains("login") && lower.contains("<form") {
            return Found::BrowserOnly;
        }
    }
    Found::NotRecognised(shown(&fetched))
}

fn redact(text: &str, key: Option<(&str, &str)>) -> String {
    match key {
        Some((_, value)) if !value.is_empty() => text.replace(&http::encode(value), "…").replace(value, "…"),
        _ => text.to_owned(),
    }
}
