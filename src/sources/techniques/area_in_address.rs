use std::collections::BTreeSet;

use serde_json::{json, Value as Json};

use super::{file, ogcapi_features};
use crate::gis::{crs, http};
use crate::lang::tr;
use crate::sources::fetch::{may_be_cut_off, Answer, Area, End, Fault, Field, Offered, Part, Server, Session, Technique};
use crate::sources::form::{AnswerParts, Form, Problem};
use crate::sources::{meaning, recognise};

pub struct Reader;

pub(crate) const LONLAT: &str = "EPSG:4326";
const OBJECTS: &str = "features";
const EMPTY_PAGES: u32 = 20;
const PARTS_WITHOUT_AN_END: u32 = 12;
const DESCRIBED_FROM: u64 = 50;
const EARTH: f64 = 6_378_137.0;
const ROUNDER_THAN_THE_EARTH: f64 = 1.004;
const SIDES: [&str; 4] = ["west", "south", "east", "north"];
const LIMITS: [&str; 9] = ["limit", "pagesize", "page_size", "per_page", "perpage", "size", "maxresults", "$top", "rows"];
const STARTS: [&str; 5] = ["offset", "skip", "startindex", "$skip", "start"];
const NUMBERS: [&str; 3] = ["page", "pagenumber", "page_number"];
const NEXT: [&str; 7] = ["links.next", "links.next.href", "links[rel=next].href", "next", "paging.next", "@odata.nextLink", "_links.next.href"];
const TOTALS: [&str; 9] = ["numberMatched", "totalFeatures", "total", "totalCount", "total_count", "totalResults", "count", "meta.total", "page.totalElements"];

#[derive(Clone, Copy, PartialEq)]
enum Paging {
    Single,
    Offset,
    Number(u64),
    Cursor,
    Link,
}

pub(crate) struct Hole<'t> {
    name: &'t str,
    spec: &'t str,
}

impl Hole<'_> {
    pub(crate) fn written(&self) -> String {
        if self.spec.is_empty() { self.name.to_owned() } else { format!("{}:{}", self.name, self.spec) }
    }

    fn parts(&self) -> impl Iterator<Item = &str> {
        self.spec.split(',').map(str::trim).filter(|part| !part.is_empty())
    }

    fn divisor(&self) -> Option<f64> {
        self.parts().find_map(|part| part.strip_prefix('/')).and_then(|by| by.parse().ok()).filter(|by: &f64| by.is_finite() && *by > 0.0)
    }

    fn decimals(&self) -> Option<usize> {
        self.parts().find_map(|part| part.strip_prefix('.')).and_then(|n| n.parse().ok()).filter(|n| *n <= 12)
    }

    fn is_understood(&self) -> bool {
        let understood = |part: &str| match self.name {
            "polygon" if part == "yx" => true,
            "page" => part.parse::<u64>().is_ok(),
            "west" | "south" | "east" | "north" | "x" | "y" | "radius" | "polygon" => {
                part.starts_with('/') && self.divisor().is_some() || part.starts_with('.') && self.decimals().is_some()
            }
            _ => false,
        };
        let known = SIDES.contains(&self.name) || matches!(self.name, "x" | "y" | "radius" | "polygon" | "layer" | "limit" | "offset" | "page" | "cursor");
        known && self.parts().all(understood)
    }
}

pub(crate) fn filled(template: &str, value: &dyn Fn(&Hole) -> Option<String>) -> String {
    let mut out = String::new();
    let mut rest = template;
    while let Some((before, after)) = rest.split_once('{') {
        out.push_str(before);
        let Some((inner, behind)) = after.split_once('}') else {
            rest = &rest[before.len()..];
            break;
        };
        let (name, spec) = inner.split_once(':').unwrap_or((inner, ""));
        out.push_str(&value(&Hole { name, spec }).unwrap_or_else(|| format!("{{{inner}}}")));
        rest = behind;
    }
    out + rest
}

pub(crate) fn holds(template: &str, name: &str) -> bool {
    template.contains(&format!("{{{name}}}")) || template.contains(&format!("{{{name}:"))
}

fn unknown(template: &str) -> Option<String> {
    let wrong = std::cell::RefCell::new(None);
    let left = filled(template, &|hole| {
        if !hole.is_understood() {
            wrong.borrow_mut().get_or_insert(format!("{{{}}}", hole.written()));
        }
        Some(String::new())
    });
    wrong.into_inner().or_else(|| left.contains(['{', '}']).then(|| "{".to_owned()))
}

pub(crate) fn is_of_the_area(template: &str, hole: &Hole) -> bool {
    SIDES.contains(&hole.name) || matches!(hole.name, "radius" | "polygon") || matches!(hole.name, "x" | "y") && holds(template, "radius")
}

pub(crate) fn unreadable_area(template: &str) -> Option<String> {
    let only_the_area = filled(template, &|hole| (!is_of_the_area(template, hole)).then(String::new));
    unknown(&only_the_area)
}

pub(crate) fn names_an_area(template: &str) -> bool {
    let all = |names: &[&str]| names.iter().all(|name| holds(template, name));
    all(&SIDES) || all(&["x", "y", "radius"]) || holds(template, "polygon")
}

pub(crate) struct Written {
    pub(crate) geographic: bool,
    pub(crate) metres: f64,
}

impl Written {
    fn number(&self, hole: &Hole, value: f64, towards: fn(f64) -> f64) -> String {
        let value = value / hole.divisor().unwrap_or(1.0);
        let decimals = hole.decimals().unwrap_or(if self.geographic { 7 } else { 2 });
        let step = 10f64.powi(decimals as i32);
        let near = (value * step).round();
        let kept = if (value * step - near).abs() < 1e-4 { near } else { towards(value * step) };
        format!("{:.decimals$}", kept / step + 0.0)
    }

    fn metres_between(&self, a: [f64; 2], b: [f64; 2]) -> f64 {
        if !self.geographic {
            return (a[0] - b[0]).hypot(a[1] - b[1]) * self.metres * ROUNDER_THAN_THE_EARTH;
        }
        let half = |d: f64| (d.to_radians() / 2.0).sin().powi(2);
        let h = half(a[1] - b[1]) + a[1].to_radians().cos() * b[1].to_radians().cos() * half(a[0] - b[0]);
        2.0 * EARTH * h.sqrt().min(1.0).asin() * ROUNDER_THAN_THE_EARTH
    }

    fn centre(&self, template: &str, b: [f64; 4]) -> [f64; 2] {
        let found = [std::cell::Cell::new((b[0] + b[2]) / 2.0), std::cell::Cell::new((b[1] + b[3]) / 2.0)];
        filled(template, &|hole| {
            let at = ["x", "y"].iter().position(|name| *name == hole.name)?;
            let written: f64 = self.number(hole, found[at].get(), f64::round).parse().ok()?;
            found[at].set(written * hole.divisor().unwrap_or(1.0));
            None
        });
        found.map(|c| c.get())
    }

    pub(crate) fn area(&self, template: &str, hole: &Hole, b: [f64; 4]) -> Option<String> {
        if let Some(side) = SIDES.iter().position(|name| *name == hole.name) {
            return Some(self.number(hole, b[side], if side < 2 { f64::floor } else { f64::ceil }));
        }
        let centre = || self.centre(template, b);
        match hole.name {
            "x" => Some(self.number(hole, centre()[0], f64::round)),
            "y" => Some(self.number(hole, centre()[1], f64::round)),
            "radius" => {
                let reach = [[b[0], b[1]], [b[2], b[1]], [b[0], b[3]], [b[2], b[3]]].into_iter().map(|corner| self.metres_between(centre(), corner)).fold(0.0, f64::max);
                Some(Written { geographic: false, metres: 1.0 }.number(hole, reach.max(1.0), f64::ceil))
            }
            "polygon" => {
                let [w, s, e, n] = [0, 1, 2, 3].map(|side| self.number(hole, b[side], if side < 2 { f64::floor } else { f64::ceil }));
                let swapped = hole.parts().any(|part| part == "yx");
                let corner = |x: &str, y: &str| if swapped { format!("{y} {x}") } else { format!("{x} {y}") };
                let ring = [corner(&w, &s), corner(&e, &s), corner(&e, &n), corner(&w, &n), corner(&w, &s)].join(",");
                Some(http::encode(&format!("POLYGON(({ring}))")))
            }
            _ => None,
        }
    }
}

fn without_a_start(url: &str) -> String {
    let (path, query) = url.split_once('?').unwrap_or((url, ""));
    let kept: Vec<&str> = query.split('&').filter(|pair| !pair.contains("{cursor}")).collect();
    if kept.is_empty() { path.to_owned() } else { format!("{path}?{}", kept.join("&")) }
}

fn step(from: &Json, name: &str) -> Option<String> {
    if let Some((list, condition)) = name.strip_suffix(']').and_then(|name| name.split_once('[')) {
        let (items, before) = if list.is_empty() { (from, String::new()) } else { (from.get(list)?, step(from, list)?) };
        let conditions: Vec<(&str, &str)> = condition.split("][").filter(|one| !one.is_empty()).map(|one| one.split_once('=')).collect::<Option<_>>()?;
        let fits = |item: &Json| conditions.iter().all(|(key, value)| at(item, key).and_then(meaning::text).is_some_and(|said| said == *value || is_the_media_type(&said, value)));
        return Some(match items {
            Json::Object(_) if !conditions.is_empty() && fits(items) => before,
            Json::Object(named) => format!("{before}/{}", in_a_pointer(named.iter().find(|(_, item)| fits(item))?.0)),
            _ => format!("{before}/{}", items.as_array()?.iter().position(fits)?),
        });
    }
    let known = match from {
        Json::Array(items) => name.parse::<usize>().is_ok_and(|at| at < items.len()),
        _ => from.get(name).is_some(),
    };
    known.then(|| format!("/{}", in_a_pointer(name)))
}

fn is_the_media_type(said: &str, wanted: &str) -> bool {
    wanted.contains('/') && said.split_once(';').is_some_and(|(media, _)| media.trim().eq_ignore_ascii_case(wanted))
}

pub(crate) fn choices(json: &Json, path: &str) -> Option<(String, String)> {
    let (before, rest) = path.split_once('[')?;
    let key = rest.split_once('=')?.0;
    let there = if before.is_empty() { json } else { at(json, before)? };
    let items: Vec<&Json> = match there {
        Json::Object(named) => std::iter::once(there).chain(named.values()).collect(),
        items => items.as_array()?.iter().collect(),
    };
    let said: BTreeSet<String> = items.into_iter().filter_map(|item| meaning::text(at(item, key)?)).collect();
    Some((format!("{before}[].{key}"), said.into_iter().take(20).collect::<Vec<_>>().join(", ")))
}

fn in_a_pointer(name: &str) -> String {
    name.replace('~', "~0").replace('/', "~1")
}

fn pointer(json: &Json, path: &str) -> Option<String> {
    let mut pointer = String::new();
    let mut rest = if path == "." { "" } else { path };
    while !rest.is_empty() {
        let here = json.pointer(&pointer)?;
        let ends = std::iter::once(rest.len()).chain(rest.match_indices('.').map(|(at, _)| at));
        let (next, end) = ends.filter_map(|end| step(here, &rest[..end]).map(|next| (next, end))).next()?;
        pointer.push_str(&next);
        rest = rest[end..].trim_start_matches('.');
    }
    Some(pointer)
}

pub(crate) fn at<'j>(json: &'j Json, path: &str) -> Option<&'j Json> {
    json.pointer(&pointer(json, path)?)
}

fn holding(json: &Json) -> String {
    match json {
        Json::Object(fields) => fields.keys().take(20).cloned().collect::<Vec<_>>().join(", "),
        other => other.to_string().chars().take(200).collect(),
    }
}

pub(crate) fn complaint(json: &Json) -> Option<String> {
    ["message", "error.message", "error", "detail.0.msg", "detail", "title", "errors"].iter().find_map(|path| at(json, path)).filter(|said| !said.is_null()).map(|said| meaning::text(said).unwrap_or_else(|| said.to_string()).chars().take(300).collect())
}

fn objects_path(parts: &AnswerParts) -> &str {
    parts.objects.as_deref().unwrap_or(OBJECTS)
}

fn is_feature(object: &Json) -> bool {
    object["type"] == "Feature" || object["geometry"].is_object() && object["properties"].is_object()
}

fn shaped(parts: &AnswerParts, mut object: Json) -> Result<Json, String> {
    if is_feature(&object) {
        return Ok(object);
    }
    let unshaped = |object: &Json| format!("{} {}", tr("de objecten in dit antwoord zijn geen GeoJSON; zeg in answer.geometry welk veld de vorm draagt, of in answer.x en answer.y de velden met de coördinaten. Een object heeft", "the objects in this answer are not GeoJSON; say in answer.geometry which field carries the shape, or in answer.x and answer.y the fields with the coordinates. An object holds"), holding(object));
    let geometry = if let Some(field) = &parts.geometry {
        match at(&object, field) {
            None | Some(Json::Null) => Json::Null,
            Some(Json::String(words)) if words.trim().is_empty() => Json::Null,
            Some(Json::String(words)) => file::shape_in_words(words).or_else(|| serde_json::from_str(words).ok().filter(|shape: &Json| shape["type"].is_string()))
                .ok_or_else(|| format!("answer.geometry «{field}» · {} «{}»", tr("geen WKT of GeoJSON:", "neither WKT nor GeoJSON:"), words.chars().take(60).collect::<String>()))?,
            Some(shape) => shape.clone(),
        }
    } else if let Some((x, y)) = parts.x.as_ref().zip(parts.y.as_ref()) {
        match (at(&object, x).and_then(meaning::number), at(&object, y).and_then(meaning::number)) {
            (Some(x), Some(y)) => json!({"type": "Point", "coordinates": [x, y]}),
            _ => Json::Null,
        }
    } else {
        return Err(unshaped(&object));
    };
    if let (Some(field), Some(fields)) = (&parts.geometry, object.as_object_mut()) {
        fields.remove(field);
    }
    Ok(json!({"type": "Feature", "properties": object, "geometry": geometry}))
}

fn paging(form: &Form) -> Paging {
    let first = std::cell::Cell::new(None);
    filled(&form.url, &|hole| {
        if hole.name == "page" {
            first.set(Some(hole.spec.parse().unwrap_or(1)));
        }
        None
    });
    let next = form.answer.as_ref().is_some_and(|parts| parts.next.is_some());
    match first.get() {
        _ if holds(&form.url, "cursor") => Paging::Cursor,
        _ if next => Paging::Link,
        Some(first) => Paging::Number(first),
        None if holds(&form.url, "offset") => Paging::Offset,
        None => Paging::Single,
    }
}

pub fn faults(form: &Form) -> Vec<Problem> {
    let mut found = Vec::new();
    let mut add = |at: &str, wrong: String, right: &str| found.push(Problem { at: at.into(), wrong, right: right.into() });
    if let Some(wrong) = unknown(&form.url) {
        add("url", format!("«{wrong}»"), tr("één van {west} {south} {east} {north}, {x} {y} {radius}, {polygon}, {layer}, {limit}, {offset}, {page}, {cursor}; met :.5 voor vijf decimalen, :/1000 om te delen, {polygon:yx} voor noord eerst, {page:0} als de eerste pagina 0 is",
            "one of {west} {south} {east} {north}, {x} {y} {radius}, {polygon}, {layer}, {limit}, {offset}, {page}, {cursor}; with :.5 for five decimals, :/1000 to divide, {polygon:yx} for north first, {page:0} where the first page is 0"));
    } else if !names_an_area(&form.url) {
        add("url", tr("zegt niet waar het gebied komt, dus dit zou alles van de leverancier ophalen", "does not say where the area goes, so this would fetch everything the supplier has").into(), tr("het gebied in het adres: {west} {south} {east} {north}, of {x} {y} {radius}, of {polygon}. Heeft de dienst geen gebied, dan is dit niet de juiste techniek",
            "the area in the address: {west} {south} {east} {north}, or {x} {y} {radius}, or {polygon}. If the service takes no area, this is not the right technique"));
    }
    let parts = form.answer.clone().unwrap_or_default();
    let ways: Vec<&str> = [("{offset}", holds(&form.url, "offset")), ("{page}", holds(&form.url, "page")), ("{cursor}", holds(&form.url, "cursor"))].into_iter().filter(|(_, held)| *held).map(|(way, _)| way).collect();
    if ways.len() > 1 || ways.iter().any(|way| *way != "{cursor}") && parts.next.is_some() {
        add("url", ways.join(" "), tr("één manier om de volgende pagina te vinden: {offset}, {page}, {cursor} met answer.next, of alleen answer.next", "one way to find the next page: {offset}, {page}, {cursor} with answer.next, or answer.next alone"));
    }
    if ways.contains(&"{cursor}") && parts.next.is_none() {
        add("answer.next", tr("leeg", "empty").into(), tr("waar in het antwoord de cursor van de volgende pagina staat", "where in the answer the cursor of the next page stands"));
    }
    let start = form.url.split('?').next().unwrap_or_default();
    if start.contains("{cursor}") || form.url.split('/').nth(2).is_some_and(|host| host.contains('{')) {
        add("url", format!("«{start}»"), tr("{cursor} achter het vraagteken, en niets tussen accolades in de naam van de server", "{cursor} after the question mark, and nothing between braces in the name of the server"));
    }
    if parts.x.is_some() != parts.y.is_some() || parts.geometry.is_some() && parts.x.is_some() {
        add("answer", "geometry, x, y".into(), tr("geometry, of x en y samen", "geometry, or x and y together"));
    }
    if parts.total_is_capped.is_some() && parts.total.is_none() {
        add("answer.total", tr("leeg", "empty").into(), tr("waar het aantal staat dat total_is_capped begrenst", "where the count stands that total_is_capped limits"));
    }
    found
}

struct Pages<'a> {
    server: &'a Server<'a>,
    parts: AnswerParts,
    paging: Paging,
    crs: String,
    area_crs: String,
    written: Written,
    most: Option<u64>,
    largest: u64,
    total_goes_beyond_a_page: bool,
    without_an_end: u32,
}

struct Page {
    features: Vec<Json>,
    next: Option<String>,
    says_it_is_the_last: bool,
    total: Option<u64>,
}

impl Pages<'_> {
    fn address(&self, bbox: [f64; 4], limit: u64) -> String {
        let layer = &self.server.layer.name;
        filled(&self.server.form.url, &|hole| match hole.name {
            "layer" => Some(http::encode(layer)),
            "limit" => Some(limit.to_string()),
            _ => self.written.area(&self.server.form.url, hole, bbox),
        })
    }

    fn turned_to(&self, address: &str, start: u64) -> String {
        filled(address, &|hole| matches!(hole.name, "offset" | "page").then(|| start.to_string()))
    }

    fn read(&self, url: &str) -> Result<Page, Fault> {
        let fetched = self.server.data(self.server.get(url)?)?;
        let mut json: Json = serde_json::from_slice(&fetched.body).map_err(|e| Fault::Refused(format!("{} ({e}) · {}", tr("geen leesbare JSON", "no readable JSON"), http::decode_text(fetched.body.clone()).chars().take(200).collect::<String>())))?;
        if self.server.form.crs.is_none() {
            let member = json["crs"]["properties"]["name"].as_str();
            if let Some(said) = member.or(fetched.content_crs.as_deref()) {
                if ogcapi_features::code_of(said).is_some_and(|code| code != self.crs) {
                    return Err(Fault::Axes(format!("{} {said}. {}", tr("De server antwoordde in", "The server answered in"), tr("Zet dat stelsel in crs, en in request_crs het stelsel van het gebied als dat een ander is.", "Put that system in crs, and in request_crs the system of the area if that is another one."))));
                }
            }
        }
        let told = self.parts.next.as_deref().and_then(|path| at(&json, path));
        let next = told.filter(|next| next.is_string() || next.is_number()).and_then(meaning::text);
        let says_it_is_the_last = told.is_some() && next.is_none();
        let capped = self.parts.total_is_capped.as_deref().and_then(|path| at(&json, path)).is_some_and(|capped| !matches!(capped, Json::Null | Json::Bool(false)));
        let total = self.parts.total.as_deref().and_then(|path| at(&json, path)).and_then(meaning::number).filter(|n| *n >= 0.0 && !capped).map(|n| n as u64);
        let path = objects_path(&self.parts);
        let objects = pointer(&json, path).and_then(|to| json.pointer_mut(&to)).and_then(Json::as_array_mut).map(std::mem::take);
        let Some(objects) = objects else {
            let said = complaint(&json).map_or_else(|| format!("answer.objects «{path}» · {} {}", tr("staat niet in het antwoord; het bevat", "is not in the answer; it holds"), holding(&json)), |said| format!("{} {said}", tr("De dienst zegt:", "The service says:")));
            return Err(Fault::Refused(said));
        };
        let features = objects.into_iter().map(|object| shaped(&self.parts, object)).collect::<Result<_, _>>()?;
        Ok(Page { features, next, says_it_is_the_last, total })
    }

    fn after(&self, url: &str, first: &str, next: &str) -> Result<String, Fault> {
        match self.paging {
            Paging::Cursor => Ok(filled(first, &|hole| (hole.name == "cursor").then(|| http::encode(next)))),
            _ => self.server.next(url, next),
        }
    }

    fn may_have_more(&self, returned: u64, limit: u64) -> bool {
        self.most.is_some_and(|most| returned >= most) || may_be_cut_off(returned, limit)
    }

    fn is_counted_on(&self) -> bool {
        matches!(self.paging, Paging::Offset | Paging::Number(_))
    }

    fn may_count_only_its_own_page(&self, page: &Page, total: u64, limit: u64) -> bool {
        let returned = page.features.len() as u64;
        let another_may_follow = page.next.is_some() || self.may_have_more(returned, limit) || self.is_counted_on() && returned >= self.largest.min(limit);
        !self.total_goes_beyond_a_page && returned > 0 && total == returned && another_may_follow
    }
}

impl Pages<'_> {
    fn same_again(&mut self, part: Part, rows: u64) -> Part {
        if part.matched.is_some_and(|total| rows >= total) {
            return part;
        }
        self.without_an_end += 1;
        if self.without_an_end < PARTS_WITHOUT_AN_END {
            return Part { end: End::Repeated, ..part };
        }
        Part { end: End::Failed(Fault::Failed(tr("de dienst noemt steeds dezelfde volgende pagina, ook voor kleine stukken van het gebied; of er meer is, valt niet te zien", "the service keeps naming the same next page, also for small parts of the area; whether there is more cannot be seen").into())), ..Part::default() }
    }
}

impl Session for Pages<'_> {
    fn crs(&self) -> &str {
        &self.crs
    }

    fn area_crs(&self) -> &str {
        &self.area_crs
    }

    fn north_first(&self) -> bool {
        self.server.north_first(false)
    }

    fn fetch(&mut self, bbox: [f64; 4], room: u64) -> Part {
        let by_link = matches!(self.paging, Paging::Cursor | Paging::Link);
        let limit = self.server.page(None).min(room).max(1);
        let first = self.address(bbox, limit);
        let mut start = if let Paging::Number(first) = self.paging { first } else { 0 };
        let mut url = if self.paging == Paging::Cursor { without_a_start(&first) } else { self.turned_to(&first, start) };
        let (mut part, mut asked, mut seen) = (Part::default(), BTreeSet::new(), BTreeSet::new());
        let (mut rows, mut empty, mut last) = (0u64, 0u32, 0u64);
        let mut unproven_total = None;
        loop {
            asked.insert(url.clone());
            let page = match self.read(&url) {
                Ok(page) => page,
                Err(Fault::Answered { status: 404, .. }) if !by_link && rows > 0 => return part,
                Err(Fault::Answered { status: 400 | 416 | 422, .. }) if !by_link && rows > 0 && part.matched.is_none() && !self.may_have_more(last, limit) => return part,
                Err(Fault::Answered { .. }) if unproven_total == Some(rows) => return Part { end: End::Capped, ..part },
                Err(fault) => return Part { end: fault.into(), ..part },
            };
            let returned = page.features.len() as u64;
            let fresh = page.features.iter().filter(|feature| seen.insert(Server::told_by(feature))).count();
            if returned > 0 && fresh == 0 {
                part.matched = part.matched.or(unproven_total.filter(|total| *total == rows && !self.may_have_more(rows, limit)));
                return self.same_again(part, rows);
            }
            self.largest = self.largest.max(returned);
            let first_page = rows == 0;
            rows += returned;
            last = returned;
            if first_page {
                unproven_total = page.total.filter(|total| self.may_count_only_its_own_page(&page, *total, limit));
            }
            let total = page.total.filter(|total| if first_page { unproven_total.is_none() } else { *total >= rows });
            self.total_goes_beyond_a_page |= total.is_some_and(|total| total > returned);
            part.matched = part.matched.or(total);
            part.features.extend(page.features);
            empty = if returned == 0 { empty + 1 } else { 0 };
            let whole = part.matched.is_some_and(|total| rows >= total);
            let more = match self.paging {
                Paging::Single => false,
                Paging::Cursor | Paging::Link => page.next.is_some(),
                _ => returned > 0 && !whole && (part.matched.is_some() || returned >= self.largest.min(limit)),
            };
            if part.features.len() as u64 > room || more && part.features.len() as u64 == room {
                part.features.truncate(room as usize);
                return Part { end: End::Capped, ..part };
            }
            if !more {
                self.without_an_end = 0;
                let first_page_only = matches!(self.paging, Paging::Single | Paging::Link | Paging::Cursor) && rows == returned && !page.says_it_is_the_last;
                let unsure = first_page_only && part.matched.is_none() && self.may_have_more(returned, limit);
                return if unsure { Part { end: End::Capped, ..part } } else { part };
            }
            if empty >= EMPTY_PAGES {
                return Part { end: End::Failed(Fault::Failed(format!("{EMPTY_PAGES} {}", tr("lege pagina's achter elkaar, en de dienst zegt nog steeds dat er meer komen", "empty pages in a row, and the service still says that more will come")))), ..part };
            }
            url = match page.next.as_deref().filter(|_| by_link) {
                Some(next) => match self.after(&url, &first, next) {
                    Ok(next) => next,
                    Err(fault) => return Part { end: fault.into(), ..part },
                },
                None => {
                    start += if matches!(self.paging, Paging::Number(_)) { 1 } else { returned };
                    self.turned_to(&first, start)
                }
            };
            if asked.contains(&url) {
                return self.same_again(part, rows);
            }
        }
    }
}

fn pages<'a>(server: &'a Server<'a>) -> Result<Pages<'a>, Fault> {
    server.objects_only()?;
    let form = server.form;
    if let Some(problem) = faults(form).into_iter().next() {
        return Err(format!("{} · {} · {}", problem.at, problem.wrong, problem.right).into());
    }
    let crs = form.crs.clone().unwrap_or_else(|| LONLAT.into());
    let area_crs = form.request_crs.clone().unwrap_or_else(|| crs.clone());
    crs::ensure(&crs)?;
    crs::ensure(&area_crs)?;
    let written = Written { geographic: crs::is_geographic(&area_crs), metres: crs::metres_per_unit(&area_crs).unwrap_or(1.0) };
    Ok(Pages { server, parts: form.answer.clone().unwrap_or_default(), paging: paging(form), crs, area_crs, written, most: form.limits.page_size, largest: 0, total_goes_beyond_a_page: false, without_an_end: 0 })
}

fn about(server: &Server, features: &[Json]) -> Offered {
    let name = if server.layer.name.is_empty() { called(&server.form.url) } else { server.layer.name.clone() };
    let mut fields: Vec<Field> = Vec::new();
    for feature in features {
        for (name, value) in server.flat(feature["properties"].as_object().cloned().unwrap_or_default()) {
            let number = value.is_number();
            match fields.iter_mut().find(|field| field.name == name) {
                Some(field) => field.number |= number,
                None => fields.push(Field { name, number, ..Field::default() }),
            }
        }
    }
    let crs = server.form.crs.clone().unwrap_or_else(|| LONLAT.into());
    Offered { title: name.clone(), name, crs: vec![crs], fields, ..Offered::default() }
}

fn called(url: &str) -> String {
    let path = url.split(['?', '#']).next().unwrap_or(url);
    let last = path.rsplit('/').find(|part| !part.is_empty() && !part.contains('{')).unwrap_or("objects");
    last.split('.').next().filter(|name| !name.is_empty()).unwrap_or(last).to_owned()
}

fn small(b: [f64; 4], geographic: bool) -> [f64; 4] {
    let most = if geographic { 0.02 } else { 2000.0 };
    let (x, y, w, h) = ((b[0] + b[2]) / 2.0, (b[1] + b[3]) / 2.0, ((b[2] - b[0]) / 2.0).min(most), ((b[3] - b[1]) / 2.0).min(most));
    [x - w, y - h, x + w, y + h]
}

fn box_in(value: &str) -> Option<String> {
    let parts: Vec<&str> = value.split(',').map(str::trim).collect();
    let (numbers, rest) = parts.split_at_checked(4)?;
    let n: Vec<f64> = numbers.iter().map(|n| n.parse().ok()).collect::<Option<_>>()?;
    let behind = rest.iter().map(|part| format!(",{part}")).collect::<String>();
    (n[0] < n[2] && n[1] < n[3]).then(|| format!("{{west}},{{south}},{{east}},{{north}}{behind}"))
}

pub(crate) fn next_in(json: &Json) -> Option<String> {
    NEXT.iter().find(|path| at(json, path).is_some_and(|next| next.as_str().is_some_and(|next| next.contains(['/', '?'])))).map(|path| path.to_string())
}

pub(crate) fn holds_more(json: &Json, rows: usize) -> bool {
    TOTALS.iter().any(|path| at(json, path).and_then(Json::as_u64).is_some_and(|total| total > rows as u64))
}

pub(crate) fn with_only_the_area_open(address: &str) -> Option<String> {
    opened(address, false)
}

fn with_the_area_open(address: &str) -> Option<String> {
    opened(address, true)
}

fn opened(address: &str, pages_too: bool) -> Option<String> {
    let (path, query) = address.split_once('?')?;
    let pairs: Vec<(&str, String)> = query.split('&').filter_map(|pair| pair.split_once('=')).map(|(name, value)| (name, recognise::decoded(&value.replace('+', " ")))).collect();
    let is = |names: &[&str], name: &str| names.contains(&name.to_ascii_lowercase().as_str());
    if pairs.iter().any(|(name, _)| is(&["service", "request", "outfields", "bbox-crs"], name)) {
        return None;
    }
    let number = |value: &str| value.trim().parse::<f64>().is_ok();
    let has = |names: &[&str]| pairs.iter().any(|(name, value)| is(names, name) && number(value));
    const X: [&str; 5] = ["lon", "lng", "long", "longitude", "x"];
    const Y: [&str; 4] = ["lat", "latitude", "y", "breitengrad"];
    const AROUND: [&str; 3] = ["radius", "distance", "buffer"];
    let round = has(&X) && has(&Y) && has(&AROUND);
    let mut area = round;
    let opened: Vec<String> = query.split('&').filter(|pair| !pair.is_empty()).map(|pair| {
        let Some((name, value)) = pair.split_once('=') else { return pair.to_owned() };
        let value = recognise::decoded(&value.replace('+', " "));
        let open = if let Some(open) = box_in(&value).filter(|_| name.to_ascii_lowercase().contains("bbox") || name.to_ascii_lowercase().contains("bounds")) {
            area = true;
            Some(open)
        } else if value.trim_start().to_ascii_uppercase().starts_with("POLYGON") {
            area = true;
            Some("{polygon}".to_owned())
        } else if !number(&value) {
            None
        } else if round && is(&X, name) {
            Some("{x}".to_owned())
        } else if round && is(&Y, name) {
            Some("{y}".to_owned())
        } else if round && is(&AROUND, name) {
            Some("{radius}".to_owned())
        } else if !pages_too {
            None
        } else if is(&LIMITS, name) {
            Some("{limit}".to_owned())
        } else if is(&STARTS, name) {
            Some("{offset}".to_owned())
        } else if is(&NUMBERS, name) {
            Some(if value.trim() == "0" { "{page:0}" } else { "{page}" }.to_owned())
        } else {
            None
        };
        open.map_or_else(|| pair.to_owned(), |open| format!("{name}={open}"))
    }).collect();
    area.then(|| format!("{path}?{}", opened.join("&")))
}

fn asking_for_one(template: &str, address: &str) -> Option<String> {
    let (path, query) = address.split_once('?')?;
    let limit = template.split_once('?')?.1.split('&').find_map(|pair| pair.strip_suffix("={limit}"))?;
    let pairs: Vec<String> = query.split('&').map(|pair| if pair.split_once('=').is_some_and(|(name, _)| name == limit) { format!("{limit}=1") } else { pair.to_owned() }).collect();
    Some(format!("{path}?{}", pairs.join("&")))
}

fn first_list(json: &Json, path: &str, depth: u32) -> Option<String> {
    let fields = json.as_object()?;
    let named = |name: &str| if path.is_empty() { name.to_owned() } else { format!("{path}.{name}") };
    fields.iter().find(|(_, value)| value.as_array().is_some_and(|items| items.first().is_some_and(Json::is_object))).map(|(name, _)| named(name))
        .or_else(|| fields.iter().filter(|_| depth > 0).find_map(|(name, value)| first_list(value, &named(name), depth - 1)))
}

impl Technique for Reader {
    fn recognise(&self, address: &str, _: Option<&Answer>) -> Option<(String, Option<String>)> {
        with_the_area_open(address).map(|url| (url, None))
    }

    fn answered(&self, server: &Server, address: &str) -> Result<Option<AnswerParts>, Fault> {
        let json: Json = serde_json::from_slice(&server.get(address)?.body).map_err(|e| Fault::Refused(format!("{} ({e})", tr("geen leesbare JSON", "no readable JSON"))))?;
        let objects = if json.is_array() { ".".to_owned() } else if json[OBJECTS].is_array() { OBJECTS.to_owned() } else { first_list(&json, "", 2).unwrap_or_else(|| OBJECTS.into()) };
        let returned = at(&json, &objects).and_then(Json::as_array).map_or(0, Vec::len);
        let object = at(&json, &objects).map_or(&Json::Null, |list| &list[0]);
        let paged = ["offset", "page"].iter().any(|way| holds(&server.form.url, way));
        let next = next_in(&json).filter(|_| !paged);
        let counts = |json: &Json, path: &str| at(json, path).and_then(Json::as_u64);
        let beyond = |json: &Json| {
            let returned = at(json, &objects).and_then(Json::as_array).map(Vec::len)? as u64;
            TOTALS.into_iter().find(|path| counts(json, path).is_some_and(|total| total > returned))
        };
        let equal = TOTALS.into_iter().find(|path| next.is_none() && counts(&json, path) == Some(returned as u64));
        let total = match (beyond(&json), equal, asking_for_one(&server.form.url, address)) {
            (None, Some(_), Some(smaller)) => match server.get(&smaller) {
                Err(Fault::Cancelled) => return Err(Fault::Cancelled),
                answer => answer.ok().and_then(|answer| serde_json::from_slice(&answer.body).ok()).and_then(|json| beyond(&json)),
            },
            (None, equal, None) => equal.filter(|_| !paged && !may_be_cut_off(returned as u64, u64::MAX)),
            (beyond, ..) => beyond,
        }.map(str::to_owned);
        let capped = total.as_ref().map(|total| format!("{total}_is_capped")).filter(|path| at(&json, path).is_some());
        let field = |names: &[&str]| object.as_object().and_then(|fields| names.iter().find_map(|name| fields.keys().find(|key| key.eq_ignore_ascii_case(name)))).cloned();
        let plain = object.is_object() && !is_feature(object);
        let geometry = field(&["geometry", "geom", "the_geom", "wkt", "shape"]).filter(|_| plain);
        let place = (field(&["lon", "lng", "longitude", "x"]), field(&["lat", "latitude", "y"]));
        let (x, y) = if plain && geometry.is_none() && place.0.is_some() && place.1.is_some() { place } else { (None, None) };
        let found = AnswerParts { objects: Some(objects).filter(|path| path != OBJECTS), geometry, x, y, next, total, total_is_capped: capped };
        Ok(Some(found).filter(|found| *found != AnswerParts::default()))
    }

    fn offer(&self, server: &Server, _: Option<&Area>) -> Result<Vec<Offered>, Fault> {
        Ok(vec![about(server, &[])])
    }

    fn describe(&self, server: &Server) -> Result<Offered, Fault> {
        let mut pages = pages(server)?;
        let checked = server.form.check.as_ref().and_then(|check| check.sample.as_ref()).map(|sample| Area { crs: sample.crs.clone(), bbox: sample.area });
        let Some(area) = server.area.clone().or(checked) else { return Ok(about(server, &[])) };
        let Some(b) = area.within(&pages.area_crs).ok().map(|b| small(b, pages.written.geographic)) else { return Ok(about(server, &[])) };
        let part = pages.fetch(b, DESCRIBED_FROM);
        match part.end {
            End::Cancelled => Err(Fault::Cancelled),
            End::Failed(fault) if part.features.is_empty() => Err(fault),
            _ => Ok(about(server, &part.features)),
        }
    }

    fn open<'a>(&self, server: &'a Server<'a>) -> Result<Box<dyn Session + 'a>, Fault> {
        Ok(Box::new(pages(server)?))
    }
}
