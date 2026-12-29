use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};

use serde_json::{json, Value as Json};

use crate::gis::{crs, globe, http};
use crate::lang::tr;
use crate::sources::fetch::{Answer, Area, End, Fault, Field, Offered, OwnerSays, Part, Server, Session, Tally, Technique, askable, condition, may_be_cut_off};
use crate::sources::form::{self, Filter};
use crate::sources::meaning::text;

pub struct Reader;

const NAMED: &str = "@name";

type Coded = BTreeMap<String, String>;

#[derive(Default)]
struct Domains {
    shared: BTreeMap<String, Coded>,
    subtype_field: Option<String>,
    subtypes: BTreeMap<String, (String, BTreeMap<String, Coded>)>,
}

fn coded(domain: &Json) -> Option<Coded> {
    let values = domain["codedValues"].as_array()?;
    Some(values.iter().filter_map(|c| Some((text(&c["code"])?, c["name"].as_str()?.to_owned()))).collect())
}

impl Domains {
    fn of(layer: &Json) -> Domains {
        let shared = layer["fields"].as_array().into_iter().flatten()
            .filter_map(|f| Some((f["name"].as_str()?.to_owned(), coded(&f["domain"])?)))
            .collect();
        let subtypes = layer["types"].as_array().or(layer["subtypes"].as_array()).into_iter().flatten().filter_map(|t| {
            let code = text(&t["id"]).or_else(|| text(&t["code"]))?;
            let domains = t["domains"].as_object().into_iter().flatten().filter_map(|(field, d)| Some((field.clone(), coded(d)?))).collect();
            Some((code, (t["name"].as_str().unwrap_or_default().to_owned(), domains)))
        }).collect();
        let subtype_field = layer["typeIdField"].as_str().or(layer["subtypeField"].as_str()).filter(|f| !f.is_empty()).map(str::to_owned);
        Domains { shared, subtype_field, subtypes }
    }

    fn name(&self, properties: &mut serde_json::Map<String, Json>) {
        let subtype_field = self.subtype_field.as_ref().and_then(|wanted| properties.keys().find(|k| k.eq_ignore_ascii_case(wanted)).cloned());
        let subtype = subtype_field.as_ref().and_then(|f| text(&properties[f.as_str()])).and_then(|code| self.subtypes.get(&code));
        let mut named = Vec::new();
        if let (Some(field), Some((name, _))) = (&subtype_field, subtype) {
            named.push((field.clone(), name.clone()));
        }
        for (field, value) in properties.iter() {
            let domain = subtype.and_then(|(_, domains)| domains.get(field)).or_else(|| self.shared.get(field));
            if let Some(name) = domain.and_then(|d| d.get(&text(value)?)) {
                named.push((field.clone(), name.clone()));
            }
        }
        for (field, name) in named {
            properties.insert(format!("{field}{NAMED}"), Json::String(name));
        }
    }

    fn said(&self) -> String {
        let coded = self.shared.iter().chain(self.subtypes.values().flat_map(|(_, domains)| domains));
        let lines: BTreeSet<String> = coded.flat_map(|(field, codes)| codes.iter().map(move |(code, name)| format!("{field}: {code} = {name}"))).collect();
        lines.into_iter().collect::<Vec<_>>().join("\n")
    }

    fn labels(&self, field: &str) -> Coded {
        let coded = self.shared.get(field).into_iter().chain(self.subtypes.values().filter_map(|(_, domains)| domains.get(field)));
        let mut names: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for (code, name) in coded.flatten() {
            names.entry(code.clone()).or_default().insert(name.clone());
        }
        if self.subtype_field.as_ref().is_some_and(|f| f.eq_ignore_ascii_case(field)) {
            for (code, (name, _)) in &self.subtypes {
                names.entry(code.clone()).or_default().insert(name.clone());
            }
        }
        names.into_iter().map(|(code, names)| (code, names.into_iter().collect::<Vec<_>>().join(" / "))).collect()
    }

    fn told_by_code(&self, field: &str) -> bool {
        self.subtype_field.is_none() || self.subtypes.values().all(|(_, domains)| !domains.contains_key(field))
    }

    fn fields(&self) -> Vec<Field> {
        let mut names: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for (field, coded) in self.shared.iter().chain(self.subtypes.values().flat_map(|(_, domains)| domains.iter())) {
            names.entry(field.clone()).or_default().extend(coded.values().cloned());
        }
        if let Some(field) = &self.subtype_field {
            names.entry(field.clone()).or_default().extend(self.subtypes.values().map(|(name, _)| name.clone()));
        }
        names.into_iter().map(|(field, values)| Field {
            name: format!("{field}{NAMED}"),
            description: Some(format!("{} {field}", tr("de naam bij de code in", "the name for the code in"))),
            values: values.into_iter().collect(),
            ..Field::default()
        }).collect()
    }
}

struct Layer<'a> {
    server: &'a Server<'a>,
    query: String,
    crs: String,
    wkid: u32,
    area: String,
    area_wkid: u32,
    oid: String,
    domains: Domains,
    page: u64,
    paging: bool,
    ordered: bool,
    counts_by_value: bool,
    z: bool,
    condition: Option<String>,
    wants_a_condition: Cell<Option<bool>>,
    updated: Option<String>,
}

pub(crate) fn fault(json: &Json) -> Option<Fault> {
    let error = json.get("error")?;
    let says = format!("ArcGIS {} · {}", error["code"], error["message"].as_str().unwrap_or_default());
    Some(match error["code"].as_i64() {
        Some(401 | 403 | 498 | 499) => Fault::Locked(says),
        Some(429) => Fault::Answered { status: 429, wait: None, says },
        _ => Fault::Refused(says),
    })
}

fn answer(server: &Server, url: &str) -> Result<Json, Fault> {
    let json = server.json_at_any_length(url)?;
    fault(&json).map_or(Ok(json), Err)
}

fn exceeded(page: &Json) -> bool {
    page["exceededTransferLimit"] == true || page["properties"]["exceededTransferLimit"] == true
}

fn service_of(address: &str) -> Option<(String, Option<String>)> {
    let plain = address.split('?').next().unwrap_or(address).trim_end_matches('/');
    let lower = plain.to_ascii_lowercase();
    let end = ["/featureserver", "/mapserver"].iter().filter_map(|s| lower.find(s).map(|i| i + s.len())).min()?;
    if lower[end..].chars().next().is_some_and(|c| c != '/') {
        return None;
    }
    let next = plain[end..].trim_start_matches('/').split('/').next().unwrap_or_default();
    if !next.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some((plain[..end].to_owned(), (!next.is_empty()).then(|| next.to_owned())))
}

fn numeric(kind: &str) -> bool {
    matches!(kind, "esriFieldTypeDouble" | "esriFieldTypeSingle" | "esriFieldTypeInteger" | "esriFieldTypeSmallInteger" | "esriFieldTypeBigInteger" | "esriFieldTypeOID")
}

pub(crate) fn wkid_of(layer: &Json) -> Option<u32> {
    let wkid = [&layer["sourceSpatialReference"], &layer["extent"]["spatialReference"], &layer["spatialReference"]].into_iter()
        .find_map(|sr| sr["latestWkid"].as_u64().or_else(|| sr["wkid"].as_u64()))?;
    match wkid {
        102100 | 102113 => Some(3857),
        other => u32::try_from(other).ok(),
    }
}

const LONLAT: u64 = 4326;

pub fn lonlat_extent(service: &Json, named: &str) -> Option<[f64; 4]> {
    let e = &service[named];
    let b = [e["xmin"].as_f64()?, e["ymin"].as_f64()?, e["xmax"].as_f64()?, e["ymax"].as_f64()?];
    let wkid = [&e["spatialReference"], &service["spatialReference"]].into_iter()
        .find_map(|sr| sr["latestWkid"].as_u64().or_else(|| sr["wkid"].as_u64()))
        .map(|w| if matches!(w, 102100 | 102113) { 3857 } else { w })?;
    lonlat(b, &format!("EPSG:{wkid}"))
}

fn lonlat(b: [f64; 4], from: &str) -> Option<[f64; 4]> {
    let code = crs::ensure(from).ok()?.code;
    let t = crs::Transformer::new(&code, "EPSG:4326").ok()?;
    let along = |from: f64, to: f64, step: u32| from + (to - from) * f64::from(step) / 4.0;
    let rows: Vec<Vec<[f64; 2]>> = (0..=4).map(|row| (0..=4).map(|column| t.apply([along(b[0], b[2], column), along(b[1], b[3], row)]).ok()).collect()).collect::<Option<_>>()?;
    let past_the_line = rows.iter().any(|row| row.windows(2).any(|p| (p[1][0] - p[0][0]).abs() > 180.0));
    let mut around = globe::Around::default();
    rows.into_iter().flatten().for_each(|p| around.point(p));
    around.tightest().map(|b| if past_the_line && b[2] <= 180.0 { [-180.0, b[1], 180.0, b[3]] } else { b })
}

fn counted(server: &Server, offered: &[Offered], here: Option<&Area>) -> BTreeMap<String, u64> {
    let service = server.form.url.split('?').next().unwrap_or_default().trim_end_matches('/');
    if offered.len() < 2 || !service.to_ascii_lowercase().ends_with("/featureserver") {
        return BTreeMap::new();
    }
    let every: serde_json::Map<String, Json> = offered.iter().map(|o| (o.name.clone(), Json::from("1=1"))).collect();
    let mut params = vec![("f", "json".to_owned()), ("returnCountOnly", "true".into()), ("layerDefs", Json::Object(every).to_string())];
    if let Some(area) = here {
        let Some(b) = lonlat(area.bbox, &area.crs).map(globe::span) else { return BTreeMap::new() };
        params.extend([
            ("geometry", format!("{},{},{},{}", b[0], b[1], b[2], b[3])),
            ("geometryType", "esriGeometryEnvelope".into()),
            ("inSR", "4326".into()),
            ("spatialRel", "esriSpatialRelIntersects".into()),
        ]);
    }
    let Ok(counts) = answer(server, &http::with_params(&format!("{service}/query"), &params)) else { return BTreeMap::new() };
    counts["layers"].as_array().into_iter().flatten()
        .filter_map(|l| Some((l["id"].as_u64()?.to_string(), l["count"].as_u64()?)))
        .collect()
}

impl Technique for Reader {
    fn recognise(&self, address: &str, answer: Option<&Answer>) -> Option<(String, Option<String>)> {
        let found = service_of(address)?;
        match answer.map(|a| a.json) {
            Some(json) if json.is_object() && json.get("currentVersion").is_none() && json.get("error").is_none() => None,
            _ => Some(found),
        }
    }

    fn owner_says(&self, form: &crate::sources::form::Form, caller: &http::Caller) -> OwnerSays {
        super::arcgis::owner_says(form, caller)
    }

    fn offer(&self, server: &Server, here: Option<&Area>) -> Result<Vec<Offered>, Fault> {
        let root = super::arcgis::described(server, &server.form.url, answer)?;
        let mut offered: Vec<Offered> = root["layers"].as_array().into_iter().flatten()
            .filter(|l| l["subLayerIds"].is_null() && l["type"].as_str().is_none_or(|t| t.contains("Feature")))
            .filter_map(|l| Some(Offered { name: l["id"].as_u64()?.to_string(), title: l["name"].as_str().unwrap_or_default().to_owned(), ..Offered::default() }))
            .collect();
        let counts = counted(server, &offered, here);
        for o in &mut offered {
            o.count = counts.get(&o.name).copied();
        }
        Ok(offered)
    }

    fn describe(&self, server: &Server) -> Result<Offered, Fault> {
        let at = format!("{}/{}", server.form.url.trim_end_matches('/'), server.layer.name);
        let layer = super::arcgis::described(server, &at, answer)?;
        let storage = wkid_of(&layer).map(|w| format!("EPSG:{w}"));
        let domains = Domains::of(&layer);
        let mut fields: Vec<Field> = layer["fields"].as_array().into_iter().flatten()
            .filter(|f| f["type"] != "esriFieldTypeGeometry")
            .filter_map(|f| {
                let name = f["name"].as_str()?.to_owned();
                Some(Field {
                    alias: f["alias"].as_str().filter(|a| *a != name).map(str::to_owned),
                    description: f["description"].as_str().filter(|d| !d.is_empty()).map(str::to_owned),
                    number: numeric(f["type"].as_str().unwrap_or_default()),
                    date: f["type"] == "esriFieldTypeDate",
                    values: f["domain"]["codedValues"].as_array().into_iter().flatten().filter_map(|c| crate::sources::meaning::text(&c["code"])).collect(),
                    labels: domains.labels(&name),
                    name,
                })
            }).collect();
        fields.extend(domains.fields());
        Ok(Offered {
            objects_in: None,
            sheet: None,
            cell: None,
            name: server.layer.name.clone(),
            title: layer["name"].as_str().unwrap_or_default().to_owned(),
            description: layer["description"].as_str().unwrap_or_default().to_owned(),
            crs: storage.iter().cloned().collect(),
            storage,
            extent: lonlat_extent(&layer, "extent"),
            fields,
            identifier: layer["objectIdField"].as_str().map(str::to_owned),
            count: None,
            size: None,
            said: format!("{}\n{}", crate::sources::fetch::said(&layer), domains.said()),
        })
    }

    fn key(&self) -> Option<form::Key> {
        Some(form::Key { name: "token".into(), place: form::KeyIn::Query, origins: Vec::new() })
    }

    fn open<'a>(&self, server: &'a Server<'a>) -> Result<Box<dyn Session + 'a>, Fault> {
        server.objects_only()?;
        let at = format!("{}/{}", server.form.url.trim_end_matches('/'), server.layer.name);
        let layer = super::arcgis::described(server, &at, answer)?;
        let formats: Vec<&str> = layer["supportedQueryFormats"].as_str().unwrap_or_default().split(',').map(str::trim).collect();
        if !formats.iter().any(|f| f.eq_ignore_ascii_case("json")) {
            return Err(format!("{} · {} {}", server.layer.name, tr("geeft geen JSON; de laag geeft", "gives no JSON; the layer gives"), formats.join(", ")).into());
        }
        let fields: Vec<&Json> = layer["fields"].as_array().into_iter().flatten().collect();
        let oid = layer["objectIdField"].as_str()
            .or_else(|| fields.iter().find(|f| f["type"] == "esriFieldTypeOID").and_then(|f| f["name"].as_str()))
            .ok_or_else(|| format!("{} · {}", server.layer.name, tr("de laag noemt geen objectnummer", "the layer names no object id")))?
            .to_owned();
        let names: Vec<&str> = fields.iter().filter_map(|f| f["name"].as_str()).collect();
        let filters = server.filters();
        if let Some(unknown) = filters.iter().find(|f| !names.contains(&f.field.as_str())) {
            return Err(format!("{} · {} {}", unknown.field, tr("is geen veld van deze laag; velden:", "is not a field of this layer; fields:"), names.join(", ")).into());
        }
        let references = [&layer["sourceSpatialReference"], &layer["extent"]["spatialReference"], &layer["spatialReference"]];
        let numbered = references.into_iter().find_map(|sr| sr["latestWkid"].as_u64().or_else(|| sr["wkid"].as_u64()));
        let only_described = references.into_iter().any(|sr| sr["wkt"].is_string() || sr["wkt2"].is_string());
        let area_wkid = match numbered.or(only_described.then_some(LONLAT)) {
            Some(102100 | 102113) => 3857,
            Some(wkid) => u32::try_from(wkid).map_err(|e| e.to_string())?,
            None => return Err(format!("{} · {}", server.layer.name, tr("de laag noemt geen coördinatenstelsel", "the layer names no coordinate reference system")).into()),
        };
        let wkid = match &server.form.request_crs {
            Some(want) => form::epsg(want).ok_or_else(|| format!("{want} · EPSG:nnnn"))?,
            None => area_wkid,
        };
        let (code, area) = (format!("EPSG:{wkid}"), format!("EPSG:{area_wkid}"));
        crs::ensure(&code)?;
        crs::ensure(&area)?;
        let abilities = &layer["advancedQueryCapabilities"];
        let updated = ["dataLastEditDate", "lastEditDate"].into_iter().find_map(|at| crate::sources::fetch::date(&layer["editingInfo"][at]));
        Ok(Box::new(Layer {
            server,
            query: format!("{at}/query"),
            crs: code,
            wkid,
            area,
            area_wkid,
            oid,
            domains: Domains::of(&layer),
            page: server.page(layer["maxRecordCount"].as_u64()),
            paging: abilities["supportsPagination"] == true,
            ordered: abilities["supportsOrderBy"] == true,
            counts_by_value: abilities["supportsStatistics"] == true || layer["supportsStatistics"] == true,
            z: layer["hasZ"] == true,
            condition: condition(&filters),
            wants_a_condition: Cell::new(None),
            updated,
        }))
    }
}

fn position(point: &Json) -> Option<Json> {
    let (x, y) = (point["x"].as_f64()?, point["y"].as_f64()?);
    Some(match point["z"].as_f64() {
        Some(z) => json!([x, y, z]),
        None => json!([x, y]),
    })
}

fn signed_area(ring: &[Json]) -> f64 {
    let at = |p: &Json, i: usize| p[i].as_f64().unwrap_or(0.0);
    ring.iter().zip(ring.iter().cycle().skip(1)).map(|(p, q)| at(p, 0) * at(q, 1) - at(q, 0) * at(p, 1)).sum::<f64>() / 2.0
}

fn inside(ring: &[Json], p: &Json) -> bool {
    let at = |p: &Json, i: usize| p[i].as_f64().unwrap_or(f64::NAN);
    let (x, y) = (at(p, 0), at(p, 1));
    let mut odd = false;
    for (a, b) in ring.iter().zip(ring.iter().cycle().skip(1)) {
        let (ax, ay, bx, by) = (at(a, 0), at(a, 1), at(b, 0), at(b, 1));
        if (ay > y) != (by > y) && x < ax + (y - ay) * (bx - ax) / (by - ay) {
            odd = !odd;
        }
    }
    odd
}

fn polygon(rings: &[Json]) -> Json {
    let rings: Vec<&Vec<Json>> = rings.iter().filter_map(Json::as_array).filter(|r| r.len() >= 4).collect();
    let (outers, holes): (Vec<&Vec<Json>>, Vec<&Vec<Json>>) = rings.iter().partition(|r| signed_area(r) <= 0.0);
    let (outers, holes) = if outers.is_empty() { (holes, Vec::new()) } else { (outers, holes) };
    let mut polygons: Vec<Vec<&Vec<Json>>> = outers.iter().map(|o| vec![*o]).collect();
    for hole in holes {
        let around = outers.iter().enumerate().filter(|(_, o)| hole.first().is_some_and(|p| inside(o, p)))
            .min_by(|(_, a), (_, b)| signed_area(a).abs().total_cmp(&signed_area(b).abs())).map(|(i, _)| i);
        match around {
            Some(i) => polygons[i].push(hole),
            None => polygons.push(vec![hole]),
        }
    }
    match polygons.as_slice() {
        [one] => json!({"type": "Polygon", "coordinates": one}),
        _ => json!({"type": "MultiPolygon", "coordinates": polygons}),
    }
}

fn geometry(g: &Json) -> Json {
    if let Some(p) = position(g) {
        return json!({"type": "Point", "coordinates": p});
    }
    if let Some(points) = g["points"].as_array() {
        return json!({"type": "MultiPoint", "coordinates": points});
    }
    if let Some(paths) = g["paths"].as_array() {
        return match paths.as_slice() {
            [one] => json!({"type": "LineString", "coordinates": one}),
            _ => json!({"type": "MultiLineString", "coordinates": paths}),
        };
    }
    match g["rings"].as_array() {
        Some(rings) if !rings.is_empty() => polygon(rings),
        _ => Json::Null,
    }
}

fn feature(raw: &Json, oid: &str, domains: &Domains) -> Json {
    let mut properties = raw["attributes"].as_object().cloned().unwrap_or_default();
    domains.name(&mut properties);
    json!({"type": "Feature", "id": raw["attributes"][oid], "properties": properties, "geometry": geometry(&raw["geometry"])})
}

impl Layer<'_> {
    fn ask(&self, bbox: [f64; 4], more: &[(&str, String)]) -> Result<Json, Fault> {
        if let Some(condition) = &self.condition {
            return self.ask_where(Some(condition), bbox, more);
        }
        let every = Some("1=1");
        if let Some(wanted) = self.wants_a_condition.get() {
            return self.ask_where(every.filter(|_| wanted), bbox, more);
        }
        let (answer, wanted) = match self.ask_where(None, bbox, more) {
            Ok(answer) => (answer, false),
            Err(fault @ (Fault::Refused(_) | Fault::Answered { .. })) => (self.ask_where(every, bbox, more).map_err(|_| fault)?, true),
            Err(fault) => return Err(fault),
        };
        self.wants_a_condition.set(Some(wanted));
        Ok(answer)
    }

    fn ask_where(&self, condition: Option<&str>, bbox: [f64; 4], more: &[(&str, String)]) -> Result<Json, Fault> {
        let mut params = vec![
            ("f", "json".to_owned()),
            ("geometry", format!("{},{},{},{}", bbox[0], bbox[1], bbox[2], bbox[3])),
            ("geometryType", "esriGeometryEnvelope".into()),
            ("inSR", self.area_wkid.to_string()),
            ("spatialRel", "esriSpatialRelIntersects".into()),
        ];
        params.extend(condition.map(|c| ("where", c.to_owned())));
        params.extend(more.iter().cloned());
        answer(self.server, &http::with_params(&self.query, &params))
    }
}

impl Layer<'_> {
    fn by_ids(&self, bbox: [f64; 4], room: u64, out: &[(&str, String)], matched: Option<u64>) -> Option<Part> {
        let mut part = Part { matched, ..Part::default() };
        let mut ids: Vec<u64> = match self.ask(bbox, &[("returnIdsOnly", "true".into())]) {
            Ok(answer) => answer["objectIds"].as_array()?.iter().filter_map(Json::as_u64).collect(),
            Err(fault) => return Some(Part { end: fault.into(), ..part }),
        };
        ids.sort_unstable();
        ids.dedup();
        let wanted = ids.len().min(usize::try_from(room).unwrap_or(usize::MAX));
        for chunk in ids[..wanted].chunks(usize::try_from(self.page.max(1)).unwrap_or(1000)) {
            let mut ask = out.to_vec();
            ask.push(("objectIds", chunk.iter().map(u64::to_string).collect::<Vec<_>>().join(",")));
            let page = match self.ask(bbox, &ask) {
                Ok(page) => page,
                Err(fault) => return Some(Part { end: fault.into(), ..part }),
            };
            let features: Vec<Json> = page["features"].as_array().into_iter().flatten().map(|f| feature(f, &self.oid, &self.domains)).collect();
            if features.len() < chunk.len() {
                let said = format!("{} {} {} {}", tr("de server gaf", "the server gave"), features.len(), tr("van de gevraagde objectnummers:", "of the object ids asked:"), chunk.len());
                part.features.extend(features);
                return Some(Part { end: End::Failed(said.into()), ..part });
            }
            part.features.extend(features);
        }
        Some(Part { end: if wanted < ids.len() { End::Capped } else { End::All }, ..part })
    }
}

impl Session for Layer<'_> {
    fn crs(&self) -> &str {
        &self.crs
    }

    fn stored(&self) -> Option<&str> {
        Some(&self.area)
    }

    fn area_crs(&self) -> &str {
        &self.area
    }

    fn north_first(&self) -> bool {
        self.server.north_first(false)
    }

    fn filtered_there(&self) -> Vec<&Filter> {
        askable(&self.server.filters())
    }

    fn count_where(&self, bbox: [f64; 4], filters: &[&Filter]) -> Option<u64> {
        self.ask_where(Some(&condition(filters).unwrap_or_else(|| "1=1".into())), bbox, &[("returnCountOnly", "true".into())]).ok()?["count"].as_u64()
    }

    fn updated(&self) -> Option<String> {
        self.updated.clone()
    }

    fn tally(&self, fields: &[&str], filters: &[&Filter], most: u64) -> Option<Result<Tally, Fault>> {
        const COUNTED: &str = "ois_n";
        let plain: Vec<&str> = fields.iter().map(|f| f.strip_suffix(NAMED).unwrap_or(f)).collect();
        if !self.counts_by_value || !self.ordered || filters.iter().any(|f| f.field.ends_with(NAMED)) || fields.iter().zip(&plain).any(|(f, p)| f != p && !self.domains.told_by_code(p)) {
            return None;
        }
        let statistics = json!([{"statisticType": "count", "onStatisticField": self.oid, "outStatisticFieldName": COUNTED}]);
        let mut params = vec![
            ("f", "json".to_owned()),
            ("orderByFields", format!("{COUNTED} DESC")),
            ("where", condition(filters).unwrap_or_else(|| "1=1".into())),
            ("outStatistics", statistics.to_string()),
            ("groupByFieldsForStatistics", plain.join(",")),
            ("returnGeometry", "false".into()),
        ];
        if self.paging {
            params.push(("resultRecordCount", most.to_string()));
        }
        Some(answer(self.server, &http::with_params(&self.query, &params)).and_then(|page| {
            let groups = page["features"].as_array().ok_or_else(|| Fault::Failed(tr("antwoord zonder features", "answer without features").into()))?;
            let rows: Vec<_> = groups.iter().filter_map(|g| g["attributes"].as_object()).map(|given| {
                let of = |name: &str| given.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.clone()).unwrap_or_default();
                let mut row: serde_json::Map<String, Json> = plain.iter().map(|f| ((*f).to_owned(), of(f))).collect();
                self.domains.name(&mut row);
                (row, of(COUNTED).as_u64())
            }).collect();
            let whole = !exceeded(&page) && (rows.len() as u64) < most;
            Ok(Tally { rows, whole })
        }))
    }

    fn fetch(&mut self, bbox: [f64; 4], room: u64) -> Part {
        let count = match self.ask(bbox, &[("returnCountOnly", "true".into())]) {
            Ok(answer) => answer["count"].as_u64(),
            Err(fault) => return Part { end: fault.into(), ..Part::default() },
        };
        let mut part = Part { matched: count, ..Part::default() };
        if count == Some(0) {
            return part;
        }
        let mut out = vec![("outFields", "*".to_owned()), ("returnGeometry", "true".into()), ("outSR", self.wkid.to_string())];
        if self.z {
            out.push(("returnZ", "true".into()));
        }
        if !self.paging {
            return self.by_ids(bbox, room, &out, count).unwrap_or_else(|| match self.ask(bbox, &out) {
                Ok(page) => {
                    part.features = page["features"].as_array().into_iter().flatten().map(|f| feature(f, &self.oid, &self.domains)).collect();
                    let cut_off = exceeded(&page) || count.is_none() && may_be_cut_off(part.features.len() as u64, self.page);
                    Part { end: if cut_off { End::Capped } else { End::All }, ..part }
                }
                Err(fault) => Part { end: fault.into(), ..part },
            });
        }
        if self.ordered {
            out.push(("orderByFields", self.oid.clone()));
        }
        let mut seen = BTreeSet::new();
        let (mut from, mut used_up) = (0, 0);
        loop {
            let size = self.page.min(room.saturating_sub(part.features.len() as u64)).max(1);
            let mut ask = out.clone();
            ask.extend([("resultOffset", from.to_string()), ("resultRecordCount", size.to_string())]);
            let page = match self.ask(bbox, &ask) {
                Ok(page) => page,
                Err(fault) => return Part { end: fault.into(), ..part },
            };
            let features: Vec<Json> = page["features"].as_array().into_iter().flatten().map(|f| feature(f, &self.oid, &self.domains)).collect();
            let fresh = features.iter().filter(|f| seen.insert(Server::told_by(f))).count();
            if fresh == 0 && from < used_up {
                from = used_up;
                continue;
            }
            if features.is_empty() {
                return part;
            }
            if fresh == 0 {
                return Part { end: End::Repeated, ..part };
            }
            let cut_off = exceeded(&page) || count.is_none() && may_be_cut_off(features.len() as u64, size);
            used_up = used_up.max(from + size);
            from += features.len() as u64;
            part.features.extend(features);
            if !cut_off {
                return part;
            }
            if part.features.len() as u64 >= room {
                return Part { end: End::Capped, ..part };
            }
        }
    }
}
