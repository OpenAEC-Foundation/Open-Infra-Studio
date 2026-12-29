use serde_json::Value as Json;

use crate::gis::http;
use crate::lang::tr;
use crate::sources::fetch::{self, Answer, Area, End, Fault, Field, Offered, Part, Server, Session, Tally, Technique};
use crate::sources::form::{Filter, Op};

pub struct Reader;

const LONLAT: &str = "EPSG:4326";
const CATALOGUE: &str = "/api/explore/v2.1/catalog/datasets";
const SHAPES: &[&str] = &["geo_shape", "geo_point_2d"];
const NUMBERS: &[&str] = &["int", "double"];
const DATES: &[&str] = &["date", "datetime"];
const LISTED: usize = 100;

fn address(server: &Server, dataset: &str) -> String {
    format!("{}{CATALOGUE}/{}", server.form.url.trim_end_matches('/'), http::encode(dataset))
}

fn described(server: &Server) -> Result<Json, Fault> {
    server.json(&address(server, &server.layer.name))
}

fn fields(dataset: &Json) -> impl Iterator<Item = (&str, &str, &Json)> {
    dataset["fields"].as_array().into_iter().flatten().filter_map(|f| Some((f["name"].as_str()?, f["type"].as_str()?, f)))
}

fn shape(dataset: &Json) -> Option<&str> {
    SHAPES.iter().find_map(|kind| fields(dataset).find(|(_, of, _)| of == kind).map(|(name, _, _)| name))
}

fn said(dataset: &Json) -> String {
    let meta = &dataset["metas"]["default"];
    let mut lines: Vec<String> = ["title", "description", "publisher", "attributions", "license", "license_url", "references"].iter().map(|of| fetch::said(&meta[*of])).collect();
    lines.extend(["quality", "how-to-use"].iter().map(|of| fetch::said(&dataset["metas"][*of])));
    lines.extend(fields(dataset).map(|(name, _, f)| format!("{name}: {}", fetch::said(&Json::Array(vec![f["label"].clone(), f["description"].clone(), f["annotations"]["unit"].clone()])).replace('\n', ". "))));
    lines.retain(|l| !l.trim().is_empty());
    lines.join("\n")
}

fn offered(dataset: &Json) -> Option<Offered> {
    let shapes = shape(dataset)?;
    let meta = &dataset["metas"]["default"];
    let words = |value: &Json| value.as_str().map(str::trim).filter(|t| !t.is_empty()).map(str::to_owned);
    Some(Offered {
        name: words(&dataset["dataset_id"])?,
        title: words(&meta["title"]).unwrap_or_default(),
        description: words(&meta["description"]).unwrap_or_default(),
        crs: vec![LONLAT.into()],
        storage: Some(LONLAT.into()),
        fields: fields(dataset).filter(|(name, of, _)| *name != shapes && !SHAPES.contains(of)).map(|(name, of, f)| Field {
            name: name.to_owned(),
            alias: words(&f["label"]).filter(|label| label != name),
            description: words(&f["description"]),
            number: NUMBERS.contains(&of),
            date: DATES.contains(&of),
            values: Vec::new(),
            labels: Default::default(),
        }).collect(),
        count: meta["records_count"].as_u64(),
        said: said(dataset),
        ..Offered::default()
    })
}

struct Dataset<'a> {
    server: &'a Server<'a>,
    at: String,
    shape: String,
    updated: Option<String>,
}

impl Technique for Reader {
    fn recognise(&self, address: &str, _: Option<&Answer>) -> Option<(String, Option<String>)> {
        let (portal, rest) = address.split_once(CATALOGUE)?;
        let dataset = rest.split(['?', '#']).next()?.split('/').find(|step| !step.is_empty());
        Some((portal.to_owned(), dataset.map(str::to_owned)))
    }

    fn offer(&self, server: &Server, _: Option<&Area>) -> Result<Vec<Offered>, Fault> {
        if !server.layer.name.is_empty() {
            return described(server).map(|d| offered(&d).into_iter().collect());
        }
        let list = server.json(&format!("{}{CATALOGUE}?limit={LISTED}", server.form.url.trim_end_matches('/')))?;
        Ok(list["results"].as_array().into_iter().flatten().filter_map(offered).collect())
    }

    fn describe(&self, server: &Server) -> Result<Offered, Fault> {
        offered(&described(server)?).ok_or_else(|| unplaced(&server.layer.name).into())
    }

    fn open<'a>(&self, server: &'a Server<'a>) -> Result<Box<dyn Session + 'a>, Fault> {
        server.objects_only()?;
        if let Some(want) = server.form.request_crs.as_deref().filter(|c| *c != LONLAT) {
            return Err(format!("{want} · {}", tr("een Opendatasoft-portaal levert hier alleen in lengte en breedte (EPSG:4326)", "an Opendatasoft portal delivers here only in longitude and latitude (EPSG:4326)")).into());
        }
        let dataset = described(server)?;
        let meta = &dataset["metas"]["default"];
        Ok(Box::new(Dataset {
            server,
            at: address(server, &server.layer.name),
            shape: shape(&dataset).ok_or_else(|| unplaced(&server.layer.name))?.to_owned(),
            updated: fetch::date(&meta["data_processed"]).or_else(|| fetch::date(&meta["modified"])),
        }))
    }
}

fn unplaced(dataset: &str) -> String {
    format!("{dataset} · {}", tr("deze dataset heeft geen veld met een ligging", "this dataset has no field with a position"))
}

fn condition(filters: &[&Filter]) -> Option<Vec<String>> {
    let literal = |value: &Json| match value {
        Json::String(s) => format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\"")),
        other => other.to_string(),
    };
    filters.iter().map(|f| {
        let field = &f.field;
        let value = f.value.as_ref().map(literal);
        Some(match f.op {
            Op::Equal => format!("{field} = {}", value?),
            Op::NotEqual => format!("(NOT {field} = {} OR {field} IS NULL)", value?),
            Op::Less => format!("{field} < {}", value?),
            Op::Greater => format!("{field} > {}", value?),
            Op::In => {
                let either = f.accepted().map(|v| format!("{field} = {}", literal(v))).chain(f.accepts_null().then(|| format!("{field} IS NULL")));
                format!("({})", either.collect::<Vec<_>>().join(" OR "))
            }
            Op::Null => format!("{field} IS NULL"),
            Op::NotNull => format!("{field} IS NOT NULL"),
            Op::StartsWith | Op::NotStartsWith | Op::EndsWith => return None,
        })
    }).collect()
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

    fn tally(&self, fields: &[&str], filters: &[&Filter], most: u64) -> Option<Result<Tally, Fault>> {
        const COUNTED: &str = "ois_n";
        let mut params = vec![
            ("select", format!("count(*) as {COUNTED}")),
            ("group_by", fields.join(",")),
            ("order_by", format!("{COUNTED} desc")),
            ("limit", most.to_string()),
        ];
        params.extend(Some(condition(filters)?).filter(|c| !c.is_empty()).map(|c| ("where", c.join(" AND "))));
        Some(self.server.json(&http::with_params(&format!("{}/records", self.at), &params)).map(|answer| {
            let rows: Vec<_> = answer["results"].as_array().into_iter().flatten().filter_map(Json::as_object).map(|given| {
                let mut row = given.clone();
                let counted = row.remove(COUNTED).and_then(|n| n.as_u64());
                (row, counted)
            }).collect();
            let whole = (rows.len() as u64) < most;
            Tally { rows, whole }
        }))
    }

    fn fetch(&mut self, [west, south, east, north]: [f64; 4], room: u64) -> Part {
        let within = format!("in_bbox({}, {south}, {west}, {north}, {east})", self.shape);
        let asked = |what: &str, limit: u64| http::with_params(&format!("{}/{what}", self.at), &[("where", within.clone()), ("limit", limit.to_string())]);
        let counted = match self.server.json(&asked("records", 0)) {
            Ok(answer) => answer["total_count"].as_u64(),
            Err(fault) => return Part { end: fault.into(), ..Part::default() },
        };
        let Some(matched) = counted else {
            return Part { end: End::Failed(tr("de portal gaf geen telling", "the portal gave no count").into()), ..Part::default() };
        };
        let mut part = Part { matched: Some(matched), ..Part::default() };
        if matched == 0 {
            return part;
        }
        match self.server.json(&asked("exports/geojson", room)) {
            Ok(mut answer) => match answer.get_mut("features").and_then(Json::as_array_mut) {
                Some(features) => part.features = std::mem::take(features),
                None => part.end = End::Failed(tr("antwoord zonder features", "answer without features").into()),
            },
            Err(fault) => part.end = fault.into(),
        }
        if part.end == End::All && matched > room {
            part.end = End::Capped;
        }
        part
    }

    fn updated(&self) -> Option<String> {
        self.updated.clone()
    }
}
