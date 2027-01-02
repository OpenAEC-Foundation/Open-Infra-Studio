use std::io::Read;
use std::path::PathBuf;

use serde_json::Value as Json;

use crate::gis::http::{self, Caller};
use crate::gis::secret::Secret;
use crate::gis::web::addresses;
use crate::lang::tr;
use crate::sources::answers::Shape;
use crate::sources::portals::{self, Listing};
use crate::sources::fetch::Answer;
use crate::sources::catalogue::{self, Catalogue};
use crate::sources::{own_file, store, techniques};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Spot {
    pub technique: &'static str,
    pub url: String,
    pub layer: Option<String>,
    pub own: Option<PathBuf>,
    pub catalogue: Option<Catalogue>,
}

impl Spot {
    pub fn lists_collections(&self) -> bool {
        self.technique == "cog" && self.catalogue.is_none() && self.layer.is_none()
    }

    pub fn is_a_table_of_files(&self) -> bool {
        self.catalogue.as_ref().and_then(|list| list.find.first()).is_some_and(|step| step.shape == Some(Shape::Csv))
    }
}

impl From<Catalogue> for Spot {
    fn from(catalogue: Catalogue) -> Spot {
        Spot { technique: catalogue.technique, url: catalogue.url.clone(), layer: (catalogue.technique != "file").then(|| "file".to_owned()), own: None, catalogue: Some(catalogue) }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Found {
    Recognised(Spot),
    Choose(Vec<Spot>),
    Dataset(Listing),
    NeedsKey { spot: Option<Spot>, refusal: Option<String> },
    BrowserOnly,
    NotRecognised(String),
    Unreachable(String),
    Elsewhere(String),
    Closed(String),
    Refused(String),
    Missing(u16),
    Failed(u16),
}

impl Found {
    pub fn says(&self) -> String {
        match self {
            Found::Recognised(_) => tr("Herkend.", "Recognised.").into(),
            Found::Choose(spots) => format!("{}\n{}", if spots.iter().all(is_file) { tr("Kies een bestand", "Choose a file") } else { tr("Kies een dienst", "Choose a service") }, spots.iter().map(|spot| format!("ADDRESS={}", crate::civiel::api::quoted(&spot.url))).collect::<Vec<_>>().join("\n")),
            Found::Dataset(listing) => format!("{} {}", tr("Dit is een dataset in een portaal; GIS_FORM_FIND noemt wat ze aanbiedt:", "This is a dataset in a portal; GIS_FORM_FIND names what it offers:"), listing.entries.len()),
            Found::NeedsKey { refusal: Some(refusal), .. } => format!("{} {refusal}", Found::NeedsKey { spot: None, refusal: None }.says()),
            Found::NeedsKey { .. } => tr("Deze bron vraagt een sleutel. De gebruiker vult hem zelf in op het paneel Bronnen; hij komt niet in het formulier en niet in een opdracht.", "This source needs a key. The person fills it in on the Sources panel; it goes neither into the form nor into a command.").into(),
            Found::BrowserOnly => tr("Dit adres werkt alleen in een browser (inloggen of een cookie). Zoek bij de leverancier het adres van de dienst zelf.", "This address only works in a browser (a login or a cookie). Ask the supplier for the address of the service itself.").into(),
            Found::NotRecognised(got) => format!("{} {got}", tr("Niet herkend. Kopieer de directe downloadlink van de pagina of download het bestand en gebruik GIS_FORM_DRAFT ADDRESS=\"<pad>\". Ontvangen:", "Not recognised. Copy the direct download link from the page or download the file and use GIS_FORM_DRAFT ADDRESS=\"<path>\". Received:")),
            Found::Unreachable(error) => format!("{} {error}", tr("Het adres gaf geen antwoord. Controleer het adres en de verbinding:", "The address did not answer. Check the address and the connection:")),
            Found::Elsewhere(why) => why.clone(),
            Found::Closed(says) => format!("{} ({says}). {}", tr("Dit is een webpagina die een programma niet binnenlaat", "This is a web page that does not let a program read it"),
                tr("Zoek het adres van de kaartdienst zelf (met /rest/services/ of /collections erin), bijvoorbeeld in de catalogus van de leverancier.",
                   "Find the address of the map service itself (it contains /rest/services/ or /collections), for instance in the supplier's catalogue.")),
            Found::Refused(says) => format!("{} {says}", tr("De server weigert toegang. Vraag de leverancier naar de toegangsvoorwaarden.", "The server refused access. Ask the supplier about access requirements.")),
            Found::Missing(status) => format!("{} (HTTP {status}). {}", tr("Op dit adres staat niets", "There is nothing at this address"), tr("Controleer of je het hele adres hebt gekopieerd.", "Check that you copied the whole address.")),
            Found::Failed(status @ 400..=499) => format!("{} (HTTP {status}). {}", tr("De server begrijpt dit adres niet zoals het er staat", "The server does not understand this address as it stands"), tr("Geef het adres van de kaartdienst zelf, zonder wat er na het vraagteken staat, of kopieer het hele adres uit de documentatie van de leverancier.", "Give the address of the map service itself, without what follows the question mark, or copy the whole address from the supplier's documentation.")),
            Found::Failed(status) => format!("{} (HTTP {status}). {}", tr("De server gaf een fout", "The server answered with an error"), tr("Probeer het later opnieuw of vraag het de leverancier.", "Try again later, or ask the supplier.")),
        }
    }
}

pub fn decoded(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = (bytes[i] == b'%' && i + 2 < bytes.len()).then(|| text.get(i + 1..i + 3).and_then(|pair| u8::from_str_radix(pair, 16).ok())).flatten();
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
        if techniques::takes_the_whole_address(address) {
            continue;
        }
        let (path, query) = address.split_once('?').unwrap_or((address.as_str(), ""));
        let kept: Vec<&str> = query.split('&').filter(|kv| !kv.is_empty() && !kv.to_ascii_lowercase().starts_with("f=")).collect();
        *address = if kept.is_empty() { path.to_owned() } else { format!("{path}?{}", kept.join("&")) };
    }
    (found, layer)
}

fn key_the_panel_can_send() -> &'static str {
    tr("In dit adres staat een sleutel. Iedereen met je tekening zou die kunnen lezen, dus er is niets opgevraagd of toegevoegd. Haal de sleutel uit het adres en probeer het opnieuw. Vraagt de bron erom, vul hem dan in op het paneel Objecten.", "This address contains a key. Anyone with your drawing could read it, so nothing was requested or added. Take the key out of the address and try again. If the source asks for it, enter it in the Objects panel.")
}

fn key_only_in_the_address() -> &'static str {
    tr("In dit adres staat een sleutel of wachtwoord. Iedereen met je tekening zou die kunnen lezen, dus er is niets opgevraagd of toegevoegd. Download het bestand zelf en kies het hier, of vraag de aanbieder om een adres zonder sleutel.", "This address contains a key or password. Anyone with your drawing could read it, so nothing was requested or added. Download the file yourself and choose it here, or ask the provider for an address without a key.")
}

pub(super) fn key_in_the_address(address: &str) -> Option<&'static str> {
    http::lets_somebody_in(address).then(|| if http::lets_somebody_in(&http::without(address, KEY_NAME)) { key_only_in_the_address() } else { key_the_panel_can_send() })
}

pub(super) fn is_about_a_key_in_the_address(why: &str) -> bool {
    [key_the_panel_can_send(), key_only_in_the_address()].contains(&why)
}

pub(super) fn key_refused() -> &'static str {
    tr("De leverancier weigert de bewaarde sleutel. Controleer hem en vul hem opnieuw in op het paneel Objecten.", "The supplier refuses the saved key. Check it and enter it again on the Objects panel.")
}

fn refused(error: http::Error) -> Found {
    match error.status {
        _ if error.withheld => Found::Elsewhere(error.in_plain_words()),
        _ if error.is_closed_page() => Found::Closed(error.in_plain_words()),
        _ if error.is_refused() => Found::Refused(error.in_plain_words()),
        Some(code @ (404 | 410)) => Found::Missing(code),
        Some(code) => Found::Failed(code),
        None => Found::Unreachable(error.in_plain_words()),
    }
}

fn shown(caller: &Caller, fetched: &http::Fetched) -> String {
    let text = caller.clean(&http::decode_text(fetched.body.clone()));
    let title = text.to_ascii_lowercase().find("<title>").and_then(|i| text.get(i + 7..)).and_then(|t| t.split('<').next()).map(str::trim).filter(|t| !t.is_empty());
    let kind = if fetched.content_type.is_empty() { "?".to_owned() } else { fetched.content_type.split(';').next().unwrap_or("").to_owned() };
    match title {
        Some(title) => format!("{kind} «{}»", title.chars().take(80).collect::<String>()),
        None => format!("{kind}, {} bytes", fetched.body.len()),
    }
}

fn is_file(spot: &Spot) -> bool {
    matches!(spot.technique, "file" | "cog" | "points" | "parquet")
}

fn known(address: &str, answer: Option<&Answer>) -> Option<Spot> {
    techniques::recognisers().into_iter().find_map(|(name, technique)| technique.recognise(address, answer).map(|(url, layer)| Spot { technique: name, url, layer, own: None, ..Spot::default() }))
}

fn by_capabilities(caller: &Caller, address: &str) -> Option<Found> {
    let mut refusal = None;
    let spot = techniques::recognisers().into_iter().find_map(|(name, technique)| {
        let asked = http::with_params(address, &[("SERVICE", technique.capabilities()?.into()), ("REQUEST", "GetCapabilities".into())]);
        let fetched = caller.get(&asked, &[]).map_err(|error| if asks_for_a_key(&error) { refusal.get_or_insert(error.in_plain_words()); }).ok()?;
        let text = String::from_utf8_lossy(&fetched.body[..fetched.body.len().min(65_536)]);
        let (url, layer) = technique.recognise(address, Some(&Answer { json: &Json::Null, text: &text }))?;
        Some(Spot { technique: name, url, layer, own: None, ..Spot::default() })
    });
    spot.map(Found::Recognised).or(refusal.map(|refusal| Found::NeedsKey { spot: None, refusal: Some(refusal) }))
}

fn names_a_service(address: &str) -> bool {
    let path = address.split(['?', '#']).next().unwrap_or(address);
    let services: Vec<&str> = techniques::recognisers().into_iter().filter_map(|(_, technique)| technique.capabilities()).collect();
    path.split('/').skip(3).flat_map(|part| part.split(['_', '-', '.'])).any(|word| services.iter().any(|service| word.eq_ignore_ascii_case(service)))
}

fn describes_the_standard(link: &str) -> bool {
    let host = link.split('/').nth(2).unwrap_or_default();
    ["opengeospatial.org", "opengis.net", "ogc.org"].iter().any(|owner| host == *owner || host.ends_with(&format!(".{owner}")))
}

pub(super) fn asks_for_a_key(error: &http::Error) -> bool {
    error.is_locked() && !error.withheld && !error.is_closed_page()
}

pub fn technique_of(address: &str) -> Option<&'static str> {
    known(address, None).map(|spot| spot.technique)
}

pub const KEY_NAME: &str = "token";
pub(super) const ACCEPTED: &str = "application/json, application/geo+json;q=0.9, text/html;q=0.5, */*;q=0.1";

fn on_this_computer(path: PathBuf) -> Found {
    const HEAD: u64 = 1 << 16;
    let name = match own_file::name_of(&path) {
        Ok(name) => name,
        Err(why) => return Found::Elsewhere(why),
    };
    let mut head = Vec::new();
    if let Err(e) = std::fs::File::open(&path).and_then(|file| file.take(HEAD).read_to_end(&mut head)) {
        return Found::Elsewhere(format!("{name} · {e}"));
    }
    if let Some(why) = techniques::file::unsupported(&head, None) {
        return Found::Elsewhere(format!("{name} · {why}"));
    }
    let text = String::from_utf8_lossy(&head);
    let start = Answer { json: &Json::Null, text: &text };
    let spot = [None, Some(&start)].into_iter().flat_map(|answer| own_file::TECHNIQUES.map(|technique| (technique, answer))).find_map(|(technique, answer)| {
        let (url, layer) = techniques::find(technique).ok()?.recognise(&name, answer)?;
        Some(Spot { technique, url, layer, own: Some(path.clone()), ..Spot::default() })
    });
    spot.map_or_else(|| Found::Elsewhere(format!("{name} · {}", tr("Onbekend bestandsformaat. Kies bijvoorbeeld GeoPackage, GeoJSON of een shapefile in een zipbestand.", "Unknown file format. Choose a GeoPackage, GeoJSON or a zipped shapefile."))), Found::Recognised)
}

pub fn recognise(caller: &Caller, text: &str) -> Found {
    if let Some(path) = own_file::pointed_at(text) {
        return on_this_computer(path);
    }
    let (addresses, layer) = clean(text);
    let with_layer = |spot: Spot| Spot { layer: spot.layer.or_else(|| layer.clone()), ..spot };
    if let [address] = addresses.as_slice() {
        if techniques::xyz::is_vector_template(address) {
            return Found::Elsewhere(techniques::file::refusal(tr("vectortegels", "vector tiles")));
        }
    }
    let spots: Vec<Spot> = addresses.iter().filter_map(|a| known(a, None)).map(with_layer).collect();
    match (addresses.as_slice(), spots.len()) {
        ([], _) => return Found::Elsewhere(tr("Geen webadres of bestand gevonden. Geef voor een bestand het volledige pad.", "No web address or file found. For a file, give the full path.").into()),
        (_, 1) => {
            let spot = spots.into_iter().next().unwrap();
            return Found::Recognised(catalogue_behind(caller, text, &spot).map_or(spot, Spot::from));
        }
        (_, n) if n > 1 => return Found::Choose(spots),
        _ => {}
    }
    if addresses.len() > 1 {
        return Found::Choose(addresses.iter().map(|a| Spot { technique: "", url: a.clone(), layer: None, own: None, ..Spot::default() }).collect());
    }
    let address = &addresses[0];
    let without = asked(caller, address, None);
    let saved = matches!(without, Found::NeedsKey { .. }).then(|| store::key_at(address)).flatten();
    match saved.map_or(without, |key| asked(caller, address, Some(&key))) {
        Found::Recognised(spot) => Found::Recognised(with_layer(spot)),
        Found::NeedsKey { spot, refusal } => {
            store::ask_for_key(address);
            Found::NeedsKey { spot: spot.map(with_layer), refusal }
        }
        found => found,
    }
}

fn catalogue_behind(caller: &Caller, text: &str, spot: &Spot) -> Option<Catalogue> {
    let index = spot.url.split('?').next()?.to_ascii_lowercase().ends_with(".csv");
    if !index && spot.technique != "atom" && !techniques::may_list_files(spot.technique) {
        return None;
    }
    let address = addresses(text).into_iter().next()?;
    let address = address.split('#').next()?;
    let fetched = caller.get_start(address, &[("Accept", ACCEPTED)], 8 << 20).ok()?;
    if spot.technique == "atom" {
        return catalogue::linked_index(caller, &fetched.url, &http::decode_text(fetched.body));
    }
    if index {
        let text = http::decode_text(fetched.body);
        if text.lines().next().is_some_and(crate::gis::files::csv_with_coordinates) {
            return None;
        }
        let shape = Shape::of(&text)?;
        return catalogue::index(address, shape, &shape.rows(&text, &fetched.url).ok()?);
    }
    let json: Json = serde_json::from_slice(&fetched.body).ok()?;
    catalogue::read(caller, address, &json).filter(Catalogue::says_where_files_lie)
}

pub(super) fn may_still_be_a_service(error: &http::Error) -> bool {
    matches!(error.status, Some(400 | 405 | 406 | 422 | 500 | 501))
}

pub(super) fn list_of_files(address: &str, table: &str) -> Option<Catalogue> {
    if table.lines().next().is_some_and(crate::gis::files::csv_with_coordinates) {
        return None;
    }
    catalogue::index(address, Shape::Csv, &Shape::Csv.rows(table, address).ok()?)
}

pub(super) fn carrying(caller: &Caller, address: &str, key: Option<&str>) -> Caller {
    caller.with_key(key.map(|k| http::Credential {
        name: KEY_NAME.into(),
        secret: Secret::new(k),
        in_query: true,
        origins: http::origin(address).into_iter().collect(),
    }))
}

fn asked(caller: &Caller, address: &str, key: Option<&str>) -> Found {
    let caller = carrying(caller, address, key);
    let asked = match key {
        Some(_) => http::with_params(address, &[("f", "json".into())]),
        None if address.contains('?') || !address.to_ascii_lowercase().contains("/rest/services") => address.to_owned(),
        None => format!("{address}?f=json"),
    };
    let fetched = match caller.get_start(&asked, &[("Accept", ACCEPTED)], 8 << 20) {
        Ok(fetched) => fetched,
        Err(error) if asks_for_a_key(&error) => return Found::NeedsKey { spot: known(address, Some(&Answer { json: &Json::Null, text: "" })), refusal: Some(error.in_plain_words()) },
        Err(error) if may_still_be_a_service(&error) => {
            return by_capabilities(&caller, address).unwrap_or_else(|| refused(error));
        }
        Err(error) => return refused(error),
    };
    let json: Option<Json> = serde_json::from_slice(&fetched.body).ok();
    if let Some(why) = techniques::file::unsupported(&fetched.body, json.as_ref()) {
        return Found::Elsewhere(why);
    }
    if matches!(json.as_ref().and_then(|j| j["error"]["code"].as_i64()), Some(401 | 403 | 498 | 499)) {
        return Found::NeedsKey { spot: None, refusal: None };
    }
    let head = String::from_utf8_lossy(&fetched.body[..fetched.body.len().min(65_536)]);
    let whole = http::decode_text(fetched.body.clone());
    let shape = json.is_none().then(|| Shape::of(&whole)).flatten();
    let catalogue = json.as_ref().and_then(|json| catalogue::read(&caller, address, json));
    if let Some(catalogue) = catalogue.as_ref().filter(|found| found.says_where_files_lie()) {
        return Found::Recognised(catalogue.clone().into());
    }
    if let Some(spot) = known(address, Some(&Answer { json: json.as_ref().unwrap_or(&Json::Null), text: &head })) {
        if spot.technique == "atom" {
            if let Some(found) = catalogue::linked_index(&caller, &fetched.url, &whole) {
                return Found::Recognised(found.into());
            }
        }
        return Found::Recognised(spot);
    }
    if let Some(listing) = portals::dataset(&caller, address, &Answer { json: json.as_ref().unwrap_or(&Json::Null), text: &whole }) {
        return Found::Dataset(listing);
    }
    if let Some(catalogue) = catalogue {
        return Found::Recognised(catalogue.into());
    }
    if head.contains("ExceptionReport") || head.contains("ServiceException") {
        if let Some(found) = by_capabilities(&caller, address) {
            return found;
        }
    }
    if fetched.content_type.contains("html") || shape == Some(Shape::Html) {
        if names_a_service(address) {
            if let Some(found) = by_capabilities(&caller, address) {
                return found;
            }
        }
        let safe = |url: &str| {
            caller.to_be_kept(url) == url && !http::lets_somebody_in(url)
        };
        let links = clean(&whole.replace("&amp;", "&")).0;
        let linked: Vec<Spot> = links.iter().filter(|link| !describes_the_standard(link) && safe(link)).filter_map(|a| known(a, None)).collect();
        if linked.iter().any(|spot| !is_file(spot)) {
            return choose(linked);
        }
        let mut rows = Shape::Html.rows(&whole, &fetched.url);
        if let Ok(Json::Array(files)) = &mut rows {
            let mut seen = std::collections::HashSet::new();
            files.retain(|row| seen.insert(row["href"].clone()));
        }
        let index = rows.as_ref().ok().and_then(|rows| catalogue::index(address, Shape::Html, rows));
        if let Some(found) = index.as_ref().filter(|found| found.says_where_files_lie() || found.technique == "cog") {
            return Found::Recognised(found.clone().into());
        }
        let lower = whole.to_ascii_lowercase();
        let buttons = if lower.contains("onclick") || lower.contains("javascript:") {
            crate::gis::web::file_buttons(&whole, &fetched.url)
        } else { Vec::new() };
        let anchors = rows.as_ref().ok().and_then(Json::as_array).into_iter().flatten().filter_map(|row| row["href"].as_str());
        let mut seen = std::collections::HashSet::new();
        let choices: Vec<_> = anchors.chain(buttons.iter().map(|link| link.href.as_str()))
            .filter(|url| safe(url)).filter_map(|url| known(url, None)).filter(is_file)
            .chain(linked).filter(|spot| seen.insert(spot.url.clone())).collect();
        if !choices.is_empty() {
            return Found::Choose(choices);
        }
        if let Some(found) = index {
            return Found::Recognised(found.into());
        }
        if lower.contains("type=\"password\"") || lower.contains("login") && lower.contains("<form") {
            return Found::BrowserOnly;
        }
        if let Err(why) = rows {
            return Found::NotRecognised(caller.clean(&why));
        }
    } else if let Some(shape) = shape {
        if let Some(found) = shape.rows(&whole, &fetched.url).ok().and_then(|rows| catalogue::index(address, shape, &rows)) {
            return Found::Recognised(found.into());
        }
        if shape == Shape::Csv {
            return Found::Recognised(Spot { technique: "file", url: address.to_owned(), ..Spot::default() });
        }
    }
    Found::NotRecognised(shown(&caller, &fetched))
}

fn choose(mut linked: Vec<Spot>) -> Found {
    if linked.len() == 1 { Found::Recognised(linked.remove(0)) } else { Found::Choose(linked) }
}
