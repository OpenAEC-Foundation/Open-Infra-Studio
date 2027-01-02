use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::Value as Json;

use crate::gis::crs::{self, Transformer};
use crate::gis::http;
use crate::gis::site::envelope;
use crate::lang::tr;
use crate::sources::answers::Shape;
use crate::sources::fetch::{kept, passes, Area, End, Fault, Server};
use crate::sources::form::{AxisOrder, Delivery, FieldMap, Filter, Form, Layer, Limits, Op, Problem, Step};
use crate::sources::{meaning, people};
use crate::sources::techniques::area_in_address::{at, choices, complaint, filled, holds, is_of_the_area, names_an_area, unreadable_area, Written, LONLAT};
use crate::sources::techniques::file::{bounds, short};

const MOST: usize = 400;
const MOST_IN_A_CATALOGUE: usize = 20_000;
const ROWS: u64 = 5000;
const MOST_PAGES: usize = 100;
const EVERYWHERE: [f64; 4] = [f64::NEG_INFINITY, f64::NEG_INFINITY, f64::INFINITY, f64::INFINITY];
const READY_WITHIN: Duration = Duration::from_secs(120);
const FIRST_PAUSE: Duration = Duration::from_secs(5);
const LONGEST_PAUSE: Duration = Duration::from_secs(30);
const FRESH: Duration = Duration::from_secs(10);

pub type Asset = BTreeMap<String, Json>;

#[derive(Clone, Default, PartialEq, Deserialize, Serialize)]
pub struct Found {
    pub url: String,
    pub extent: Option<[f64; 4]>,
    pub crs: Option<String>,
    newest: String,
    #[serde(default)]
    margin: [f64; 2],
    row: Json,
    #[serde(skip)]
    filed: Option<String>,
    #[serde(skip)]
    pub otherwise: Vec<(String, String)>,
    #[serde(skip)]
    pub square: Option<[f64; 4]>,
}

impl Found {
    pub fn at(url: String, otherwise: Vec<(String, String)>) -> Found {
        Found { url, otherwise, ..Found::default() }
    }

    pub fn filling(self, square: [f64; 4]) -> Found {
        Found { square: Some(square), ..self }
    }

    pub fn dated(&self) -> &str {
        &self.newest
    }

    fn after(&self, before: &Found) -> Found {
        Found {
            extent: self.extent.or(before.extent),
            margin: if self.extent.is_some() { self.margin } else { before.margin },
            crs: self.crs.clone().or_else(|| before.crs.clone()),
            newest: if self.newest.is_empty() { before.newest.clone() } else { self.newest.clone() },
            ..self.clone()
        }
    }

    fn overlaps(&self, other: &Found, area: [f64; 4]) -> bool {
        let a = self.extent.unwrap_or(EVERYWHERE);
        let b = other.extent.unwrap_or(EVERYWHERE);
        (0..2).all(|i| {
            let from = a[i].max(b[i]);
            let to = a[i + 2].min(b[i + 2]);
            from.max(area[i]) < to.min(area[i + 2]) && to - from > self.margin[i] + other.margin[i]
        })
    }

    fn touches(&self, b: [f64; 4]) -> bool {
        self.extent.is_none_or(|e| crate::sources::fetch::meets(e, b))
    }
}

#[derive(Default, Deserialize, Serialize)]
struct Seen {
    #[serde(skip)]
    around: Vec<[f64; 4]>,
    rows: Vec<Found>,
}

struct Look {
    named: String,
    step: Step,
    item: Option<Asset>,
    row_is_asked_from: bool,
}

pub struct Finder {
    crs: String,
    looks: Vec<Look>,
    seen: HashMap<(usize, String), Seen>,
    edition: Option<String>,
    signed_at: Option<Instant>,
}

pub(super) struct Patience {
    since: Instant,
    pause: Duration,
}

impl Patience {
    pub fn new() -> Patience {
        Patience { since: Instant::now(), pause: FIRST_PAUSE }
    }

    pub fn for_the_file(form: &Form) -> Option<Patience> {
        form.find.last().is_some_and(|step| step.wait).then(Patience::new)
    }

    pub fn waits(&mut self, server: &Server, come_back: Option<Duration>) -> Result<bool, Fault> {
        let next = come_back.unwrap_or(self.pause).max(Duration::from_secs(1));
        if next > READY_WITHIN.saturating_sub(self.since.elapsed()) {
            return Ok(false);
        }
        server.tell(format!("{} · {}…", server.form.called(crate::sources::draft::language()), tr("de leverancier zet het bestand klaar", "the supplier is preparing the file")));
        server.wait(next)?;
        self.pause = (self.pause * 2).min(LONGEST_PAUSE);
        Ok(true)
    }
}

pub(super) fn is_not_there_yet(fault: &Fault) -> bool {
    matches!(fault, Fault::Answered { status: 404 | 425, .. } | Fault::Answered { status: 429 | 503, wait: Some(_), .. })
}

fn without_signed_links(row: &Json) -> Json {
    match row {
        Json::String(text) if http::is_signed(text) => Json::Null,
        Json::Array(items) => items.iter().map(without_signed_links).collect(),
        Json::Object(fields) => fields.iter().map(|(name, value)| (name.clone(), without_signed_links(value))).collect(),
        plain => plain.clone(),
    }
}

fn contains(outer: [f64; 4], b: [f64; 4]) -> bool {
    outer[0] <= b[0] && outer[1] <= b[1] && outer[2] >= b[2] && outer[3] >= b[3]
}

fn around(b: [f64; 4]) -> [f64; 4] {
    let (w, h) = (b[2] - b[0], b[3] - b[1]);
    [b[0] - w, b[1] - h, b[2] + w, b[3] + h]
}

fn value<'j>(row: &'j Json, path: &str) -> Option<&'j Json> {
    row.get(path).or_else(|| at(row, path))
}

pub(super) fn text(row: &Json, path: &str) -> Option<String> {
    value(row, path).and_then(meaning::text).filter(|text| !text.trim().is_empty())
}

fn in_an_address(row: &Json, field: &str) -> Option<String> {
    text(row, field).map(|text| http::encode(text.trim()).replace("%2F", "/"))
}

fn from_fields(template: &str, row: &Json) -> Option<String> {
    let absent = std::cell::Cell::new(false);
    let address = filled(template, &|hole| {
        let value = in_an_address(row, &hole.written());
        absent.set(absent.get() || value.is_none());
        value
    });
    (!absent.get()).then_some(address)
}

fn fields_of(row: &Json) -> String {
    match row {
        Json::Object(fields) => fields.keys().take(30).cloned().map(people::quoted).collect::<Vec<_>>().join(", "),
        Json::Array(rows) => rows.first().map(fields_of).unwrap_or_default(),
        _ => String::new(),
    }
}

pub(super) fn extent_in(row: &Json, path: &str) -> Option<[f64; 4]> {
    if path.contains(',') {
        let sides: Vec<f64> = path.split(',').map(|side| value(row, side.trim()).and_then(meaning::number)).collect::<Option<_>>()?;
        return sides.try_into().ok();
    }
    let said = value(row, path)?;
    if said.is_object() {
        return bounds(said);
    }
    if let Some(text) = said.as_str() {
        if let Some(shape) = crate::sources::techniques::file::shape_in_words(text) {
            return bounds(&shape);
        }
        let sides: Vec<f64> = text.trim_matches(['[', ']']).split(|c: char| c.is_whitespace() || c == ',').filter(|word| !word.is_empty()).map(str::parse).collect::<Result<_, _>>().ok()?;
        return sides_of(&sides);
    }
    let sides = said.as_array()?;
    if sides.first().is_some_and(Json::is_array) {
        return extent_in(&sides[0], ".");
    }
    let sides: Vec<f64> = sides.iter().filter_map(meaning::number).collect();
    sides_of(&sides)
}

fn sides_of(sides: &[f64]) -> Option<[f64; 4]> {
    match *sides {
        [west, south, east, north] | [west, south, _, east, north, _] => Some([west, south, east, north]),
        _ => None,
    }
}

fn tiff_named(url: &str) -> bool {
    let path = url.split('?').next().unwrap_or(url).to_ascii_lowercase();
    path.ends_with(".tif") || path.ends_with(".tiff")
}

fn is_wanted(asset: &Json, choice: &Asset) -> bool {
    let media = asset["type"].as_str().unwrap_or_default().to_ascii_lowercase();
    let tiff = media.contains("tiff") || asset["href"].as_str().is_some_and(tiff_named);
    tiff && choice.iter().filter(|(key, _)| key.as_str() != "key").all(|(key, wanted)| match (asset.get(key), wanted) {
        (Some(said), Json::Number(number)) => said.as_f64().zip(number.as_f64()).is_some_and(|(a, b)| (a - b).abs() < 1e-9),
        (said, wanted) => said == Some(wanted),
    })
}

fn chosen<'a>(item: &'a Json, choice: &Asset) -> Option<&'a str> {
    let assets = item["assets"].as_object()?;
    let found = match choice.get("key").and_then(Json::as_str) {
        Some(key) => assets.get(key),
        None => assets.values().find(|asset| is_wanted(asset, choice)),
    };
    found?["href"].as_str()
}

fn when(item: &Json) -> String {
    let said = &item["properties"];
    text(said, "datetime").or_else(|| text(said, "end_datetime")).unwrap_or_default()
}

#[derive(Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum SheetOrder {
    #[default]
    AsListed,
    ByDate,
    UndatedLast,
}

impl SheetOrder {
    pub(super) fn note(self) -> Option<String> {
        match self {
            Self::AsListed => None,
            Self::ByDate => Some(tr("De nieuwste bladen liggen bovenaan, met de einddatum voor een periode.", "The newest sheets come first, using the end date for a period.").to_owned()),
            Self::UndatedLast => Some(tr("Bladen zonder leesbare datum komen na de gedateerde bladen, in de volgorde van de leverancier.", "Sheets without a readable date come after dated sheets, in the supplier’s order.").to_owned()),
        }
    }
}

fn projected(b: [f64; 4], through: &Transformer) -> Option<([f64; 4], [f64; 2])> {
    let extent = envelope(b, through).ok()?;
    let corner = through.probe([b[0], b[1]]).ok()?;
    let along = [through.probe([b[0], b[3]]).ok()?, through.probe([b[2], b[1]]).ok()?];
    let margin = [0, 1].map(|i| {
        let size = extent[i + 2] - extent[i];
        let skew = (corner[i] - along[i][i]).abs();
        (skew + size * 1e-5).min(size * 0.25)
    });
    Some((extent, margin))
}

fn order_dates(found: &mut [Found], area: [f64; 4]) -> Option<SheetOrder> {
    let mut formats = [true, true];
    let dates: Vec<_> = found.iter().map(|file| {
        let [day, month] = crate::things::moment::list_date(file.dated());
        if day.is_some() || month.is_some() {
            formats[0] &= day.is_some();
            formats[1] &= month.is_some();
        }
        match (day, month) {
            (Some(day), Some(month)) => [day, month],
            (Some(one), None) | (None, Some(one)) => [one.clone(), one],
            _ => Default::default(),
        }
    }).collect();
    let first = usize::from(formats == [false, true]);
    let mut order = SheetOrder::AsListed;
    for (i, file) in found.iter().enumerate() {
        if dates[i][first].is_empty() {
            order = SheetOrder::UndatedLast;
            continue;
        }
        for j in 0..i {
            if dates[j][first].is_empty() || !file.overlaps(&found[j], area) { continue }
            let compare = |at: usize| dates[i][at].cmp(&dates[j][at]);
            if formats[0] == formats[1] && compare(0) != compare(1) { return None }
            if compare(first) != file.dated().cmp(found[j].dated()) { order = order.max(SheetOrder::ByDate); }
        }
    }
    for (file, mut date) in found.iter_mut().zip(dates) {
        file.newest = std::mem::take(&mut date[first]);
    }
    Some(order)
}

fn too_many(count: usize) -> Fault {
    Fault::Failed(format!("{count} {}", tr("bestanden is te veel voor één keer", "files is too many at once")))
}

fn crs_named(by: &FieldMap<String>, row: &Json) -> Result<String, Fault> {
    let word = text(row, &by.field).unwrap_or_default();
    meaning::listed(&by.map, &word).cloned().ok_or_else(|| Fault::Failed(format!("find[].link_crs · {} «{word}» · {}", by.field, tr("staat niet in map; zet het erbij, of laat die bestanden weg met find[].where", "is not in map; add it, or leave those files out with find[].where"))))
}

impl Step {
    fn system(&self) -> &str {
        self.crs.as_deref().unwrap_or(LONLAT)
    }

    fn asks_per_area(&self) -> bool {
        self.ask.as_deref().is_some_and(names_an_area)
    }

    fn depends_on_the_area(&self) -> bool {
        self.technique.is_some() || self.extent.is_some() || self.asks_per_area()
    }

    fn index(&self, form: &Form, url: &str) -> Form {
        Form {
            url: url.to_owned(),
            technique: self.technique.clone().unwrap_or_default(),
            layers: if self.layers.is_empty() { vec![Layer::default()] } else { self.layers.iter().map(|name| Layer { name: name.clone(), ..Layer::default() }).collect() },
            filter: self.only.clone(),
            crs: self.crs.clone(),
            request_crs: None,
            axis_order: AxisOrder::Auto,
            delivery: Delivery::Objects,
            limits: Limits { max_pixels: None, ..form.limits.clone() },
            alternatives: Vec::new(),
            meaning: None,
            tiles: None,
            find: Vec::new(),
            answer: None,
            csv_columns: None,
            catalogue: None,
            encoding: None,
            cell: None,
            ..form.clone()
        }
    }
}

impl Look {
    fn says(&self, key: &str, what: impl std::fmt::Display) -> Fault {
        Fault::Failed(format!("find[].{key} · {what}"))
    }

    fn name_signed_files(&self, server: &Server, asked: &str, found: &mut [Found]) {
        let asked = server.caller().filed_under(asked);
        let mut taken = HashSet::new();
        for row in found {
            row.filed = row.filed.take().map(|which| {
                let name = format!("{}#{asked}#{which}", self.named);
                if taken.insert(name.clone()) { name } else { format!("{name}#{}", short(&row.url)) }
            });
        }
    }

    fn address(&self, before: &Found, b: [f64; 4], own: &str, form: &Form) -> Result<String, Fault> {
        let Some(ask) = &self.step.ask else { return Ok(before.url.clone()) };
        let system = self.step.system();
        let there = match self.step.asks_per_area() {
            true => {
                crs::ensure(own)?;
                crs::ensure(system)?;
                envelope(b, &Transformer::new(own, system)?)?
            }
            false => b,
        };
        let written = Written { geographic: crs::is_geographic(system), metres: crs::metres_per_unit(system).unwrap_or(1.0) };
        let absent = std::cell::RefCell::new(None);
        let address = filled(ask, &|hole| {
            let value = if is_of_the_area(ask, hole) { written.area(ask, hole, there) } else { in_an_address(&before.row, &hole.written()) };
            if value.is_none() {
                absent.borrow_mut().get_or_insert(hole.written());
            }
            value
        });
        if let Some(field) = absent.into_inner() {
            return Err(self.says("ask", format!("{{{field}}} · {} {}", tr("de stap ervoor levert dit veld niet; de velden zijn", "the step before does not deliver this field; the fields are"), fields_of(&before.row))));
        }
        http::joined(&form.url, &address).ok_or_else(|| self.says("ask", format!("«{ask}» · {}", tr("geen leesbaar adres", "not a readable address"))))
    }

    fn link(&self, row: &Json, base: &str) -> Option<String> {
        let written = match &self.item {
            Some(asset) => chosen(row, asset)?.to_owned(),
            None if self.step.link.contains('{') => from_fields(&self.step.link, row)?,
            None => text(row, &self.step.link)?,
        };
        http::joined(base, written.trim())
    }

    fn found(&self, row: &Json, base: &str, bounds: Option<([f64; 4], [f64; 2])>, is_one_of_many: bool) -> Result<Option<Found>, Fault> {
        let (extent, margin) = bounds.unzip();
        let margin = margin.unwrap_or_default();
        let Some(url) = self.link(row, base) else { return Ok(None) };
        let newest = match &self.item {
            Some(_) => when(row),
            None => match self.step.newest.as_deref() {
                Some("after") if self.step.shape == Some(Shape::Html) => text(row, "date").unwrap_or_default(),
                Some(field) => text(row, field).unwrap_or_default(),
                None => String::new(),
            },
        };
        let crs = self.step.link_crs.as_ref().map(|by| crs_named(by, row)).transpose()?;
        let filed = http::is_signed(&url).then(|| {
            if is_one_of_many { format!("{}#{}", http::without_the_signature(&url), short(&format!("{extent:?}{}", without_signed_links(row)))) } else { String::new() }
        });
        Ok(Some(Found { url, extent, margin, crs, newest, filed, row: if self.row_is_asked_from { row.clone() } else { Json::Null }, otherwise: Vec::new(), square: None }))
    }

    fn in_answer(&self, json: &Json, base: &str, own: &str, unlinked: &mut Option<Fault>) -> Result<Vec<Found>, Fault> {
        let objects = match self.step.rows.as_deref().map(|path| (path, at(json, path))) {
            None => json,
            Some((_, Some(rows))) => rows,
            Some(_) if self.step.wait => return Ok(Vec::new()),
            Some((path, None)) => {
                let said = complaint(json).map(|said| format!(" · {} {said}", tr("de dienst zegt:", "the service says:"))).unwrap_or_default();
                return Err(self.says("rows", format!("«{path}» · {} {}{said}", tr("staat niet in het antwoord; het bevat", "is not in the answer; it holds"), fields_of(json))));
            }
        };
        let is_a_list = objects.is_array();
        let objects = match objects {
            Json::Array(objects) => objects.as_slice(),
            Json::Null => &[],
            one => std::slice::from_ref(one),
        };
        let passing: Vec<&Json> = objects.iter().filter(|row| self.step.only.iter().all(|filter| passes(filter, value(row, &filter.field).unwrap_or(&Json::Null)))).collect();
        if let (Some(filter), true, false) = (self.step.only.first(), passing.is_empty(), objects.is_empty() || self.step.wait || self.step.depends_on_the_area()) {
            let named: BTreeSet<String> = objects.iter().filter_map(|row| text(row, &filter.field)).collect();
            let named = if named.is_empty() { fields_of(json) } else { named.into_iter().take(20).map(|word| word.chars().take(80).collect::<String>()).collect::<Vec<_>>().join(", ") };
            return Err(self.says("where", format!("{} · {} {named}", filter.field, tr("geen rij voldoet; er staat", "no row fits; it says"))));
        }
        let through = self.step.extent.as_ref().map(|_| Transformer::new(self.step.system(), own)).transpose()?;
        let mut found = Vec::new();
        for row in &passing {
            let extent = match self.step.extent.as_deref().zip(through.as_ref()) {
                Some((path, through)) => match extent_in(row, path) {
                    Some(extent) => match projected(extent, through) {
                        Some(sheet) => Some(sheet),
                        None => continue,
                    },
                    None if self.item.is_some() => continue,
                    None => return Err(self.says("extent", format!("«{path}» · {} {}", tr("geen west, zuid, oost, noord en geen vlak; een rij bevat", "no west, south, east, north and no outline; a row holds"), fields_of(row)))),
                },
                None => None,
            };
            match self.found(row, base, extent, is_a_list)? {
                Some(sheet) => found.push(sheet),
                None if self.item.is_none() => {
                    unlinked.get_or_insert_with(|| self.no_link(row));
                }
                None => {}
            }
        }
        match unlinked.take_if(|_| found.is_empty() && !self.step.wait && self.step.extent.is_none()) {
            Some(no_link) => Err(no_link),
            None => Ok(found),
        }
    }

    fn no_link(&self, row: &Json) -> Fault {
        let says = match choices(row, &self.step.link).filter(|(_, said)| !said.is_empty()) {
            Some((key, said)) => format!("{} {key}: {said}", tr("geen enkele rij noemt zo een adres; er staat bij", "no row names an address that way; it says at")),
            None => format!("{} {}", tr("geen enkele rij noemt zo een adres; de velden zijn", "no row names an address that way; the fields are"), fields_of(row)),
        };
        self.says("link", format!("«{}» · {says}", self.step.link))
    }

    fn answer(&self, fetched: http::Fetched) -> Result<Json, Fault> {
        if self.step.shape != Some(Shape::Html) {
            if let Some(page) = fetched.web_page() {
                let links = tr("voor een lijst met links gebruik", "for a list of links use");
                return Err(Fault::Page(format!("{} «{page}» · {links} {}", tr("webpagina", "web page"), serde_json::json!({"as": "html"}))));
            }
        }
        if let Some(shape) = self.step.shape {
            return shape.rows(&http::decode_text(fetched.body), &fetched.url).map_err(|why| self.says("as", why));
        }
        serde_json::from_slice(&fetched.body).map_err(|error| {
            match Shape::of(&http::decode_text(fetched.body)) {
                Some(shape) => self.says("as", format!("{} {}", tr("geen JSON, probeer", "not JSON, try"), serde_json::json!({"as": shape}))),
                None => self.says("as", format!("{} ({error})", tr("geen leesbare JSON", "no readable JSON"))),
            }
        })
    }

    fn pages(&self, server: &Server, address: &str, own: &str) -> Result<(Vec<Found>, Option<String>), Fault> {
        let mut found = Vec::new();
        let mut url = address.to_owned();
        let mut asked = HashSet::new();
        let mut edition = None;
        let mut patience = Patience::new();
        let mut unlinked = None;
        loop {
            let (json, base, come_back) = match server.get(&url) {
                Ok(fetched) => {
                    let come_back = fetched.retry_after;
                    let says_nothing_yet = self.step.wait && (fetched.status == 202 || fetched.body.trim_ascii().is_empty());
                    let base = fetched.url.clone();
                    match self.answer(fetched) {
                        Err(_) if says_nothing_yet => (Json::Null, base, come_back),
                        json => (json?, base, come_back),
                    }
                }
                Err(fault) if self.step.wait && found.is_empty() && is_not_there_yet(&fault) && patience.waits(server, fault.come_back())? => continue,
                Err(fault) => return Err(fault),
            };
            let come_back = come_back.map(Duration::from_secs);
            if json["stac_version"].is_string() && asked.is_empty() {
                edition = Some(format!("{url}|{}|{}", json["updated"].as_str().unwrap_or_default(), json["links"].as_array().map_or(0, Vec::len)));
            }
            let here = self.in_answer(&json, &base, own, &mut unlinked)?;
            if self.step.wait && here.is_empty() && found.is_empty() {
                if !patience.waits(server, come_back)? {
                    return Err(self.not_ready(&json, come_back));
                }
                server.forget(&url);
                continue;
            }
            found.extend(here);
            asked.insert(url.clone());
            let next = self.step.next.as_ref().and_then(|path| {
                if path.contains('{') { from_fields(path, &json) } else { text(&json, path) }
            }).and_then(|next| http::joined(&base, &next));
            url = match next {
                Some(next) if asked.contains(&next) => return Err(self.says("next", tr("de dienst noemt steeds dezelfde volgende pagina", "the service keeps naming the same next page"))),
                Some(_) if found.len() > MOST && self.step.depends_on_the_area() => return Err(too_many(found.len())),
                Some(_) if asked.len() == MOST_PAGES => return Err(self.says("next", format!("{MOST_PAGES} {}", tr("pagina's, en er komen er nog meer; kies een kleiner gebied", "pages, and more are to come; choose a smaller area")))),
                Some(next) => next,
                None => return unlinked.filter(|_| found.is_empty()).map_or(Ok((found, edition)), Err),
            };
        }
    }

    fn not_ready(&self, json: &Json, come_back: Option<Duration>) -> Fault {
        let later = come_back.map(|span| format!(" {} {} s.", tr("De leverancier vraagt om terug te komen na", "The supplier asks to come back after"), span.as_secs())).unwrap_or_default();
        let said = complaint(json).map(|said| format!(" {} {said}.", tr("De dienst zegt:", "The service says:"))).unwrap_or_default();
        let holds = if json.is_null() { String::new() } else { format!(" {} {}", tr("Het antwoord bevat", "The answer holds"), fields_of(json)) };
        self.says("wait", format!("«{}» · {}{later}{said}{holds}", self.step.link, tr("de leverancier heeft het bestand nog niet klaar; probeer het later opnieuw.", "the supplier does not have the file ready yet; try again later.")))
    }

    fn sheets(&self, server: &Server, address: &str, own: &str, wide: [f64; 4]) -> Result<Vec<Found>, Fault> {
        let form = self.step.index(server.form, address);
        let mut found = Vec::new();
        let mut unlinked = None;
        for layer in &form.layers {
            let index = server.beside(&form, layer, Area { crs: own.to_owned(), bbox: wide });
            let mut session = index.open()?;
            for b in index.boxes(form.crs.as_deref().unwrap_or(session.area_crs()))? {
                let part = session.fetch(b, ROWS);
                match part.end {
                    End::All => {}
                    End::Cancelled => return Err(Fault::Cancelled),
                    End::Failed(fault) => return Err(fault),
                    End::Capped | End::Repeated => return Err(too_many(part.features.len())),
                }
                let through = Transformer::new(form.crs.as_deref().unwrap_or(session.crs()), own)?;
                for row in part.features.iter().filter(|row| kept(&form, &layer.name, row)) {
                    let outline = bounds(&row["geometry"]).map(|e| if session.north_first() { [e[1], e[0], e[3], e[2]] } else { e });
                    let Some(extent) = outline.and_then(|e| projected(e, &through)) else { continue };
                    match self.found(&row["properties"], address, Some(extent), true)? {
                        Some(sheet) => found.push(sheet),
                        None => unlinked = Some(self.no_link(&row["properties"])),
                    }
                }
            }
            server.heard_from(&index);
        }
        unlinked.filter(|_| found.is_empty()).map_or(Ok(found), Err)
    }
}

impl Finder {
    fn of(crs: &str, form: &str, steps: impl IntoIterator<Item = (Step, Option<Asset>)>) -> Finder {
        let mut looks: Vec<Look> = steps.into_iter().enumerate().map(|(n, (step, item))| Look { named: format!("{form}#{n}"), step, item, row_is_asked_from: false }).collect();
        for before in 1..looks.len() {
            looks[before - 1].row_is_asked_from = looks[before].step.ask.is_some();
        }
        Finder { crs: crs::normalize(crs), looks, seen: HashMap::new(), edition: None, signed_at: None }
    }

    pub fn stated(form: &Form, crs: &str) -> Finder {
        Finder::of(crs, &form.id, form.find.iter().map(|step| (step.clone(), None)))
    }

    pub fn of_items(items: &str, asset: &Asset, crs: &str) -> Finder {
        let ask = format!("{}&bbox={{west}}%2C{{south}}%2C{{east}}%2C{{north}}", http::with_params(items, &[("limit", "100".into())]));
        Finder::of(crs, "", [(Step { ask: Some(ask), rows: Some("features".into()), next: Some("links[rel=next].href".into()), ..Step::default() }, Some(asset.clone()))])
    }

    pub fn of_a_catalogue(asset: &Asset, crs: &str) -> Finder {
        let only = vec![Filter { field: "rel".into(), op: Op::Equal, value: Some("item".into()) }];
        let items = Step { rows: Some("links".into()), only, link: "href".into(), ..Step::default() };
        Finder::of(crs, "", [(items, None), (Step { extent: Some("bbox".into()), ..Step::default() }, Some(asset.clone()))])
    }

    pub fn depends_on_the_area(&self) -> bool {
        self.looks.iter().any(|look| look.step.depends_on_the_area())
    }

    fn kept_edition(&self, at: usize) -> Option<std::path::PathBuf> {
        let edition = self.edition.as_ref().filter(|_| at > 0)?;
        let look = &self.looks[at];
        let lasts = look.step.technique.is_none() && !look.step.asks_per_area() && !look.step.wait;
        lasts.then(|| {
            let asked = serde_json::to_string(&(edition, &self.crs, &look.step, &look.item)).unwrap_or_default();
            crate::gis::servers::config_dir().join("catalogues").join(format!("{}.json", short(&asked)))
        })
    }

    fn look(&mut self, server: &Server, at: usize, addresses: &[String], b: [f64; 4]) -> Result<(), Fault> {
        let mut unseen: Vec<String> = addresses.iter().filter(|address| !self.seen.get(&(at, (*address).clone())).is_some_and(|seen| seen.around.iter().any(|around| contains(*around, b)))).cloned().collect();
        unseen.dedup();
        let kept_as = self.kept_edition(at);
        if let Some(known) = kept_as.as_ref().filter(|_| !unseen.is_empty()).and_then(|file| std::fs::read(file).ok()).and_then(|text| serde_json::from_slice::<BTreeMap<String, Vec<Found>>>(&text).ok()) {
            self.seen.extend(known.into_iter().map(|(address, rows)| ((at, address), Seen { around: vec![EVERYWHERE], rows })));
            unseen.retain(|address| !self.seen.contains_key(&(at, address.clone())));
        }
        if unseen.is_empty() {
            return Ok(());
        }
        if unseen.len() > if self.edition.is_some() { MOST_IN_A_CATALOGUE } else { MOST } {
            return Err(too_many(unseen.len()));
        }
        let look = &self.looks[at];
        self.signed_at.get_or_insert_with(Instant::now);
        if look.step.technique.is_some() {
            for address in unseen {
                let wide = around(b);
                let mut sheets = look.sheets(server, &address, &self.crs, wide)?;
                look.name_signed_files(server, &address, &mut sheets);
                let seen = self.seen.entry((at, address)).or_default();
                seen.rows.retain(|known| known.filed.is_none() || sheets.iter().all(|sheet| sheet.filed != known.filed));
                for sheet in sheets {
                    if !seen.rows.contains(&sheet) {
                        seen.rows.push(sheet);
                    }
                }
                seen.around.push(wide);
            }
            return Ok(());
        }
        let mut read = Vec::new();
        if look.step.wait || look.step.next.is_some() || unseen.len() == 1 {
            for address in unseen {
                let (found, edition) = look.pages(server, &address, &self.crs)?;
                if at == 0 {
                    self.edition = edition;
                }
                read.push((address, found));
            }
        } else {
            server.get_each(unseen, String::clone, |address, answer| {
                let fetched = answer.map_err(|fault| fault.told(|says| format!("{} · {says}", server.clean(&address))))?;
                let base = fetched.url.clone();
                let json = look.answer(fetched)?;
                read.push((address, look.in_answer(&json, &base, &self.crs, &mut None)?));
                Ok(())
            })?;
        }
        for (address, found) in &mut read {
            look.name_signed_files(server, address, found);
        }
        if let Some(file) = kept_as.filter(|_| !read.iter().flat_map(|(_, found)| found).any(|found| http::is_signed(&found.url))) {
            let all: BTreeMap<&String, &Vec<Found>> = self.seen.iter().filter(|((step, _), _)| *step == at).map(|((_, address), seen)| (address, &seen.rows)).chain(read.iter().map(|(address, rows)| (address, rows))).collect();
            let text = serde_json::to_string(&all).unwrap_or_default();
            if !server.caller().is_secret_in(&text) && file.parent().is_some_and(|folder| std::fs::create_dir_all(folder).is_ok()) {
                let _ = std::fs::write(&file, text);
            }
        }
        self.seen.extend(read.into_iter().map(|(address, rows)| ((at, address), Seen { around: vec![EVERYWHERE], rows })));
        Ok(())
    }

    pub fn forget_what_may_have_expired(&mut self) -> bool {
        let is_old = self.signed_at.is_some_and(|at| at.elapsed() > FRESH);
        let holds_signed = self.seen.values().flat_map(|seen| &seen.rows).any(|row| row.filed.is_some());
        if is_old && holds_signed {
            self.seen.clear();
            self.signed_at = None;
        }
        is_old && holds_signed
    }

    pub fn touching(&mut self, server: &Server, b: [f64; 4]) -> Result<Vec<Found>, Fault> {
        let mut found = vec![Found { url: server.form.url.clone(), ..Found::default() }];
        for at in 0..self.looks.len() {
            let addresses = found.iter().map(|before| self.looks[at].address(before, b, &self.crs, server.form)).collect::<Result<Vec<_>, _>>()?;
            self.look(server, at, &addresses, b)?;
            let mut next: Vec<Found> = Vec::new();
            for (before, address) in found.iter().zip(addresses) {
                let signed = self.seen.get(&(at, address.clone())).into_iter().flat_map(|seen| &seen.rows).filter(|row| row.touches(b));
                signed.filter_map(|row| Some((row, row.filed.as_ref()?))).for_each(|(row, name)| server.caller().file_signed(&row.url, name));
                next.extend(self.seen.get(&(at, address)).into_iter().flat_map(|seen| &seen.rows).map(|row| row.after(before)).filter(|row| row.touches(b)));
            }
            found = next;
        }
        let by_date = self.looks.iter().rev().find(|look| look.step.newest.is_some());
        if let Some(look) = by_date {
            let mut urls = HashSet::new();
            found.retain(|file| urls.insert(file.url.clone()));
            if found.len() > MOST { return Err(too_many(found.len())) }
            if let Some(order) = order_dates(&mut found, b) {
                server.sheet_order.set(server.sheet_order.get().max(order));
            } else if let Some(unclear) = &look.step.unclear_in_draft {
                let _ = unclear.set(());
                for file in &mut found { file.newest.clear(); }
            } else {
                return Err(look.says("newest", tr("De datums van twee overlappende bladen in dit gebied geven geen duidelijke volgorde. Kies een veld met een eenduidige datum of een jaar.", "The dates of two overlapping sheets in this area do not give a clear order. Choose a field with an unambiguous date or year.")));
            }
        }
        let elsewhere = |found: &Found| found.crs.as_deref().map(crs::normalize).filter(|its| *its != self.crs);
        found.sort_by(|a, b| b.newest.cmp(&a.newest).then_with(|| {
            if by_date.is_some() && a.newest.is_empty() { std::cmp::Ordering::Equal } else { elsewhere(a).cmp(&elsewhere(b)) }
        }));
        let mut named = HashSet::new();
        found.retain(|found| named.insert(found.url.clone()));
        if found.len() > MOST {
            return Err(too_many(found.len()));
        }
        Ok(found)
    }
}

pub fn faults(form: &Form) -> Vec<Problem> {
    let mut found = Vec::new();
    let mut add = |at: String, wrong: String, right: &str| found.push(Problem { at, wrong, right: right.into() });
    if !["cog", "file", "points"].contains(&form.technique.as_str()) || form.tiles.is_some() {
        add("find".into(), format!("{} «{}»", tr("bij techniek", "with technique"), form.technique), tr("alleen bij techniek cog (hoogtes), file (objecten) of points (puntenwolken), zonder tiles; url is dan het adres waar het zoeken begint", "only with technique cog (heights), file (objects) or points (point clouds), without tiles; url is then the address where the search starts"));
    }
    for (n, step) in form.find.iter().enumerate() {
        let here = |key: &str| format!("find[{n}].{key}");
        if step.link.trim().is_empty() {
            add(here("link"), tr("leeg", "empty").into(), tr("het veld van een rij met het adres van het bestand of van de volgende stap, zoals url of assets[type=image/tiff].href, of een adres met {veld} erin", "the field of a row that holds the address of the file or of the next step, such as url or assets[type=image/tiff].href, or an address with {field} in it"));
        }
        if let Some(ask) = &step.ask {
            if let Some(wrong) = unreadable_area(ask) {
                add(here("ask"), format!("«{wrong}»"), tr("het gebied als {west} {south} {east} {north}, of {x} {y} {radius}, of {polygon}, of een {veld} van de stap ervoor", "the area as {west} {south} {east} {north}, or {x} {y} {radius}, or {polygon}, or a {field} of the step before"));
            }
            if ask.split('/').nth(2).is_some_and(|host| ask.contains("://") && host.contains('{')) || ask.starts_with('{') {
                add(here("ask"), format!("«{ask}»"), tr("niets tussen accolades in de naam van de server; is het adres zelf een veld, noem dat dan in link van de stap ervoor", "nothing between braces in the name of the server; if the address itself is a field, name it in link of the step before"));
            }
            let fields = std::cell::Cell::new(false);
            filled(ask, &|hole| {
                fields.set(fields.get() || !is_of_the_area(ask, hole));
                None
            });
            if n == 0 && fields.get() {
                add(here("ask"), format!("«{ask}»"), tr("alleen het gebied; de eerste stap heeft nog geen velden", "only the area; the first step has no fields yet"));
            }
        }
        match &step.technique {
            Some(technique) => {
                if crate::sources::techniques::find(technique).is_err() {
                    add(here("technique"), format!("«{technique}»"), &format!("{} {}", tr("één van", "one of"), crate::sources::techniques::names().join(", ")));
                }
                let beside = [("as", step.shape.is_some()), ("rows", step.rows.is_some()), ("extent", step.extent.is_some()), ("next", step.next.is_some()), ("wait", step.wait)];
                for (key, _) in beside.into_iter().filter(|(_, given)| *given) {
                    add(here(key), tr("bij technique", "with technique").into(), tr("weglaten: de techniek leest de rijen, hun ligging en alle pagina's zelf", "leave it out: the technique reads the rows, where they lie and all pages itself"));
                }
            }
            None if !step.layers.is_empty() => add(here("layers"), tr("zonder technique", "without technique").into(), tr("alleen bij technique, de lagen van de index", "only with technique, the layers of the index")),
            None => {}
        }
        if step.rows.is_some() && matches!(step.shape, Some(Shape::Html | Shape::Csv | Shape::Lines)) {
            add(here("rows"), tr("al een lijst", "already a list").into(), tr("laat rows weg", "leave out rows"));
        }
        let systems = step.link_crs.iter().flat_map(|by| by.map.values()).map(|code| ("link_crs", code)).chain(step.crs.iter().map(|code| ("crs", code)));
        for (key, code) in systems.filter(|(_, code)| !crate::sources::form::horizontal(code)) {
            add(here(key), format!("«{code}»"), "EPSG:nnnn");
        }
        if step.extent.as_ref().is_some_and(|path| path.contains(',') && path.split(',').filter(|side| !side.trim().is_empty()).count() != 4) {
            add(here("extent"), format!("«{}»", step.extent.as_deref().unwrap_or_default()), tr("één veld met west, zuid, oost, noord of met een vlak, of vier velden met komma's ertussen in die volgorde", "one field with west, south, east, north or with an outline, or four fields with commas between them in that order"));
        }
    }
    if let Some(ask) = form.find.iter().filter_map(|step| step.ask.as_ref()).find(|ask| holds(ask, "x") != holds(ask, "y")) {
        add("find".into(), format!("«{ask}»"), tr("{x} en {y} samen", "{x} and {y} together"));
    }
    found
}
