use std::collections::BTreeSet;

use serde_json::Value as Json;

use crate::gis::crs::{self, Transformer};
use crate::gis::http;
use crate::lang::tr;
use crate::sources::fetch::{condition, Answer, Area, End, Fault, Field, Offered, Part, Server, Session, Technique};
use crate::sources::form::AxisOrder;
use crate::sources::meaning;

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
    filter: Option<String>,
    page: u64,
}

const CRS84: &str = "EPSG:4326";

fn code_of(uri: &str) -> Option<String> {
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

fn tolerance(code: &str) -> f64 {
    if crs::is_geographic(code) { 1e-3 } else { 100.0 }
}

fn bbox_param(b: [f64; 4], north_first: bool) -> String {
    let [a, b, c, d] = if north_first { [b[1], b[0], b[3], b[2]] } else { b };
    format!("{a},{b},{c},{d}")
}

fn probe(server: &Server, items: &str, answer: &mut Frame, area: &mut Frame) -> Result<bool, String> {
    if answer.uri.is_none() && area.uri.is_none() {
        return Ok(false);
    }
    let sample = server.json(&http::with_params(items, &[("limit", "1".into())])).map_err(Fault::message)?;
    let feature = &sample["features"][0];
    let Some(lonlat) = first(&feature["geometry"]) else { return Ok(false) };
    let unplaced = |code: &str| format!("{code} · {}", tr("de coördinaten van de server passen in geen enkele asvolgorde bij zijn eigen antwoord in CRS84", "the server's coordinates fit its own CRS84 answer in neither axis order"));
    if let Some(uri) = &answer.uri {
        let id = meaning::text(&feature["id"]).ok_or_else(|| unplaced(&answer.code))?;
        let (path, query) = items.split_once('?').unwrap_or((items, ""));
        let single = http::with_params(&format!("{path}/{}?{query}", http::encode(&id)), &[("crs", uri.clone())]);
        let theirs = server.json(&single).map_err(Fault::message)?;
        let raw = first(&theirs["geometry"]).ok_or_else(|| unplaced(&answer.code))?;
        let expected = Transformer::new(CRS84, &answer.code)?.apply(lonlat)?;
        let gap = |p: [f64; 2]| (p[0] - expected[0]).hypot(p[1] - expected[1]);
        let (straight, swapped) = (gap(raw), gap([raw[1], raw[0]]));
        if straight.min(swapped) > tolerance(&answer.code) {
            return Err(unplaced(&answer.code));
        }
        answer.north_first = swapped < straight;
    }
    if let Some(uri) = &area.uri {
        let [x, y] = Transformer::new(CRS84, &area.code)?.apply(lonlat)?;
        let pad = tolerance(&area.code);
        let around = [x - pad, y - pad, x + pad, y + pad];
        let guess = crs::is_geographic(&area.code);
        for north_first in [guess, !guess] {
            let url = http::with_params(items, &[("limit", "1".into()), ("bbox", bbox_param(around, north_first)), ("bbox-crs", uri.clone())]);
            let found = server.json(&url).map_err(Fault::message)?;
            if found["features"].as_array().is_some_and(|f| !f.is_empty()) {
                area.north_first = north_first;
                return Ok(true);
            }
        }
        return Err(format!("{} · {}", area.code, tr("de server vindt zijn eigen object niet terug met een gebied in dit stelsel", "the server does not find its own object with an area in this CRS")));
    }
    Ok(answer.uri.is_some())
}

fn split_at_collections(address: &str) -> Option<(String, Option<String>)> {
    let path_start = address.find("://").map_or(0, |i| i + 3);
    let path_start = address[path_start..].find('/').map_or(address.len(), |i| path_start + i);
    let plain = address.split('?').next().unwrap_or(address);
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

    fn offer(&self, server: &Server, _: Option<&Area>) -> Result<Vec<Offered>, Fault> {
        let base = server.form.url.trim_end_matches('/');
        let list = server.json(&format!("{base}/collections"))?;
        Ok(list["collections"].as_array().into_iter().flatten()
            .filter(|c| c["itemType"].as_str().is_none_or(|t| t == "feature"))
            .map(described).filter(|o| !o.name.is_empty()).collect())
    }

    fn describe(&self, server: &Server) -> Result<Offered, String> {
        let at = format!("{}/collections/{}", server.form.url.trim_end_matches('/'), server.layer.name);
        let collection = server.json(&at).map_err(Fault::message)?;
        let mut offered = described(&collection);
        let queryables = server.json(&format!("{at}/queryables")).unwrap_or_default();
        offered.said = [crate::sources::fetch::said(&collection), crate::sources::fetch::said(&queryables)].join("\n");
        if let Some(properties) = queryables["properties"].as_object() {
            offered.fields = properties.iter().filter(|(_, p)| p["format"].as_str().is_none_or(|f| !f.starts_with("geometry")) && !p["$ref"].as_str().is_some_and(|r| r.contains("geometry"))).map(|(name, p)| Field {
                name: name.clone(),
                alias: p["title"].as_str().filter(|t| t != name && Some(*t) != p["type"].as_str()).map(str::to_owned),
                description: p["description"].as_str().filter(|d| !d.is_empty()).map(str::to_owned),
                number: matches!(p["type"].as_str(), Some("number" | "integer")),
                date: matches!(p["format"].as_str(), Some("date" | "date-time")),
                values: p["enum"].as_array().into_iter().flatten().filter_map(meaning::text).collect(),
            }).collect();
        }
        Ok(offered)
    }

    fn open<'a>(&self, server: &'a Server<'a>) -> Result<Box<dyn Session + 'a>, String> {
        server.objects_only()?;
        let base = server.form.url.trim_end_matches('/');
        let at = format!("{base}/collections/{}", server.layer.name);
        let collection = server.json(&at).map_err(Fault::message)?;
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
        let mut area = match storage {
            Some(storage) if !stated => storage,
            _ => Frame { code: answer.code.clone(), uri: answer.uri.clone(), north_first: false },
        };
        crs::ensure(&answer.code)?;
        crs::ensure(&area.code)?;
        let items = match link(&collection["links"], "items", &["application/geo+json", "application/json"]) {
            Some(href) => server.next(&at, href).map_err(Fault::message)?,
            None => format!("{at}/items"),
        };
        let probed = probe(server, &items, &mut answer, &mut area);
        if stated {
            let said = server.north_first(false);
            if probed == Ok(true) && (answer.north_first != said || area.north_first != said) {
                let order = |north_first: bool| if north_first { "north-east" } else { "east-north" };
                return Err(format!("axis_order {} · {} {} ({}), {} {} ({})", order(said),
                    tr("de server antwoordt", "the server answers"), order(answer.north_first), answer.code,
                    tr("en leest het gebied", "and reads the area"), order(area.north_first), area.code));
            }
            answer.north_first = said;
            area.north_first = said;
        } else {
            probed?;
        }
        let filters = server.filters();
        let filter = if filters.is_empty() {
            None
        } else {
            let conformance = server.json(&format!("{base}/conformance")).unwrap_or_default();
            let classes: Vec<&str> = conformance["conformsTo"].as_array().into_iter().flatten().filter_map(Json::as_str).collect();
            let can = ["/conf/features-filter", "/conf/cql2-text"].iter().all(|c| classes.iter().any(|k| k.ends_with(c)));
            if can { condition(&filters) } else { None }
        };
        Ok(Box::new(Collection { server, items, answer, area, filter, page: server.page(None) }))
    }
}

impl Session for Collection<'_> {
    fn crs(&self) -> &str {
        &self.answer.code
    }

    fn area_crs(&self) -> &str {
        &self.area.code
    }

    fn north_first(&self) -> bool {
        self.answer.north_first
    }

    fn filtered_there(&self) -> bool {
        self.filter.is_some()
    }

    fn fetch(&mut self, bbox: [f64; 4], room: u64) -> Part {
        let limit = self.page.min(room).max(1);
        let mut params = vec![("limit", limit.to_string()), ("bbox", bbox_param(bbox, self.area.north_first))];
        if let Some(uri) = &self.area.uri {
            params.push(("bbox-crs", uri.clone()));
        }
        if let Some(uri) = &self.answer.uri {
            params.push(("crs", uri.clone()));
        }
        if let Some(filter) = &self.filter {
            params.push(("filter", filter.clone()));
            params.push(("filter-lang", "cql2-text".into()));
        }
        let mut url = http::with_params(&self.items, &params);
        let mut part = Part::default();
        let mut seen = BTreeSet::new();
        loop {
            let fetched = match self.server.get(&url) {
                Ok(fetched) => fetched,
                Err(fault) => return Part { end: fault.into(), ..part },
            };
            if let Some(said) = fetched.content_crs.as_deref().filter(|_| self.server.form.crs.is_none()) {
                if code_of(said).as_deref() != Some(self.answer.code.as_str()) {
                    return Part { end: End::Failed(format!("{} {said}, {} {}", tr("de server antwoordde in", "the server answered in"), tr("gevraagd was", "asked was"), self.answer.code)), ..part };
                }
            }
            let mut page: Json = match serde_json::from_slice(&fetched.body) {
                Ok(page) => page,
                Err(e) => return Part { end: End::Failed(format!("{} ({e})", tr("geen leesbare JSON", "no readable JSON"))), ..part },
            };
            part.matched = part.matched.or(page["numberMatched"].as_u64());
            let Some(features) = page.get_mut("features").and_then(Json::as_array_mut).map(std::mem::take) else {
                return Part { end: End::Failed(tr("antwoord zonder features", "answer without features").into()), ..part };
            };
            let returned = features.len() as u64;
            let fresh = features.iter().filter(|f| seen.insert(self.server.identity(f))).count();
            if returned > 0 && fresh == 0 {
                return Part { end: End::Repeated, ..part };
            }
            part.features.extend(features);
            let next = link(&page["links"], "next", &["application/geo+json", "application/json"]).map(str::to_owned);
            match next {
                None if part.matched.is_none() && returned >= limit => return Part { end: End::Capped, ..part },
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
