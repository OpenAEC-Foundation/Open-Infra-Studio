use std::collections::BTreeSet;
use std::rc::Rc;

use serde_json::{json, Map, Value as Json};

use crate::gis::crs::XY;
use crate::gis::{http, vector};
use crate::lang::tr;
use crate::sources::fetch::{date, passes, Answer, Area, Counted, End, Fault, Field, Offered, Part, Server, Session, Technique};
use crate::sources::form::{Filter, Form, Layer, Op};
use crate::sources::meaning;
use crate::things::kinds::Shape;

pub struct Reader;

const LONLAT: &str = "EPSG:4326";
const ELEMENTS: [&str; 3] = ["node", "way", "relation"];
const ELEMENT: &str = "@type";
const ID: &str = "@id";
const ANSWERS_AT: &str = "/interpreter";
const TELLS_ITS_STATE_AT: &str = "/status";
const SECONDS: u32 = 90;

fn quoted(text: &str) -> String {
    format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\""))
}

fn literally(text: &str) -> String {
    text.chars().flat_map(|c| ".*+?()[]{}|^$\\".contains(c).then_some('\\').into_iter().chain([c])).collect()
}

fn condition(filter: &Filter) -> Option<String> {
    let key = quoted(&filter.field);
    let words = || match filter.value.as_ref() {
        Some(Json::Array(values)) => values.iter().filter_map(meaning::text).collect::<Vec<_>>(),
        value => value.into_iter().filter_map(meaning::text).collect(),
    };
    let word = || quoted(&words().concat());
    let beginnings = || quoted(&format!("^({})", filter.beginnings().into_iter().map(literally).collect::<Vec<_>>().join("|")));
    match filter.op {
        _ if filter.field.starts_with('@') || filter.accepts_null() => None,
        Op::NotNull | Op::Less | Op::Greater => Some(format!("[{key}]")),
        Op::Null => Some(format!("[!{key}]")),
        Op::Equal => Some(format!("[{key}={}]", word())),
        Op::NotEqual => Some(format!("[{key}!={}]", word())),
        Op::In => Some(format!("[{key}~{}]", quoted(&format!("^({})$", words().iter().map(|w| literally(w)).collect::<Vec<_>>().join("|"))))),
        Op::StartsWith => Some(format!("[{key}~{}]", beginnings())),
        Op::NotStartsWith => Some(format!("[{key}!~{}]", beginnings())),
    }
}

fn decided_there(filter: &Filter) -> bool {
    match filter.field.strip_prefix('@') {
        Some(_) => filter.field == ELEMENT,
        None => !filter.accepts_null() && !matches!(filter.op, Op::Less | Op::Greater),
    }
}

fn elements(filters: &[&Filter]) -> Vec<&'static str> {
    ELEMENTS.into_iter().filter(|element| filters.iter().filter(|f| f.field == ELEMENT).all(|f| passes(f, &json!(element)))).collect()
}

fn statements(filters: &[&Filter]) -> Vec<String> {
    let mut conditions: Vec<String> = filters.iter().filter_map(|f| condition(f)).collect();
    if !filters.iter().any(|f| !f.field.starts_with('@') && !f.accepts_null() && !matches!(f.op, Op::Null | Op::NotEqual | Op::NotStartsWith)) {
        conditions.insert(0, "[~\".\"~\".\"]".into());
    }
    elements(filters).into_iter().map(|element| format!("{element}{};", conditions.concat())).collect()
}

fn asked_within([w, s, e, n]: [f64; 4], questions: &str) -> String {
    format!("[out:json][timeout:{SECONDS}][bbox:{s:.7},{w:.7},{n:.7},{e:.7}];{questions}")
}

fn answer_of(server: &Server, query: String) -> Result<Rc<Json>, Fault> {
    let question = [("data", query)];
    server.shared(&http::with_params(&server.form.url, &question), || answered(server, &question))
}

fn counts(server: &Server) -> Result<Counted, Fault> {
    let mut layers = server.layers_together();
    layers.sort_by(|a, b| a.name.cmp(&b.name));
    let own = layers.iter().position(|layer| layer.name == server.layer.name).unwrap_or_default();
    let questions: String = layers.iter().map(|layer| format!("({});out count;", statements(&filters_of(server.form, layer)).concat())).collect();
    let objects = server.boxes(LONLAT)?.into_iter().map(|bbox| {
        let answer = answer_of(server, asked_within(bbox, &questions))?;
        let total = &answer["elements"][own]["tags"]["total"];
        meaning::number(total).map(|n| n as u64).ok_or_else(|| tr("de server telt niet", "the server does not count").into())
    }).sum::<Result<u64, Fault>>()?;
    Ok(Counted { objects: Some(objects), before_filter: !server.filters().into_iter().all(decided_there), ..Counted::default() })
}

fn filters_of<'a>(form: &'a Form, layer: &'a Layer) -> Vec<&'a Filter> {
    form.filter.iter().chain(&layer.filter).collect()
}

fn line(points: &Json) -> Vec<XY> {
    points.as_array().into_iter().flatten().filter_map(|p| Some([p["lon"].as_f64()?, p["lat"].as_f64()?])).collect()
}

fn is_ring(line: &[XY]) -> bool {
    line.len() > 3 && line.first() == line.last()
}

fn rings(mut loose: Vec<Vec<XY>>) -> Option<Vec<Vec<XY>>> {
    let mut rings = Vec::new();
    let mut path: Vec<Vec<XY>> = Vec::new();
    loose.retain(|l| l.len() > 1);
    loop {
        let Some(end) = path.last().map(|l| l[l.len() - 1]) else {
            match loose.pop() {
                Some(piece) => path.push(piece),
                None => return Some(rings),
            }
            continue;
        };
        if let Some(from) = path.iter().position(|l| l[0] == end) {
            let mut ring = vec![end];
            path.drain(from..).for_each(|l| ring.extend(&l[1..]));
            if is_ring(&ring) {
                rings.push(ring);
            }
            continue;
        }
        let at = loose.iter().position(|l| l[0] == end || l[l.len() - 1] == end)?;
        let mut piece = loose.swap_remove(at);
        if piece[0] != end {
            piece.reverse();
        }
        path.push(piece);
    }
}

fn members(element: &Json, wanted: impl Fn(&str) -> bool) -> Vec<Vec<XY>> {
    element["members"].as_array().into_iter().flatten()
        .filter(|m| m["type"] == "way" && wanted(m["role"].as_str().unwrap_or_default()))
        .map(|m| line(&m["geometry"])).collect()
}

fn size(ring: &[XY]) -> f64 {
    let [x, y] = ring[0];
    ring.windows(2).map(|w| (w[0][0] - x) * (w[1][1] - y) - (w[1][0] - x) * (w[0][1] - y)).sum::<f64>().abs()
}

fn areas(element: &Json) -> Option<Vec<Vec<Vec<XY>>>> {
    if element["type"] == "way" {
        return Some(vec![vec![line(&element["geometry"])]]).filter(|areas| is_ring(&areas[0][0]));
    }
    let mut areas: Vec<Vec<Vec<XY>>> = rings(members(element, |role| matches!(role, "outer" | "")))?.into_iter().map(|ring| vec![ring]).collect();
    areas.sort_by(|a, b| size(&a[0]).total_cmp(&size(&b[0])));
    for hole in rings(members(element, |role| role == "inner"))? {
        let within = vector::label_point(&hole)?;
        areas.iter_mut().find(|area| vector::point_in_ring(within, &area[0]))?.push(hole);
    }
    (!areas.is_empty()).then_some(areas)
}

fn place(element: &Json) -> Option<XY> {
    if element["type"] == "node" {
        return Some([element["lon"].as_f64()?, element["lat"].as_f64()?]);
    }
    match areas(element) {
        Some(areas) => vector::label_point(&areas.last()?[0]),
        None => line(&element["geometry"]).into_iter().next(),
    }
}

fn geometry(element: &Json, shape: Option<Shape>) -> Json {
    let drawn = match (shape, element["type"].as_str()) {
        (Some(Shape::Point), _) | (_, Some("node")) => place(element).map(|p| json!({"type": "Point", "coordinates": p})),
        (Some(Shape::Area | Shape::Surface), _) => areas(element).map(|areas| json!({"type": "MultiPolygon", "coordinates": areas})),
        (_, Some("relation")) => Some(members(element, |_| true)).filter(|lines| !lines.is_empty()).map(|lines| json!({"type": "MultiLineString", "coordinates": lines})),
        _ => Some(json!({"type": "LineString", "coordinates": line(&element["geometry"])})),
    };
    drawn.unwrap_or(Json::Null)
}

struct Chosen<'a> {
    filters: Vec<&'a Filter>,
    fields: BTreeSet<String>,
    shape: Option<Shape>,
}

impl Chosen<'_> {
    fn feature(&self, element: &Json) -> Option<Json> {
        let kind = element["type"].as_str()?;
        let id = format!("{kind}/{}", element["id"].as_i64()?);
        let mut properties: Map<String, Json> = self.fields.iter().map(|field| (field.clone(), Json::Null)).collect();
        properties.extend(element["tags"].as_object()?.clone());
        properties.insert(ELEMENT.into(), json!(kind));
        properties.insert(ID.into(), json!(id));
        let wanted = self.filters.iter().all(|f| passes(f, properties.get(&f.field).unwrap_or(&Json::Null)));
        wanted.then(|| json!({"type": "Feature", "id": id, "geometry": geometry(element, self.shape), "properties": properties}))
    }
}

struct Extract<'a> {
    server: &'a Server<'a>,
    statements: BTreeSet<String>,
    chosen: Chosen<'a>,
    updated: Option<String>,
}

fn seconds_to_wait(status: &str) -> Option<u64> {
    status.lines().filter_map(|l| l.split(", in ").nth(1)?.split_whitespace().next()?.parse().ok()).min()
}

fn busy(server: &Server, status: u16, wait: Option<u64>) -> String {
    let state = || server.form.url.strip_suffix(ANSWERS_AT).and_then(|base| server.once(&format!("{base}{TELLS_ITS_STATE_AT}")).ok());
    let wait = wait.or_else(|| state().and_then(|said| seconds_to_wait(&String::from_utf8_lossy(&said.body))));
    let host = server.form.url.split("://").last().and_then(|rest| rest.split('/').next()).unwrap_or_default();
    let again = match wait {
        Some(seconds) => format!("{} {seconds} {}", tr("Probeer het over", "Try again in"), tr("seconden opnieuw.", "seconds.")),
        None => tr("Hij zegt niet hoe lang dat duurt; probeer het over een paar minuten opnieuw.", "It does not say for how long; try again in a few minutes.").into(),
    };
    format!("{host} {} (HTTP {status}). {again}", tr("is nu te druk om te antwoorden", "is too busy to answer now"))
}

fn explained(server: &Server, fault: Fault) -> Fault {
    match fault {
        Fault::Answered { status: status @ (429 | 502..=504), wait, .. } => Fault::Answered { status, says: busy(server, status, wait), wait },
        fault => fault,
    }
}

fn answered(server: &Server, question: &[(&str, String)]) -> Result<Json, Fault> {
    let fetched = server.post_once(&server.form.url, question).map_err(|fault| explained(server, fault))?;
    let answer: Json = serde_json::from_slice(&fetched.body).map_err(|e| Fault::Failed(format!("{} ({e})", tr("geen leesbare JSON", "no readable JSON"))))?;
    match answer["remark"].as_str() {
        Some(remark) if remark.contains("error") || remark.contains("timed out") => Err(Fault::Failed(format!("{} {remark}", tr("De server kreeg dit gebied niet af; kies een kleiner gebied of minder lagen.", "The server could not finish this area; choose a smaller area or fewer layers.")))),
        _ => Ok(answer),
    }
}

impl Technique for Reader {
    fn recognise(&self, address: &str, answer: Option<&Answer>) -> Option<(String, Option<String>)> {
        let base = address.split(['?', '#']).next()?;
        (base.ends_with(ANSWERS_AT) || answer.is_some_and(|a| a.json["osm3s"].is_object())).then(|| (base.to_owned(), None))
    }

    fn offer(&self, server: &Server, _: Option<&Area>) -> Result<Vec<Offered>, Fault> {
        self.describe(server).map(|offered| vec![offered])
    }

    fn describe(&self, server: &Server) -> Result<Offered, Fault> {
        let name = if server.layer.name.is_empty() { "elements" } else { &server.layer.name };
        let field = |name: &str, says: &str, values: &[&str]| Field { name: name.into(), description: Some(says.into()), values: values.iter().map(|v| (*v).to_owned()).collect(), ..Field::default() };
        Ok(Offered {
            name: name.to_owned(),
            title: name.to_owned(),
            description: tr("Alle objecten met tags. Filter een laag op @type (node, way of relation) en op tags.", "All objects that carry tags. Filter a layer on @type (node, way or relation) and on tags.").into(),
            crs: vec![LONLAT.into()],
            storage: Some(LONLAT.into()),
            fields: vec![field(ELEMENT, "node, way, relation", &ELEMENTS), field(ID, "type/number", &[])],
            identifier: Some(ID.into()),
            ..Offered::default()
        })
    }

    fn count(&self, server: &Server) -> Option<Result<Counted, Fault>> {
        Some(counts(server))
    }

    fn open<'a>(&self, server: &'a Server<'a>) -> Result<Box<dyn Session + 'a>, Fault> {
        server.objects_only()?;
        let form = server.form;
        let unused = [("limits.max_area", form.limits.max_area.is_some()), ("limits.page_size", form.limits.page_size.is_some())];
        if let Some((field, _)) = unused.iter().find(|(_, set)| *set) {
            return Err(format!("{field} · {}", tr("deze techniek vraagt een gebied altijd in één keer; haal het weg", "this technique always asks an area at once; remove it")).into());
        }
        if let Some(want) = form.request_crs.as_deref().filter(|c| *c != LONLAT) {
            return Err(format!("{want} · {}", tr("deze server levert alleen in lengte en breedte (EPSG:4326)", "this server delivers only in longitude and latitude (EPSG:4326)")).into());
        }
        let filters = filters_of(form, server.layer);
        let mut fields = form.meaning(&server.layer.name).map(|m| m.fields_read()).unwrap_or_default();
        fields.extend(filters.iter().map(|f| f.field.clone()));
        Ok(Box::new(Extract {
            server,
            statements: server.layers_together().into_iter().flat_map(|layer| statements(&filters_of(form, layer))).collect(),
            chosen: Chosen { filters, fields, shape: server.shape() },
            updated: None,
        }))
    }
}

impl Session for Extract<'_> {
    fn crs(&self) -> &str {
        LONLAT
    }

    fn north_first(&self) -> bool {
        false
    }

    fn filtered_there(&self) -> Vec<&Filter> {
        self.server.filters().into_iter().filter(|f| decided_there(f)).collect()
    }

    fn divisible(&self) -> bool {
        false
    }

    fn fetch(&mut self, bbox: [f64; 4], room: u64) -> Part {
        let statements: String = self.statements.iter().map(String::as_str).collect();
        let answer = match answer_of(self.server, asked_within(bbox, &format!("({statements});out body geom;"))) {
            Ok(answer) => answer,
            Err(fault) => return Part { end: fault.into(), ..Part::default() },
        };
        self.updated = date(&answer["osm3s"]["timestamp_osm_base"]);
        let mut features: Vec<Json> = answer["elements"].as_array().into_iter().flatten().filter_map(|element| self.chosen.feature(element)).collect();
        let matched = features.len() as u64;
        features.truncate(usize::try_from(room).unwrap_or(usize::MAX));
        let end = if matched > room { End::Capped } else { End::All };
        Part { features, matched: Some(matched), end }
    }

    fn misses_enclosing_areas(&self) -> bool {
        matches!(self.chosen.shape, Some(Shape::Area | Shape::Surface))
    }

    fn empty_is_an_omission(&self) -> bool {
        false
    }

    fn updated(&self) -> Option<String> {
        self.updated.clone()
    }
}
