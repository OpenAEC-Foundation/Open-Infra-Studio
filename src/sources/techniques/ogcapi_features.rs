use std::collections::BTreeSet;

use serde_json::Value as Json;

use crate::gis::crs::{self, Transformer};
use crate::gis::http;
use crate::lang::tr;
use crate::sources::fetch::{Answer, Area, End, Fault, Field, Offered, OwnerSays, Part, Server, Session, Technique, askable, condition, may_be_cut_off};
use crate::sources::form::{AxisOrder, Filter, Op};
use crate::sources::{city, meaning};

pub struct Reader;

struct Frame {
    code: String,
    uri: Option<String>,
    north_first: bool,
}

struct Collection<'a> {
    server: &'a Server<'a>,
    items: String,
    answer: Frame,
    area: Frame,
    stored: Option<String>,
    filters: Vec<&'a Filter>,
    page: u64,
}

const CRS84: &str = "EPSG:4326";

pub(super) fn code_of(uri: &str) -> Option<String> {
    if uri.ends_with("CRS84") {
        return Some(CRS84.into());
    }
    let number = uri.rsplit(['/', ':']).next()?;
    let epsg = uri.contains("/EPSG/") || uri.contains(":EPSG:");
    (epsg && !number.is_empty() && number.bytes().all(|b| b.is_ascii_digit())).then(|| format!("EPSG:{number}"))
}

fn link<'j>(links: &'j Json, rel: &str, types: &[&str]) -> Option<&'j str> {
    let links = links.as_array()?;
    types.iter().find_map(|t| links.iter().find(|l| l["rel"] == rel && l["type"] == *t))
        .or_else(|| links.iter().find(|l| l["rel"] == rel && l["type"].is_null()))
        .and_then(|l| l["href"].as_str())
}

fn first(geometry: &Json) -> Option<[f64; 2]> {
    let mut c = &geometry["coordinates"];
    while c[0].is_array() {
        c = &c[0];
    }
    Some([c[0].as_f64()?, c[1].as_f64()?])
}

const PAGES: &[&str] = &["application/geo+json", "application/city+json", "application/json"];

fn delivered(page: &mut Json) -> Result<Option<Vec<Json>>, String> {
    if page["features"][0]["type"] == city::CITY_FEATURE {
        return city::of_a_page(page).map(Some);
    }
    Ok(page.get_mut("features").and_then(Json::as_array_mut).map(std::mem::take))
}

const NEARBY: f64 = 1e-4;

fn tolerance(code: &str) -> f64 {
    if crs::is_geographic(code) { 1e-3 } else { 100.0 }
}

fn bbox_param(b: [f64; 4], north_first: bool) -> String {
    let [a, b, c, d] = if north_first { [b[1], b[0], b[3], b[2]] } else { b };
    format!("{a},{b},{c},{d}")
}

fn probe(server: &Server, items: &str, answer: &mut Frame, area: &mut Frame) -> Result<bool, Fault> {
    if answer.uri.is_none() && area.uri.is_none() {
        return Ok(false);
    }
    let mut sample = server.json(&http::with_params(items, &[("limit", "1".into())]))?;
    let stated = city::crs_of_a_page(&sample).and_then(code_of);
    let delivered = delivered(&mut sample)?.unwrap_or_default();
    let feature = delivered.first().unwrap_or(&Json::Null);
    let Some(at) = first(&feature["geometry"]) else { return Ok(false) };
    let unplaced = |code: &str| Fault::Axes(format!("{code} · {}", tr("de coördinaten van de server passen in geen enkele asvolgorde bij zijn eigen antwoord in CRS84", "the server's coordinates fit its own CRS84 answer in neither axis order")));
    if let Some(uri) = answer.uri.as_ref().filter(|_| stated.is_none()) {
        let id = meaning::text(&feature["id"]).ok_or_else(|| unplaced(&answer.code))?;
        let (path, query) = items.split_once('?').unwrap_or((items, ""));
        let single = http::with_params(&format!("{path}/{}?{query}", http::encode(&id)), &[("crs", uri.clone())]);
        let theirs = match server.json(&single) {
            Ok(same) => vec![same],
            Err(refused @ (Fault::Refused(_) | Fault::Answered { .. } | Fault::Failed(_))) => {
                let [x, y] = at;
                let around = bbox_param([x - NEARBY, y - NEARBY, x + NEARBY, y + NEARBY], false);
                let near = server.json(&http::with_params(items, &[("limit", "10".into()), ("bbox", around), ("crs", uri.clone())]))?;
                near["features"].as_array().filter(|f| !f.is_empty()).cloned().ok_or(refused)?
            }
            Err(other) => return Err(other),
        };
        let expected = Transformer::new(CRS84, &answer.code)?.apply(at)?;
        let gap = |p: [f64; 2]| (p[0] - expected[0]).hypot(p[1] - expected[1]);
        let corners: Vec<[f64; 2]> = theirs.iter().filter_map(|f| first(&f["geometry"])).collect();
        let nearest = |of: fn([f64; 2]) -> [f64; 2]| corners.iter().map(|p| gap(of(*p))).fold(f64::INFINITY, f64::min);
        let (straight, swapped) = (nearest(|p| p), nearest(|[x, y]| [y, x]));
        if straight.min(swapped) > tolerance(&answer.code) {
            return Err(unplaced(&answer.code));
        }
        answer.north_first = swapped < straight;
    }
    if let Some(uri) = &area.uri {
        let [x, y] = Transformer::new(stated.as_deref().unwrap_or(CRS84), &area.code)?.apply(at)?;
        let pad = tolerance(&area.code);
        let around = [x - pad, y - pad, x + pad, y + pad];
        let guess = crs::is_geographic(&area.code);
        for north_first in [guess, !guess] {
            let url = http::with_params(items, &[("limit", "1".into()), ("bbox", bbox_param(around, north_first)), ("bbox-crs", uri.clone())]);
            let found = match server.json(&url) {
                Err(refused) if refused.is_refusal() => continue,
                other => other?,
            };
            if found["features"].as_array().is_some_and(|f| !f.is_empty()) {
                area.north_first = north_first;
                return Ok(true);
            }
        }
        return Err(Fault::Axes(format!("{} · {}", area.code, tr("de server vindt zijn eigen object niet terug met een gebied in dit stelsel", "the server does not find its own object with an area in this CRS"))));
    }
    Ok(answer.uri.is_some())
}

fn split_at_collections(address: &str) -> Option<(String, Option<String>)> {
    let plain = address.split('?').next().unwrap_or(address);
    let host = plain.find("://").map_or(0, |i| i + 3);
    let path_start = plain[host..].find('/').map_or(plain.len(), |i| host + i);
    let at = plain[path_start..].find("/collections").map(|i| path_start + i)?;
    let rest = plain[at + "/collections".len()..].trim_start_matches('/');
    let layer = rest.split('/').next().filter(|l| !l.is_empty()).map(|l| crate::sources::recognise::decoded(l));
    Some((plain[..at].to_owned(), layer))
}

fn described(collection: &Json) -> Offered {
    let codes = |v: &Json| v.as_array().into_iter().flatten().filter_map(Json::as_str).filter_map(code_of).collect::<Vec<_>>();
    let bbox = &collection["extent"]["spatial"]["bbox"][0];
    let extent = (0..4).map(|i| bbox[i].as_f64()).collect::<Option<Vec<f64>>>().map(|b| [b[0], b[1], b[2], b[3]]);
    Offered {
        name: collection["id"].as_str().unwrap_or_default().to_owned(),
        title: collection["title"].as_str().unwrap_or_default().to_owned(),
        description: collection["description"].as_str().unwrap_or_default().to_owned(),
        crs: codes(&collection["crs"]),
        storage: collection["storageCrs"].as_str().and_then(code_of),
        extent,
        ..Offered::default()
    }
}

fn queryables_at(server: &Server) -> String {
    format!("{}/collections/{}/queryables", server.form.url.trim_end_matches('/'), server.layer.name)
}

fn queried(queryables: &Json) -> Vec<Field> {
    queryables["properties"].as_object().into_iter().flatten().filter(|(_, p)| p["format"].as_str().is_none_or(|f| !f.starts_with("geometry")) && !p["$ref"].as_str().is_some_and(|r| r.contains("geometry"))).map(|(name, p)| Field {
        name: name.clone(),
        alias: p["title"].as_str().filter(|t| t != name && Some(*t) != p["type"].as_str()).map(str::to_owned),
        description: p["description"].as_str().filter(|d| !d.is_empty()).map(str::to_owned),
        number: matches!(p["type"].as_str(), Some("number" | "integer")),
        date: matches!(p["format"].as_str(), Some("date" | "date-time")),
        values: p["enum"].as_array().into_iter().flatten().filter_map(meaning::text).collect(),
        labels: p["oneOf"].as_array().into_iter().flatten().filter_map(|o| Some((meaning::text(&o["const"])?, o["title"].as_str()?.to_owned()))).collect(),
    }).collect()
}

impl Technique for Reader {
    fn recognise(&self, address: &str, answer: Option<&Answer>) -> Option<(String, Option<String>)> {
        if let Some(found) = split_at_collections(address) {
            return Some(found);
        }
        let answer = answer?.json;
        let rels: Vec<&str> = answer["links"].as_array().into_iter().flatten().filter_map(|l| l["rel"].as_str()).collect();
        let classes = answer["conformsTo"].as_array().into_iter().flatten().filter_map(Json::as_str).any(|c| c.contains("ogcapi-features"));
        let landing = rels.iter().any(|r| r.ends_with("conformance")) && rels.iter().any(|r| *r == "data" || r.ends_with("/data"));
        (landing || classes).then(|| (address.split('?').next().unwrap_or(address).trim_end_matches('/').trim_end_matches("/conformance").to_owned(), None))
    }

    fn request_crs(&self, offered: &Offered, here: &Area) -> Option<String> {
        offered.crs.contains(&here.crs).then(|| here.crs.clone())
    }

    fn owner_says(&self, form: &crate::sources::form::Form, caller: &http::Caller) -> OwnerSays {
        let Some(layer) = form.layers.first() else { return OwnerSays::default() };
        let address = http::with_params(&format!("{}/collections/{}", form.url.trim_end_matches('/'), layer.name), &[("f", "json".into())]);
        let collection = caller.get_json(&address).unwrap_or_default();
        let documents = collection["links"].as_array().into_iter().flatten()
            .filter(|l| l["rel"].as_str().is_some_and(|r| matches!(r, "license" | "describedby" | "metadata" | "terms-of-service")))
            .filter_map(|l| l["href"].as_str().map(str::to_owned)).collect();
        OwnerSays { documents, ..OwnerSays::default() }
    }

    fn offer(&self, server: &Server, _: Option<&Area>) -> Result<Vec<Offered>, Fault> {
        let base = server.form.url.trim_end_matches('/');
        let list = server.json(&format!("{base}/collections"))?;
        Ok(list["collections"].as_array().into_iter().flatten()
            .filter(|c| c["itemType"].as_str().is_none_or(|t| t == "feature"))
            .map(described).filter(|o| !o.name.is_empty()).collect())
    }

    fn describe(&self, server: &Server) -> Result<Offered, Fault> {
        let at = format!("{}/collections/{}", server.form.url.trim_end_matches('/'), server.layer.name);
        let collection = server.json(&at)?;
        let mut offered = described(&collection);
        let queryables = server.json(&queryables_at(server)).unwrap_or_default();
        offered.said = [crate::sources::fetch::said(&collection), crate::sources::fetch::said(&queryables)].join("\n");
        if let Some(properties) = queryables["properties"].as_object() {
            offered.identifier = properties.iter().find(|(_, p)| p["x-ogc-role"] == "id").map(|(name, _)| name.clone());
        }
        offered.fields = queried(&queryables);
        Ok(offered)
    }

    fn fields(&self, server: &Server) -> Result<Vec<Field>, Fault> {
        match server.json(&queryables_at(server)) {
            Err(Fault::Answered { status: 404 | 406 | 410 | 501, .. }) => Ok(Vec::new()),
            answer => answer.map(|queryables| queried(&queryables)),
        }
    }

    fn open<'a>(&self, server: &'a Server<'a>) -> Result<Box<dyn Session + 'a>, Fault> {
        server.objects_only()?;
        let base = server.form.url.trim_end_matches('/');
        let at = format!("{base}/collections/{}", server.layer.name);
        let collection = server.json(&at)?;
        let offered: Vec<&str> = collection["crs"].as_array().into_iter().flatten().filter_map(Json::as_str).collect();
        let frame = |uri: &str| code_of(uri).map(|code| Frame { uri: (!uri.ends_with("CRS84")).then(|| uri.to_owned()), code, north_first: false });
        let plain = || Frame { code: CRS84.into(), uri: None, north_first: false };
        let storage = collection["storageCrs"].as_str().filter(|s| offered.contains(s)).and_then(frame);
        let mut answer = match &server.form.request_crs {
            Some(want) => offered.iter().filter_map(|u| frame(u)).max_by_key(|f| (&f.code == want, f.uri.is_some())).filter(|f| &f.code == want)
                .ok_or_else(|| format!("{want} · {} {}", tr("biedt deze server niet aan; hij biedt", "is not offered by this server; it offers"), if offered.is_empty() { "CRS84".to_owned() } else { offered.join(", ") }))?,
            None => storage.as_ref().map(|s| Frame { code: s.code.clone(), uri: s.uri.clone(), north_first: false }).unwrap_or_else(plain),
        };
        let stated = server.form.axis_order != AxisOrder::Auto;
        let stored = storage.as_ref().map(|s| s.code.clone());
        let mut area = match storage {
            Some(storage) if !stated => storage,
            _ => Frame { code: answer.code.clone(), uri: answer.uri.clone(), north_first: false },
        };
        crs::ensure(&answer.code)?;
        crs::ensure(&area.code)?;
        let items = match link(&collection["links"], "items", PAGES) {
            Some(href) => server.next(&at, href)?,
            None => format!("{at}/items"),
        };
        let probed = probe(server, &items, &mut answer, &mut area);
        if stated {
            let said = server.north_first(false);
            if probed == Ok(true) && area.north_first != said {
                let order = |north_first: bool| if north_first { "north-east" } else { "east-north" };
                return Err(Fault::Axes(format!("axis_order {} · {} {} ({})", order(said),
                    tr("de server leest het gebied", "the server reads the area"), order(area.north_first), area.code)));
            }
            if probed != Ok(true) {
                answer.north_first = said;
            }
            area.north_first = said;
        } else {
            probed?;
        }
        let filters = server.filters();
        let filters = if filters.is_empty() {
            Vec::new()
        } else {
            let conformance = server.json(&format!("{base}/conformance")).unwrap_or_default();
            let classes: Vec<&str> = conformance["conformsTo"].as_array().into_iter().flatten().filter_map(Json::as_str).collect();
            let can = |class: &str| classes.iter().any(|k| k.ends_with(class));
            let filters_there = can("/conf/features-filter") && can("/conf/cql2-text");
            let queryables = if filters_there { server.json(&queryables_at(server)).unwrap_or_default() } else { Json::Null };
            let queryable = |field: &str| queryables["properties"].as_object().is_none_or(|listed| listed.contains_key(field));
            askable(&filters).into_iter().filter(|f| filters_there && queryable(&f.field) && (f.op != Op::StartsWith || can("/conf/advanced-comparison-operators"))).collect()
        };
        Ok(Box::new(Collection { server, items, answer, area, stored, filters, page: server.page(None) }))
    }
}

impl Collection<'_> {
    fn params(&self, bbox: [f64; 4], limit: u64, filters: &[&Filter]) -> Vec<(&'static str, String)> {
        let mut params = vec![("limit", limit.to_string()), ("bbox", bbox_param(bbox, self.area.north_first))];
        if let Some(uri) = &self.area.uri {
            params.push(("bbox-crs", uri.clone()));
        }
        if let Some(uri) = &self.answer.uri {
            params.push(("crs", uri.clone()));
        }
        if let Some(filter) = condition(filters) {
            params.push(("filter", filter));
            params.push(("filter-lang", "cql2-text".into()));
        }
        params
    }
}

impl Session for Collection<'_> {
    fn crs(&self) -> &str {
        &self.answer.code
    }

    fn stored(&self) -> Option<&str> {
        self.stored.as_deref()
    }

    fn area_crs(&self) -> &str {
        &self.area.code
    }

    fn north_first(&self) -> bool {
        self.answer.north_first
    }

    fn filtered_there(&self) -> Vec<&Filter> {
        self.filters.clone()
    }

    fn count_where(&self, bbox: [f64; 4], filters: &[&Filter]) -> Option<u64> {
        let page = self.server.json(&http::with_params(&self.items, &self.params(bbox, 1, filters))).ok()?;
        page["numberMatched"].as_u64()
    }

    fn fetch(&mut self, bbox: [f64; 4], room: u64) -> Part {
        let limit = self.page.min(room).max(1);
        let mut url = http::with_params(&self.items, &self.params(bbox, limit, &self.filters));
        let mut part = Part::default();
        let mut seen = BTreeSet::new();
        loop {
            let fetched = match self.server.get(&url).and_then(|fetched| self.server.data(fetched)) {
                Ok(fetched) => fetched,
                Err(fault) => return Part { end: fault.into(), ..part },
            };
            if let Some(said) = fetched.content_crs.as_deref().filter(|_| self.server.form.crs.is_none()) {
                if code_of(said).as_deref() != Some(self.answer.code.as_str()) {
                    return Part { end: End::Failed(Fault::Axes(format!("{} {said}, {} {}", tr("de server antwoordde in", "the server answered in"), tr("gevraagd was", "asked was"), self.answer.code))), ..part };
                }
            }
            let mut page: Json = match serde_json::from_slice(&fetched.body) {
                Ok(page) => page,
                Err(e) => return Part { end: Fault::Refused(format!("{} ({e})", tr("geen leesbare JSON", "no readable JSON"))).into(), ..part },
            };
            let features = match delivered(&mut page) {
                Ok(features) => features,
                Err(unreadable) => return Part { end: Fault::Refused(unreadable).into(), ..part },
            };
            let Some(features) = features else {
                return Part { end: Fault::Refused(tr("antwoord zonder features", "answer without features").into()).into(), ..part };
            };
            let returned = features.len() as u64;
            let cut_off = may_be_cut_off(returned, limit);
            let fresh = features.iter().filter(|f| seen.insert(Server::told_by(f))).count();
            if returned > 0 && fresh == 0 {
                return Part { end: End::Repeated, ..part };
            }
            part.features.extend(features);
            let next = link(&page["links"], "next", PAGES).map(str::to_owned);
            let whole_answer = part.features.len() as u64 == returned && next.is_none();
            part.matched = part.matched.or(page["numberMatched"].as_u64().filter(|m| !(cut_off && whole_answer && *m == returned)));
            match next {
                None if part.matched.is_none() && cut_off => return Part { end: End::Capped, ..part },
                None => return part,
                Some(_) if part.features.len() as u64 >= room => return Part { end: End::Capped, ..part },
                Some(href) => match self.server.next(&url, &href) {
                    Ok(to) => url = to,
                    Err(fault) => return Part { end: fault.into(), ..part },
                },
            }
        }
    }
}
