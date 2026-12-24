use std::collections::{BTreeMap, BTreeSet};

use serde_json::{json, Value as Json};

use crate::gis::http;
use crate::lang::tr;
use crate::sources::form::{Filter, Meaning};
use crate::sources::fetch::{askable, condition, Answer, Area, End, Fault, Field, Offered, Part, Server, Session, Tally, Technique};
use crate::sources::meaning;

pub struct Reader;

const LONLAT: &str = "EPSG:4326";
const PAGE: u64 = 5000;
const SHAPES: &[&str] = &["point", "multipoint", "line", "multiline", "polygon", "multipolygon", "location"];
const NUMBERS: &[&str] = &["number", "double", "money", "percent"];
const DATES: &[&str] = &["calendar_date", "floating_timestamp", "fixed_timestamp", "date"];

fn dataset_id(segment: &str) -> bool {
    let parts: Vec<&str> = segment.split('-').collect();
    parts.len() == 2 && parts.iter().all(|p| p.len() == 4 && p.bytes().all(|b| b.is_ascii_alphanumeric() && !b.is_ascii_uppercase()))
}

fn split(address: &str) -> Option<(String, String)> {
    let start = address.find("://").map(|i| i + 3)?;
    let path_at = address[start..].find('/').map_or(address.len(), |i| start + i);
    let host = &address[..path_at];
    let path = address[path_at..].split(['?', '#']).next().unwrap_or("");
    let found = path.split('/').filter(|s| !s.is_empty()).rev().find_map(|s| s.split('.').next().filter(|s| dataset_id(s)).map(str::to_owned))?;
    Some((host.to_owned(), found))
}

struct View {
    json: Json,
}

impl View {
    fn get(server: &Server, id: &str) -> Result<View, Fault> {
        let at = format!("{}/api/views/{id}.json", server.form.url.trim_end_matches('/'));
        Ok(View { json: server.json(&at)? })
    }

    fn columns(&self) -> impl Iterator<Item = &Json> {
        self.json["columns"].as_array().into_iter().flatten().filter(|c| c["fieldName"].as_str().is_some_and(|f| !f.starts_with(':')))
    }

    fn shape(&self) -> Option<(String, String)> {
        self.columns().find_map(|c| {
            let kind = c["dataTypeName"].as_str()?;
            SHAPES.contains(&kind).then(|| (c["fieldName"].as_str().unwrap_or_default().to_owned(), kind.to_owned()))
        })
    }

    fn numbers(&self) -> BTreeSet<String> {
        self.columns().filter(|c| c["dataTypeName"].as_str().is_some_and(|t| NUMBERS.contains(&t))).filter_map(|c| c["fieldName"].as_str().map(str::to_owned)).collect()
    }

    fn updated(&self) -> Option<String> {
        crate::sources::fetch::date(&self.json["rowsUpdatedAt"])
    }

    fn said(&self) -> String {
        let v = &self.json;
        let mut lines: Vec<String> = [&v["name"], &v["description"], &v["attribution"], &v["attributionLink"], &v["license"]["name"], &v["license"]["termsLink"], &v["metadata"]["rowLabel"]]
            .iter().filter_map(|j| j.as_str()).filter(|s| !s.trim().is_empty()).map(str::to_owned).collect();
        lines.push(crate::sources::fetch::said(&v["metadata"]["custom_fields"]));
        for c in self.columns() {
            let words: Vec<&str> = [&c["name"], &c["description"]].iter().filter_map(|j| j.as_str()).filter(|s| !s.trim().is_empty()).collect();
            if !words.is_empty() {
                lines.push(format!("{}: {}", c["fieldName"].as_str().unwrap_or_default(), words.join(". ")));
            }
        }
        lines.join("\n")
    }

    fn offered(&self, id: &str) -> Offered {
        let v = &self.json;
        let identifier = v["rowIdentifierColumnId"].as_i64().and_then(|id| self.columns().find(|c| c["id"].as_i64() == Some(id))).and_then(|c| c["fieldName"].as_str()).map(str::to_owned);
        let extent = v["metadata"]["geo"]["bbox"].as_str().and_then(|b| {
            let n: Vec<f64> = b.split(',').filter_map(|x| x.trim().parse().ok()).collect();
            (n.len() == 4).then(|| [n[0], n[1], n[2], n[3]])
        });
        Offered {
            name: id.to_owned(),
            title: v["name"].as_str().unwrap_or_default().to_owned(),
            description: v["description"].as_str().unwrap_or_default().to_owned(),
            crs: vec![LONLAT.into()],
            storage: Some(LONLAT.into()),
            extent,
            fields: self.columns().filter(|c| c["dataTypeName"].as_str().is_some_and(|t| !SHAPES.contains(&t))).map(|c| Field {
                name: c["fieldName"].as_str().unwrap_or_default().to_owned(),
                alias: c["name"].as_str().filter(|n| Some(*n) != c["fieldName"].as_str()).map(str::to_owned),
                description: c["description"].as_str().filter(|d| !d.trim().is_empty()).map(str::to_owned),
                number: c["dataTypeName"].as_str().is_some_and(|t| NUMBERS.contains(&t)),
                date: c["dataTypeName"].as_str().is_some_and(|t| DATES.contains(&t)),
                values: Vec::new(),
                labels: BTreeMap::new(),
            }).collect(),
            identifier,
            said: self.said(),
            ..Offered::default()
        }
    }
}

fn used(server: &Server) -> Option<BTreeSet<String>> {
    let mut fields = server.form.meaning(&server.layer.name)?.fields_read();
    fields.extend(server.filters().iter().map(|f| f.field.clone()));
    (!fields.is_empty()).then_some(fields)
}

struct Dataset<'a> {
    server: &'a Server<'a>,
    resource: String,
    shape: (String, String),
    select: Option<String>,
    filter: Option<String>,
    numbers: BTreeSet<String>,
    updated: Option<String>,
    numbered_by_row: bool,
    page: u64,
}

impl Dataset<'_> {
    fn within(&self, b: [f64; 4]) -> String {
        let (column, kind) = &self.shape;
        if kind == "point" || kind == "location" {
            format!("within_box({column}, {}, {}, {}, {})", b[3], b[0], b[1], b[2])
        } else {
            format!("intersects({column}, 'POLYGON(({w} {s}, {e} {s}, {e} {n}, {w} {n}, {w} {s}))')", w = b[0], s = b[1], e = b[2], n = b[3])
        }
    }

    fn query(&self, bbox: [f64; 4], filter: Option<&str>) -> String {
        match filter {
            Some(filter) => format!("{} AND ({filter})", self.within(bbox)),
            None => self.within(bbox),
        }
    }

    fn count(&self, filter: &str) -> Result<u64, Fault> {
        let url = http::with_params(&format!("{}.json", self.resource), &[("$select", "count(*) AS n".into()), ("$where", filter.to_owned())]);
        let answer = self.server.json(&url)?;
        answer[0]["n"].as_str().and_then(|n| n.parse().ok()).or_else(|| answer[0]["n"].as_u64())
            .ok_or_else(|| Fault::Failed(tr("de portal gaf geen telling", "the portal gave no count").into()))
    }

    fn typed(&self, feature: &mut Json) {
        if let Some(properties) = feature["properties"].as_object_mut() {
            for (name, value) in properties.iter_mut() {
                if self.numbers.contains(name) {
                    if let Some(number) = meaning::as_number(value) {
                        *value = number;
                    }
                }
            }
        }
    }
}

impl Technique for Reader {
    fn own_ids_last(&self) -> bool {
        false
    }

    fn recognise(&self, address: &str, answer: Option<&Answer>) -> Option<(String, Option<String>)> {
        if let Some((host, id)) = split(address) {
            let path = address.to_ascii_lowercase();
            if path.contains("/resource/") || path.contains("/api/views/") || path.contains("/d/") || answer.is_some_and(|a| a.text.to_ascii_lowercase().contains("socrata")) {
                return Some((host, Some(id)));
            }
        }
        let json = answer?.json;
        let id = json["id"].as_str().filter(|id| dataset_id(id))?;
        (json["viewType"].is_string() && json["columns"].is_array()).then(|| split(address).map_or_else(|| (address.to_owned(), Some(id.to_owned())), |(host, _)| (host, Some(id.to_owned()))))
    }

    fn offer(&self, server: &Server, _: Option<&Area>) -> Result<Vec<Offered>, Fault> {
        if !server.layer.name.is_empty() {
            let view = View::get(server, &server.layer.name)?;
            return Ok(vec![view.offered(&server.layer.name)]);
        }
        let host = server.form.url.split("://").nth(1).unwrap_or_default().trim_end_matches('/');
        let url = http::with_params(&format!("{}/api/catalog/v1", server.form.url.trim_end_matches('/')), &[("domains", host.to_owned()), ("only", "dataset".into()), ("limit", "100".into())]);
        let list = server.json(&url)?;
        Ok(list["results"].as_array().into_iter().flatten().filter(|r| {
            r["resource"]["columns_datatype"].as_array().into_iter().flatten().filter_map(Json::as_str).any(|t| SHAPES.contains(&t.to_ascii_lowercase().as_str()))
        }).filter_map(|r| Some(Offered {
            name: r["resource"]["id"].as_str()?.to_owned(),
            title: r["resource"]["name"].as_str().unwrap_or_default().to_owned(),
            description: r["resource"]["description"].as_str().unwrap_or_default().to_owned(),
            crs: vec![LONLAT.into()],
            ..Offered::default()
        })).collect())
    }

    fn describe(&self, server: &Server) -> Result<Offered, Fault> {
        Ok(View::get(server, &server.layer.name)?.offered(&server.layer.name))
    }

    fn open<'a>(&self, server: &'a Server<'a>) -> Result<Box<dyn Session + 'a>, Fault> {
        server.objects_only()?;
        if let Some(want) = server.form.request_crs.as_deref().filter(|c| *c != LONLAT) {
            return Err(format!("{want} · {}", tr("een Socrata-portaal levert alleen in lengte en breedte (EPSG:4326)", "a Socrata portal delivers only in longitude and latitude (EPSG:4326)")).into());
        }
        let id = &server.layer.name;
        let view = View::get(server, id)?;
        let shape = view.shape().ok_or_else(|| format!("{id} · {}", tr("deze dataset heeft geen kolom met een vorm", "this dataset has no column with a shape")))?;
        let select = used(server).map(|mut fields| {
            fields.insert(shape.0.clone());
            std::iter::once(":id".to_owned()).chain(fields).collect::<Vec<_>>().join(",")
        });
        let filters = server.filters();
        Ok(Box::new(Dataset {
            server,
            resource: format!("{}/resource/{id}", server.form.url.trim_end_matches('/')),
            numbers: view.numbers(),
            updated: view.updated(),
            numbered_by_row: server.form.meaning(id).is_none_or(Meaning::numbered_by_own_id),
            filter: condition(&filters),
            select,
            shape,
            page: server.page(Some(PAGE)),
        }))
    }
}

impl Session for Dataset<'_> {
    fn crs(&self) -> &str {
        LONLAT
    }

    fn stored(&self) -> Option<&str> {
        Some(LONLAT)
    }

    fn north_first(&self) -> bool {
        false
    }

    fn filtered_there(&self) -> Vec<&Filter> {
        askable(&self.server.filters())
    }

    fn count_where(&self, bbox: [f64; 4], filters: &[&Filter]) -> Option<u64> {
        self.count(&self.query(bbox, condition(filters).as_deref())).ok()
    }

    fn tally(&self, fields: &[&str], filters: &[&Filter], most: u64) -> Option<Result<Tally, Fault>> {
        const COUNTED: &str = "ois_n";
        let mut params = vec![
            ("$select", format!("{},count(*) AS {COUNTED}", fields.join(","))),
            ("$group", fields.join(",")),
            ("$order", format!("{COUNTED} DESC")),
            ("$limit", most.to_string()),
        ];
        params.extend(condition(filters).map(|c| ("$where", c)));
        Some(self.server.json(&http::with_params(&format!("{}.json", self.resource), &params)).map(|answer| {
            let rows: Vec<_> = answer.as_array().into_iter().flatten().map(|given| {
                let counted = meaning::number(&given[COUNTED]).map(|n| n as u64);
                let mut row = json!({"properties": given});
                self.typed(&mut row);
                (row["properties"].as_object().cloned().unwrap_or_default(), counted)
            }).collect();
            let whole = (rows.len() as u64) < most;
            Tally { rows, whole }
        }))
    }

    fn fetch(&mut self, bbox: [f64; 4], room: u64) -> Part {
        let filter = self.query(bbox, self.filter.as_deref());
        let matched = match self.count(&filter) {
            Ok(n) => n,
            Err(fault) => return Part { end: fault.into(), ..Part::default() },
        };
        let mut part = Part { matched: Some(matched), ..Part::default() };
        let mut seen = BTreeSet::new();
        let mut offset = 0u64;
        while offset < matched {
            let limit = self.page.min(room.saturating_sub(part.features.len() as u64)).max(1);
            let mut params = vec![("$where", filter.clone()), ("$order", ":id".into()), ("$limit", limit.to_string()), ("$offset", offset.to_string())];
            params.push(("$select", self.select.clone().unwrap_or_else(|| "*,:id".into())));
            let url = http::with_params(&format!("{}.geojson", self.resource), &params);
            let mut page = match self.server.json(&url) {
                Ok(page) => page,
                Err(fault) => return Part { end: fault.into(), ..part },
            };
            let Some(features) = page.get_mut("features").and_then(Json::as_array_mut).map(std::mem::take) else {
                return Part { end: End::Failed(Fault::Failed(tr("antwoord zonder features", "answer without features").into())), ..part };
            };
            let returned = features.len() as u64;
            let mut fresh = 0;
            for mut feature in features {
                let row = feature["properties"].as_object_mut().and_then(|p| p.remove(":id")).unwrap_or_default();
                if meaning::text(&row).is_none_or(|id| seen.insert(id)) {
                    fresh += 1;
                    self.typed(&mut feature);
                    if self.numbered_by_row {
                        feature["id"] = row;
                    }
                    part.features.push(feature);
                }
            }
            if returned > 0 && fresh == 0 {
                return Part { end: End::Repeated, ..part };
            }
            if returned == 0 {
                return part;
            }
            offset += returned;
            if part.features.len() as u64 >= room && offset < matched {
                return Part { end: End::Capped, ..part };
            }
        }
        part
    }

    fn updated(&self) -> Option<String> {
        self.updated.clone()
    }
}
