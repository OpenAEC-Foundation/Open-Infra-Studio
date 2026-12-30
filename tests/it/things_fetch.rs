use std::collections::BTreeSet;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use serde_json::{json, Value as Json};

use open_infra::gis::crs::{self, Accuracy, CrsInfo, Placement};
use open_infra::gis::http::{self, Credential};
use open_infra::gis::reach::Nearness;
use open_infra::gis::secret::Secret;
use open_infra::gis::site::Site;
use open_infra::sources::fetch::{self, Area, Delivery, Fault, Request};
use open_infra::sources::image as picture;
use open_infra::sources::form::{AxisOrder, Filter, Form, Key, KeyIn, Op};
use open_infra::sources::reader::ReadFrom;
use open_infra::sources::rounded::Rounded;
use open_infra::sources::series;
use open_infra::things::kinds::Kinds;

const KEY: &str = "synthetic-key-7f3a";

#[derive(Clone, Copy, Default)]
struct Quirks {
    cap: usize,
    paging: bool,
    count: bool,
    silent: bool,
    ignore_offset: bool,
    ignore_bbox: bool,
    ignore_filter: bool,
    fail_deep: bool,
    fail_from: usize,
    overlap: bool,
    conflict: bool,
    restless: bool,
    next_at: Option<SocketAddr>,
    geographic: bool,
    swapped: bool,
    key: bool,
    short_addresses: bool,
    refuses_post: Option<u16>,
    withholds: bool,
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Ogc,
    Arcgis,
    Overpass,
}

struct Record {
    id: Json,
    served: Json,
    lonlat: Option<Json>,
    extent: [f64; 4],
    lonlat_extent: [f64; 4],
}

fn read(name: &str) -> String {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/data/forms").join(name);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

fn grow(coordinates: &Json, e: &mut [f64; 4]) {
    match coordinates.as_array().map(Vec::as_slice) {
        Some([x, y, ..]) if x.is_number() => {
            let (x, y) = (x.as_f64().unwrap(), y.as_f64().unwrap());
            *e = [e[0].min(x), e[1].min(y), e[2].max(x), e[3].max(y)];
        }
        Some(items) => items.iter().for_each(|i| grow(i, e)),
        None => {}
    }
}

fn extent_of(coordinates: &Json) -> [f64; 4] {
    let mut e = [f64::MAX, f64::MAX, f64::MIN, f64::MIN];
    grow(coordinates, &mut e);
    e
}

fn esri_coordinates(g: &Json) -> Json {
    match (&g["x"], &g["paths"], &g["rings"]) {
        (x, _, _) if x.is_number() => json!([g["x"], g["y"]]),
        (_, p, _) if p.is_array() => p.clone(),
        (_, _, r) => r.clone(),
    }
}

fn records(source: &str) -> (Kind, Vec<Record>, Json) {
    let data: Json = serde_json::from_str(&read(&format!("served/{source}.json"))).unwrap();
    if data["answer"]["osm3s"].is_object() {
        return (Kind::Overpass, Vec::new(), data);
    }
    match data.get("lonlat") {
        Some(lonlat) => {
            let records = data["features"].as_array().unwrap().iter().map(|f| Record {
                id: f["id"].clone(),
                served: f.clone(),
                lonlat: Some(lonlat[f["id"].as_str().unwrap()].clone()),
                extent: extent_of(&f["geometry"]["coordinates"]),
                lonlat_extent: extent_of(&lonlat[f["id"].as_str().unwrap()]),
            }).collect();
            (Kind::Ogc, records, Json::Null)
        }
        None => {
            let oid = data["layer"]["objectIdField"].as_str().map(str::to_owned).unwrap_or_else(|| {
                data["layer"]["fields"].as_array().unwrap().iter().find(|f| f["type"] == "esriFieldTypeOID").unwrap()["name"].as_str().unwrap().to_owned()
            });
            let records = data["features"].as_array().unwrap().iter().map(|f| Record {
                id: f["attributes"][&oid].clone(),
                served: f.clone(),
                lonlat: None,
                extent: extent_of(&esri_coordinates(&f["geometry"])),
                lonlat_extent: [0.0; 4],
            }).collect();
            (Kind::Arcgis, records, data["layer"].clone())
        }
    }
}

fn decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' if i + 2 < bytes.len() => {
                out.push(u8::from_str_radix(&s[i + 1..i + 3], 16).unwrap());
                i += 3;
            }
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8(out).unwrap()
}

fn param<'a>(query: &'a [(String, String)], name: &str) -> Option<&'a str> {
    query.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str())
}

fn numbers(text: &str) -> [f64; 4] {
    let v: Vec<f64> = text.split(',').map(|n| n.trim().parse().unwrap()).collect();
    [v[0], v[1], v[2], v[3]]
}

fn meets(e: [f64; 4], b: [f64; 4]) -> bool {
    e[0] <= b[2] && e[2] >= b[0] && e[1] <= b[3] && e[3] >= b[1]
}

const URI_2154: &str = "http://www.opengis.net/def/crs/EPSG/0/2154";
const URI_4326: &str = "http://www.opengis.net/def/crs/EPSG/0/4326";
const URI_CRS84: &str = "http://www.opengis.net/def/crs/OGC/1.3/CRS84";

struct Simulator {
    kind: Kind,
    records: Vec<Record>,
    layer: Json,
    quirks: Quirks,
    host: SocketAddr,
    requests: Mutex<Vec<String>>,
    pages: AtomicUsize,
}

impl Simulator {
    fn failing(&self, offset: usize) -> bool {
        let page = self.pages.fetch_add(1, Ordering::SeqCst) + 1;
        (self.quirks.fail_deep && offset > 0) || (self.quirks.fail_from > 0 && page >= self.quirks.fail_from)
    }

    fn withheld(&self, area: [f64; 4]) -> usize {
        if !self.quirks.withholds {
            return 0;
        }
        let [w, s, e, n] = served_box(self);
        let at = |x: f64, y: f64| [w + x * (e - w), s + y * (n - s)];
        let points = (0..8).map(|i| at(0.06 + 0.13 * f64::from(i % 3), 0.06 + 0.13 * f64::from(i / 3)));
        points.map(|p| (p, p)).chain([(at(0.01, 0.02), at(0.97, 0.93))]).filter(|(from, to)| crosses(*from, *to, area)).count()
    }

    fn answer(&self, path: &str, query: &[(String, String)]) -> (u16, Json, Option<String>) {
        if self.quirks.key && param(query, "token") != Some(KEY) {
            return (401, json!({"error": {"code": 499, "message": "Token Required"}}), None);
        }
        match self.kind {
            Kind::Ogc => self.ogc(path, query),
            Kind::Arcgis => self.arcgis(path, query),
            Kind::Overpass => {
                let counting = param(query, "data").unwrap().contains("out count");
                (200, self.layer[if counting { "counted" } else { "answer" }].clone(), None)
            }
        }
    }

    fn ogc(&self, path: &str, query: &[(String, String)]) -> (u16, Json, Option<String>) {
        let own = if self.quirks.geographic { URI_4326 } else { URI_2154 };
        if path.ends_with("/conformance") {
            return (200, json!({"conformsTo": ["http://www.opengis.net/spec/ogcapi-features-1/1.0/conf/core"]}), None);
        }
        let Some((collection, rest)) = path.split_once("/collections/").map(|(_, r)| r.split_once("/items").unwrap_or((r, ""))) else {
            return (404, json!({}), None);
        };
        if rest.is_empty() && !path.ends_with("/items") {
            let items = format!("http://{}/ogc/collections/{collection}/items?f=geojson", self.host);
            return (200, json!({"id": collection, "crs": [URI_CRS84, own], "storageCrs": own, "links": [{"rel": "items", "type": "application/geo+json", "href": items}]}), None);
        }
        let crs = param(query, "crs").unwrap_or(URI_CRS84);
        let place = |r: &Record| -> Json {
            let mut f = r.served.clone();
            if crs != URI_2154 {
                let lonlat = r.lonlat.clone().unwrap();
                let swapped = self.quirks.swapped && crs != URI_CRS84;
                f["geometry"]["coordinates"] = if swapped { json!([lonlat[1], lonlat[0]]) } else { lonlat };
            }
            f
        };
        let header = Some(format!("<{crs}>"));
        if let Some(id) = rest.strip_prefix('/') {
            return match self.records.iter().find(|r| r.id.as_str() == Some(id)) {
                Some(r) => (200, place(r), header),
                None => (404, json!({}), None),
            };
        }
        let mut chosen: Vec<&Record> = self.records.iter().filter(|r| {
            let Some(b) = param(query, "bbox").map(numbers) else { return true };
            if self.quirks.ignore_bbox {
                return true;
            }
            match param(query, "bbox-crs") {
                Some(URI_2154) => meets(r.extent, b),
                Some(URI_4326) => meets(r.lonlat_extent, [b[1], b[0], b[3], b[2]]),
                _ => meets(r.lonlat_extent, b),
            }
        }).collect();
        chosen.sort_by_key(|r| r.id.to_string());
        let total = chosen.len();
        let start = if self.quirks.ignore_offset { 0 } else { param(query, "startIndex").map_or(0, |s| s.parse().unwrap()) };
        if self.failing(start) {
            return (500, json!({"error": "page failed"}), None);
        }
        let limit: usize = param(query, "limit").map_or(10, |l| l.parse().unwrap());
        let size = limit.min(self.quirks.cap);
        let page: Vec<Json> = chosen.iter().skip(start).take(size).map(|r| place(r)).collect();
        let mut body = json!({"type": "FeatureCollection", "features": page, "numberReturned": page.len(), "links": []});
        if self.quirks.count {
            body["numberMatched"] = json!(total);
        }
        let more = start + page.len() < total;
        if more && self.quirks.paging && !self.quirks.silent {
            let host = self.quirks.next_at.unwrap_or(self.host);
            let kept: Vec<String> = query.iter().filter(|(k, _)| k != "startIndex").map(|(k, v)| format!("{k}={}", open_infra::gis::http::encode(v))).collect();
            let next = format!("http://{host}{path}?{}&startIndex={}", kept.join("&"), start + page.len());
            body["links"] = json!([{"rel": "next", "type": "application/geo+json", "href": next}]);
        }
        (200, body, header)
    }

    fn arcgis(&self, path: &str, query: &[(String, String)]) -> (u16, Json, Option<String>) {
        if !path.ends_with("/query") {
            let mut layer = self.layer.clone();
            layer["maxRecordCount"] = json!(self.quirks.cap);
            layer["advancedQueryCapabilities"]["supportsPagination"] = json!(self.quirks.paging);
            return (200, layer, None);
        }
        let where_clause = param(query, "where").unwrap_or("1=1");
        let field_test = |r: &Record| -> bool {
            if self.quirks.ignore_filter || where_clause == "1=1" {
                return true;
            }
            if let Some(field) = where_clause.strip_suffix(" IS NULL") {
                return r.served["attributes"][field].is_null();
            }
            where_clause.split(" AND ").all(|condition| {
                let Some((field, value)) = condition.split_once(" > ") else { return false };
                r.served["attributes"][field].as_f64().is_some_and(|v| v > value.parse::<f64>().unwrap())
            })
        };
        let b = numbers(param(query, "geometry").unwrap());
        let mut chosen: Vec<&Record> = self.records.iter().filter(|r| (self.quirks.ignore_bbox || meets(r.extent, b)) && field_test(r)).collect();
        chosen.sort_by_key(|r| r.id.as_u64());
        if param(query, "returnCountOnly") == Some("true") {
            return (200, json!({"count": chosen.len() + self.withheld(b)}), None);
        }
        let offset: usize = if self.quirks.ignore_offset { 0 } else { param(query, "resultOffset").map_or(0, |o| o.parse().unwrap()) };
        if self.failing(offset) {
            return (500, json!({"error": "page failed"}), None);
        }
        let asked: usize = param(query, "resultRecordCount").map_or(self.quirks.cap, |c| c.parse().unwrap());
        let size = if self.quirks.paging { asked.min(self.quirks.cap) } else { self.quirks.cap };
        let from = if (self.quirks.overlap || self.quirks.conflict) && offset > 0 { offset - 1 } else { offset };
        let mut page: Vec<Json> = chosen.iter().skip(from).take(size).map(|r| r.served.clone()).collect();
        if self.quirks.conflict && offset > 0 {
            page[0]["attributes"]["top_above_ground_ft"] = json!(-1.0);
        }
        if self.quirks.restless {
            let request = self.requests.lock().unwrap().len();
            page.iter_mut().for_each(|f| f["attributes"]["cad_data"] = json!(format!("[B@{request:x}")));
        }
        let more = offset + size < chosen.len();
        (200, json!({"features": page, "exceededTransferLimit": more && !self.quirks.silent}), None)
    }
}

fn request_in(stream: &mut TcpStream) -> String {
    let mut request = Vec::new();
    let mut buf = [0; 8192];
    while !request.windows(4).any(|w| w == b"\r\n\r\n") {
        let n = stream.read(&mut buf).unwrap();
        if n == 0 {
            break;
        }
        request.extend_from_slice(&buf[..n]);
    }
    let head = String::from_utf8_lossy(&request).to_string();
    let length = head.lines().find_map(|l| l.to_ascii_lowercase().strip_prefix("content-length:").map(|n| n.trim().parse::<usize>().unwrap())).unwrap_or(0);
    let whole = head.find("\r\n\r\n").unwrap_or(0) + 4 + length;
    while request.len() < whole {
        let n = stream.read(&mut buf).unwrap();
        request.extend_from_slice(&buf[..n]);
    }
    String::from_utf8_lossy(&request).to_string()
}

fn redirecting(to: String) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let host = listener.local_addr().unwrap().to_string();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            request_in(&mut stream);
            let _ = write!(stream, "HTTP/1.1 307 X\r\nLocation: {to}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
        }
    });
    host
}

fn serve(source: &str, quirks: Quirks) -> (Arc<Simulator>, String) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let host = listener.local_addr().unwrap();
    let (kind, records, layer) = records(source);
    let simulator = Arc::new(Simulator { kind, records, layer, quirks, host, requests: Mutex::new(Vec::new()), pages: AtomicUsize::new(0) });
    let shared = simulator.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let text = request_in(&mut stream);
            let body = text.split_once("\r\n\r\n").map(|(_, body)| body.to_owned()).unwrap_or_default();
            let target = text.split_whitespace().nth(1).unwrap_or("/").to_owned();
            let posted = text.starts_with("POST");
            shared.requests.lock().unwrap().push(text);
            let (path, raw) = target.split_once('?').unwrap_or((&target, ""));
            let query: Vec<(String, String)> = raw.split('&').chain(body.split('&')).filter(|p| !p.is_empty()).map(|p| {
                let (k, v) = p.split_once('=').unwrap_or((p, ""));
                (decode(k), decode(v))
            }).collect();
            let (status, body, crs) = match shared.quirks.refuses_post.filter(|_| posted) {
                Some(status) => (status, json!({"error": {"code": 405, "message": "Method Not Allowed"}}), None),
                None if shared.quirks.short_addresses && target.len() > 2048 => (404, json!({}), None),
                None => shared.answer(&decode(path), &query),
            };
            let body = body.to_string();
            let crs = crs.map(|c| format!("Content-Crs: {c}\r\n")).unwrap_or_default();
            let _ = write!(stream, "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\n{crs}Content-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
        }
    });
    (simulator, host.to_string())
}

fn form(source: &str, host: &str) -> Form {
    let mut form = Form::parse(&read(&format!("{source}.json")), &Kinds::shipped().unwrap()).unwrap();
    form.read_from = ReadFrom::typed(Nearness::ThisComputer);
    form.url = match form.technique.as_str() {
        "ogcapi_features" => format!("http://{host}/ogc"),
        "overpass" => format!("http://{host}/api/interpreter"),
        _ => format!("http://{host}/arcgis/rest/services/x/FeatureServer"),
    };
    form
}

fn register_gda2020() {
    crs::register(CrsInfo { code: "EPSG:7844".into(), name: "GDA2020".into(), region: "test".into(), proj4: "+proj=longlat +ellps=GRS80 +towgs84=0,0,0,0,0,0,0 +no_defs".into() });
    crs::register_frame("EPSG:7844", "Geocentric Datum of Australia 2020");
}

struct Case {
    name: &'static str,
    source: &'static str,
    quirks: Quirks,
    change: fn(&mut Form),
    most: Option<u64>,
    complete: bool,
    short: &'static [&'static str],
    notes: &'static [&'static str],
}

fn served_box(simulator: &Simulator) -> [f64; 4] {
    let lonlat = simulator.quirks.geographic;
    let e = simulator.records.iter().map(|r| if lonlat { r.lonlat_extent } else { r.extent })
        .fold([f64::MAX, f64::MAX, f64::MIN, f64::MIN], |a, e| [a[0].min(e[0]), a[1].min(e[1]), a[2].max(e[2]), a[3].max(e[3])]);
    let (w, h) = (e[2] - e[0], e[3] - e[1]);
    [e[0] + 0.2 * w, e[1] + 0.2 * h, e[2] - 0.2 * w, e[3] - 0.2 * h]
}

fn lonlat_of([x, y]: [f64; 2]) -> [f64; 2] {
    let r = 6_378_137.0;
    [(x / r).to_degrees(), (2.0 * (y / r).exp().atan() - std::f64::consts::FRAC_PI_2).to_degrees()]
}

fn area(simulator: &Simulator, source: &str) -> Area {
    let b = served_box(simulator);
    match source {
        "lyon-trees" if simulator.quirks.geographic => Area { crs: "EPSG:4326".into(), bbox: b },
        "lyon-trees" | "pipes-sharing-a-number" => Area { crs: "EPSG:2154".into(), bbox: b },
        "invented-buildings" => {
            let (lo, hi) = (lonlat_of([b[0], b[1]]), lonlat_of([b[2], b[3]]));
            Area { crs: "EPSG:4326".into(), bbox: [lo[0], lo[1], hi[0], hi[1]] }
        }
        _ => Area { crs: "EPSG:7844".into(), bbox: b },
    }
}

fn crosses(a: [f64; 2], b: [f64; 2], area: [f64; 4]) -> bool {
    let (mut from, mut to) = (0.0f64, 1.0f64);
    (0..2).all(|i| {
        let (start, step) = (a[i], b[i] - a[i]);
        if step == 0.0 {
            return (area[i]..=area[i + 2]).contains(&start);
        }
        let (near, far) = ((area[i] - start) / step, (area[i + 2] - start) / step);
        from = from.max(near.min(far));
        to = to.min(near.max(far));
        from <= to
    })
}

fn reaches(coordinates: &Json, area: [f64; 4]) -> bool {
    let items = coordinates.as_array().unwrap();
    if items[0].is_number() {
        return meets(extent_of(coordinates), area);
    }
    if items[0][0].is_number() {
        return items.windows(2).any(|pair| crosses(first_vertex(&pair[0]), first_vertex(&pair[1]), area));
    }
    items.iter().any(|part| reaches(part, area))
}

fn expected(simulator: &Simulator, keep: fn(&Json) -> bool) -> BTreeSet<String> {
    let b = served_box(simulator);
    let place = |r: &Record| match &r.lonlat {
        Some(lonlat) if simulator.quirks.geographic => lonlat.clone(),
        Some(_) => r.served["geometry"]["coordinates"].clone(),
        None => esri_coordinates(&r.served["geometry"]),
    };
    simulator.records.iter().filter(|r| reaches(&place(r), b) && keep(&r.served))
        .map(|r| r.id.as_str().map_or_else(|| r.id.to_string(), str::to_owned)).collect()
}

fn first_vertex(coordinates: &Json) -> [f64; 2] {
    let mut c = coordinates;
    while c[0].is_array() {
        c = &c[0];
    }
    [c[0].as_f64().unwrap(), c[1].as_f64().unwrap()]
}

fn reasons<T: serde::Serialize>(items: &[T], tag: &str) -> Vec<String> {
    items.iter().map(|i| serde_json::to_value(i).unwrap()[tag].as_str().unwrap().to_owned()).collect()
}

fn run(case: &Case) -> (Result<Delivery, Fault>, Arc<Simulator>) {
    let (simulator, host) = serve(case.source, case.quirks);
    let mut form = form(case.source, &host);
    (case.change)(&mut form);
    let never = || false;
    let key = case.quirks.key.then_some(KEY);
    let layer = form.layers[0].name.clone();
    let delivery = fetch::fetch(Request { form: &form, layer: &layer, together: &fetch::Together::default(), area: area(&simulator, case.source), key, most: case.most, large: true, cancelled: &never, progress: &|_| {} });
    (delivery, simulator)
}

fn tall(record: &Json) -> bool {
    record["attributes"]["top_above_ground_ft"].as_f64().is_some_and(|h| h > 100.0)
}

fn a_tree(record: &Json) -> bool {
    !matches!(record["properties"]["genre"].as_str(), Some("Souche" | "Emplacement libre"))
}

#[test]
fn every_object_arrives_once_in_place_and_a_short_answer_never_looks_complete() {
    register_gda2020();
    let long_filter: fn(&mut Form) = |f| f.filter = (0..100).map(|feet| Filter { field: "top_above_ground_ft".into(), op: Op::Greater, value: Some(json!(feet + 1)) }).collect();
    let paged = Quirks { cap: 20, paging: true, count: true, ..Quirks::default() };
    let none = |_: &mut Form| {};
    let in_the_address: fn(&mut Form) = |f| {
        f.technique = "area_in_address".into();
        f.url += "/collections/trees/items?bbox={west},{south},{east},{north}&limit={limit}&startIndex={offset}";
        f.request_crs = None;
        f.answer = Some(serde_json::from_value(json!({"total": "numberMatched"})).unwrap());
    };
    let (other, asked) = refusing(410, "page gone");
    let cases = [
        Case { name: "ogc pages", source: "lyon-trees", quirks: paged, change: none, most: None, complete: true, short: &[], notes: &[] },
        Case { name: "area and page in the address", source: "lyon-trees", quirks: paged, change: in_the_address, most: None, complete: true, short: &[], notes: &[] },
        Case { name: "area in the address, page ignored", source: "lyon-trees", quirks: Quirks { ignore_offset: true, ..paged }, change: in_the_address, most: None, complete: true, short: &[], notes: &["split"] },
        Case { name: "arcgis pages", source: "invented-buildings", quirks: paged, change: none, most: None, complete: true, short: &[], notes: &[] },
        Case { name: "page limit splits the area", source: "invented-sewer-pipes", quirks: Quirks { cap: 20, ..Quirks::default() }, change: none, most: None, complete: true, short: &[], notes: &["split"] },
        Case { name: "silent cap with a count", source: "lyon-trees", quirks: Quirks { cap: 20, count: true, ..Quirks::default() }, change: none, most: None, complete: true, short: &[], notes: &["split"] },
        Case { name: "silent cap on arcgis", source: "invented-buildings", quirks: Quirks { silent: true, ..paged }, change: none, most: None, complete: true, short: &[], notes: &["split"] },
        Case { name: "offset ignored", source: "invented-buildings", quirks: Quirks { ignore_offset: true, ..paged }, change: none, most: None, complete: true, short: &[], notes: &["split"] },
        Case { name: "next link ignored offset", source: "lyon-trees", quirks: Quirks { ignore_offset: true, ..paged }, change: none, most: None, complete: true, short: &[], notes: &["split"] },
        Case { name: "deep page fails, smaller areas do not", source: "invented-sewer-pipes", quirks: Quirks { fail_deep: true, ..paged }, change: none, most: None, complete: true, short: &[], notes: &["page-failed", "split"] },
        Case { name: "server fails halfway", source: "invented-sewer-pipes", quirks: Quirks { fail_from: 2, ..paged }, change: none, most: None, complete: false, short: &["failed", "fewer"], notes: &["page-failed"] },
        Case { name: "pages overlap", source: "invented-buildings", quirks: Quirks { overlap: true, ..paged }, change: none, most: None, complete: true, short: &[], notes: &["duplicates"] },
        Case { name: "a field the form does not read differs in every answer", source: "invented-buildings", quirks: Quirks { silent: true, restless: true, ..paged }, change: none, most: None, complete: true, short: &[], notes: &["split", "duplicates"] },
        Case { name: "same id differs", source: "invented-buildings", quirks: Quirks { conflict: true, ..paged }, change: none, most: None, complete: false, short: &["conflict"], notes: &[] },
        Case { name: "next page gone at another origin", source: "lyon-trees", quirks: Quirks { next_at: Some(other), ..paged }, change: none, most: None, complete: true, short: &[], notes: &["page-failed", "split"] },
        Case { name: "bbox ignored", source: "invented-buildings", quirks: Quirks { ignore_bbox: true, ..paged }, change: none, most: None, complete: true, short: &[], notes: &["outside"] },
        Case { name: "filter ignored", source: "invented-buildings", quirks: Quirks { ignore_filter: true, ..paged }, change: |f| f.filter = vec![Filter { field: "top_above_ground_ft".into(), op: Op::Greater, value: Some(json!(100)) }], most: None, complete: true, short: &[], notes: &["filtered-here"] },
        Case { name: "filter honoured", source: "invented-buildings", quirks: paged, change: |f| f.filter = vec![Filter { field: "top_above_ground_ft".into(), op: Op::Greater, value: Some(json!(100)) }], most: None, complete: true, short: &[], notes: &[] },
        Case { name: "filter longer than the server takes in an address", source: "invented-buildings", quirks: Quirks { short_addresses: true, ..paged }, change: long_filter, most: None, complete: true, short: &[], notes: &[] },
        Case { name: "filter longer than an address at a server that locks POST", source: "invented-buildings", quirks: Quirks { refuses_post: Some(403), ..paged }, change: long_filter, most: None, complete: true, short: &[], notes: &[] },
        Case { name: "filter longer than an address at a server that refuses POST inside its answer", source: "invented-buildings", quirks: Quirks { refuses_post: Some(200), ..paged }, change: long_filter, most: None, complete: true, short: &[], notes: &[] },
        Case { name: "two objects share a number and arrive in different areas", source: "pipes-sharing-a-number", quirks: Quirks { cap: 10, count: true, ..Quirks::default() }, change: none, most: None, complete: true, short: &[], notes: &["split"] },
        Case { name: "area ignored and only a part sent", source: "invented-buildings", quirks: Quirks { cap: 20, count: true, ignore_bbox: true, silent: true, ..Quirks::default() }, change: none, most: None, complete: false, short: &["never-sent", "fewer"], notes: &["split"] },
        Case { name: "one corner counts objects that are never sent", source: "invented-buildings", quirks: Quirks { cap: 10, count: true, silent: true, withholds: true, ..Quirks::default() }, change: none, most: None, complete: false, short: &["never-sent", "fewer"], notes: &["split"] },
        Case { name: "limit", source: "invented-sewer-pipes", quirks: paged, change: none, most: Some(30), complete: false, short: &["limit", "fewer"], notes: &[] },
        Case { name: "lat-first bbox, lon-first answer", source: "lyon-trees", quirks: Quirks { geographic: true, ..paged }, change: |f| f.request_crs = Some("EPSG:4326".into()), most: None, complete: true, short: &[], notes: &[] },
        Case { name: "key", source: "invented-buildings", quirks: Quirks { key: true, ..paged }, change: |f| f.key = Some(Key { name: "token".into(), place: KeyIn::Query, origins: Vec::new() }), most: None, complete: true, short: &[], notes: &[] },
    ];
    for case in &cases {
        let (delivery, simulator) = run(case);
        let delivery = delivery.unwrap_or_else(|e| panic!("{}: {e}", case.name));
        let says = format!("{}: {:?} {:?}", case.name, delivery.short, delivery.notes);
        assert_eq!(delivery.complete, case.complete, "{says}");
        assert_eq!(reasons(&delivery.short, "reason"), case.short, "{says}");
        let notes = reasons(&delivery.notes, "note");
        assert!(case.notes.iter().all(|n| notes.iter().any(|m| m == n)), "{says}");
        let ids: Vec<String> = delivery.features.iter().map(|f| f["id"].as_str().map_or_else(|| f["id"].to_string(), str::to_owned)).collect();
        let unique: BTreeSet<String> = ids.iter().cloned().collect();
        assert_eq!(unique.len(), ids.len(), "{says}: an object came twice");
        let keep = match (case.name.starts_with("filter"), case.source) {
            (true, _) => tall,
            (false, "lyon-trees") => a_tree,
            _ => |_: &Json| true,
        };
        let wanted = expected(&simulator, keep);
        assert!(!wanted.is_empty(), "{says}");
        if case.complete || case.quirks.withholds {
            assert_eq!(unique, wanted, "{says}");
        } else {
            assert!(unique.is_subset(&wanted), "{says}");
        }
        for feature in &delivery.features {
            let record = simulator.records.iter().find(|r| r.id == feature["id"]).unwrap();
            let truth = match (&record.lonlat, delivery.crs.as_str()) {
                (Some(lonlat), "EPSG:4326") => first_vertex(lonlat),
                (Some(_), _) => first_vertex(&record.served["geometry"]["coordinates"]),
                (None, _) => first_vertex(&esri_coordinates(&record.served["geometry"])),
            };
            assert_eq!(first_vertex(&feature["geometry"]["coordinates"]), truth, "{says}: {} moved", feature["id"]);
        }
        if case.quirks.key {
            let requests = simulator.requests.lock().unwrap();
            assert!(requests.iter().all(|r| r.contains(KEY)), "{says}");
            assert!(!serde_json::to_string(&delivery).unwrap().contains(KEY), "{says}: the key is in the delivery");
        }
    }
    assert!(asked.load(Ordering::SeqCst) > 0, "the next page at the other origin was never requested");
}

#[test]
fn a_form_field_is_followed_or_refused() {
    let never = || false;
    let paged = Quirks { cap: 20, paging: true, count: true, ..Quirks::default() };
    let (simulator, host) = serve("invented-buildings", Quirks { key: true, ..paged });
    let here = area(&simulator, "invented-buildings");
    let ask = |form: &Form, key: Option<&str>| fetch::fetch(Request { form, layer: "0", together: &fetch::Together::default(), area: here.clone(), key, most: None, large: true, cancelled: &never, progress: &|_| {} }).map_err(|f| f.to_string());
    let mut base = form("invented-buildings", &host);
    base.key = Some(Key { name: "token".into(), place: KeyIn::Query, origins: Vec::new() });
    let mut unknown = base.clone();
    unknown.technique = "wfs_two".into();
    let refused = ask(&unknown, Some(KEY)).unwrap_err();
    assert!(refused.contains("ogcapi_features") && refused.contains("arcgis_layer"), "{refused}");
    let mut asset = base.clone();
    asset.layers[0].asset.insert("gsd".into(), json!(0.5));
    assert!(ask(&asset, Some(KEY)).unwrap_err().contains("asset"));
    let mut field = base.clone();
    field.filter = vec![Filter { field: "ROOF".into(), op: Op::Null, value: None }];
    let refused = ask(&field, Some(KEY)).unwrap_err();
    assert!(refused.contains("ROOF") && refused.contains("top_above_ground_ft") && !refused.contains(KEY), "{refused}");
    let refused = ask(&base, Some("not-the-key-9c1d")).unwrap_err();
    assert!(!refused.contains("not-the-key-9c1d"), "{refused}");
    let swapped = Case { name: "stated axis order is wrong", source: "lyon-trees", quirks: paged, change: |f| f.axis_order = AxisOrder::NorthEast, most: None, complete: false, short: &[], notes: &[] };
    let refused = run(&swapped).0.unwrap_err().to_string();
    assert!(refused.contains("axis_order"), "{refused}");
    let (simulator, host) = serve("invented-sewer-pipes", paged);
    let pipes = form("invented-sewer-pipes", &host);
    let stop = || simulator.requests.lock().unwrap().len() >= 4;
    let cancelled = fetch::fetch(Request { form: &pipes, layer: "17", together: &fetch::Together::default(), area: area(&simulator, "invented-sewer-pipes"), key: None, most: None, large: true, cancelled: &stop, progress: &|_| {} }).unwrap();
    let short: Vec<String> = cancelled.short.iter().map(|s| serde_json::to_value(s).unwrap()["reason"].as_str().unwrap().to_owned()).collect();
    assert!(!cancelled.complete && short == ["cancelled", "fewer"] && cancelled.features.len() == 40, "{:?}", cancelled.short);
}

#[test]
fn a_key_follows_a_redirect_only_to_the_origin_it_was_given_for() {
    let given = "HTTPS://Data.Example.TEST:443/api/v1/roads";
    let key = Credential { name: "X-Api-Key".into(), secret: Secret::new("dummy"), in_query: false, origins: http::origin(given).into_iter().collect() };
    let from = "https://data.example.test/api/v1/roads?f=json#top";
    let cases = [
        ("/published/roads.geojson?format_uri=https://example.test/geojson", "https://data.example.test/published/roads.geojson?format_uri=https://example.test/geojson", true),
        ("roads.geojson", "https://data.example.test/api/v1/roads.geojson", true),
        ("../v2/roads", "https://data.example.test/api/v2/roads", true),
        ("../../../../roads", "https://data.example.test/roads", true),
        ("?page=2#https://cdn.example.test/roads", "https://data.example.test/api/v1/roads?page=2", true),
        ("https://DATA.example.test/roads", "https://data.example.test/roads", true),
        ("https://data.example.test:443/roads", "https://data.example.test/roads", true),
        ("https://reader:secret@data.example.test/roads", "https://reader:secret@data.example.test/roads", true),
        ("https://data.example.test\\@cdn.example.test/roads", "https://data.example.test/@cdn.example.test/roads", true),
        ("//cdn.example.test/roads", "https://cdn.example.test/roads", false),
        ("https://data.example.test@cdn.example.test/roads", "https://data.example.test@cdn.example.test/roads", false),
        ("https://data.example.test:8443/roads", "https://data.example.test:8443/roads", false),
        ("http://data.example.test/roads", "http://data.example.test/roads", false),
        ("https://data.example.test.cdn.example.test/roads", "https://data.example.test.cdn.example.test/roads", false),
        ("ftp://data.example.test/roads", "ftp://data.example.test/roads", false),
    ];
    for (location, lands, keyed) in cases {
        let to = http::joined(from, location).unwrap_or_else(|| panic!("{location} does not resolve"));
        assert_eq!((to.as_str(), key.reaches(&to)), (lands, keyed), "{location}");
    }
}

#[test]
fn a_server_the_key_was_not_given_for_never_sees_it_after_a_redirect() {
    for (path, in_query, arrives) in [(format!("/api/interpreter?token={KEY}&data=x"), true, true), ("/api/interpreter?data=x".into(), false, true), (format!("/{KEY}/interpreter"), true, false)] {
        let (other, host) = serve("invented-lake", Quirks::default());
        let first = format!("http://{}/api/interpreter", redirecting(format!("http://{host}{path}")));
        let key = Credential { name: "token".into(), secret: Secret::new(KEY), in_query, origins: http::origin(&first).into_iter().collect() };
        let caller = http::Caller::with(Some(key));
        let question = [("data", "out count;".to_owned())];
        let answers = [caller.get(&first, &[]).is_ok(), caller.post_form(&first, &question).is_ok()];
        let seen = other.requests.lock().unwrap().join("\n");
        assert!(!seen.contains(KEY), "{path}: {seen}");
        assert_eq!(seen.contains("POST /api/interpreter?data=x"), arrives, "{path}: {seen}");
        assert!(arrives || answers == [false, false], "{path}");
    }
}

fn corners(ring: &Json) -> BTreeSet<String> {
    ring.as_array().unwrap().iter().map(Json::to_string).collect()
}

#[test]
fn a_lake_drawn_in_pieces_keeps_its_island_and_two_layers_cost_one_request() {
    let (simulator, host) = serve("invented-lake", Quirks::default());
    let form = form("invented-lake", &host);
    let names = ["water".to_owned(), "buildings".to_owned()];
    let here = Area { crs: "EPSG:4326".into(), bbox: [5.0, 52.0, 5.01, 52.01] };
    let never = || false;
    let request = |layer, together| Request { form: &form, layer, together, area: here.clone(), key: None, most: None, large: true, cancelled: &never, progress: &|_| {} };
    let together = fetch::Together::of(&names);
    assert_eq!(["water", "buildings"].map(|layer| fetch::count(request(layer, &together)).unwrap().objects), [Some(4), Some(1)]);
    assert_eq!(simulator.requests.lock().unwrap().len(), 1);
    let together = fetch::Together::of(&names);
    let [water, buildings] = ["water", "buildings"].map(|layer| fetch::fetch(request(layer, &together)).unwrap());
    assert_eq!(simulator.requests.lock().unwrap().len(), 2);
    let ids = |delivery: &Delivery| delivery.features.iter().map(|f| f["id"].as_str().unwrap().to_owned()).collect::<Vec<_>>();
    assert_eq!((ids(&water), ids(&buildings)), (vec!["relation/71".to_owned()], vec!["way/72".to_owned()]));
    let parts = water.features[0]["geometry"]["coordinates"].as_array().unwrap();
    let [pond, lake] = parts.as_slice() else { panic!("{parts:?}") };
    let set = |points: &[[f64; 2]]| points.iter().map(|p| json!(p).to_string()).collect::<BTreeSet<_>>();
    assert_eq!(pond.as_array().unwrap().len(), 1);
    assert_eq!(corners(&lake[0]), set(&[[5.001, 52.001], [5.009, 52.001], [5.009, 52.006], [5.001, 52.006]]));
    assert_eq!(corners(&lake[1]), set(&[[5.003, 52.003], [5.005, 52.003], [5.005, 52.004], [5.003, 52.004]]));
    assert!(parts.iter().flat_map(|part| part.as_array().unwrap()).all(|ring| ring[0] == ring.as_array().unwrap()[ring.as_array().unwrap().len() - 1]));
}

fn tiles(visible: impl Fn(&str) -> bool + Send + 'static) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let host = listener.local_addr().unwrap().to_string();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let request = request_in(&mut stream);
            let alpha = if visible(request.split_whitespace().nth(1).unwrap()) { 255 } else { 0 };
            let mut png = std::io::Cursor::new(Vec::new());
            image::RgbaImage::from_pixel(256, 256, image::Rgba([90, 120, 60, alpha])).write_to(&mut png, image::ImageFormat::Png).unwrap();
            let png = png.into_inner();
            let _ = write!(stream, "HTTP/1.1 200 X\r\nContent-Type: image/png\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", png.len());
            let _ = stream.write_all(&png);
        }
    });
    host
}

#[test]
fn a_picture_without_a_visible_pixel_is_told_and_a_partly_empty_one_is_not() {
    let notes = |host: String| {
        let form = json!({
            "form": 1, "id": "invented-tiles", "revision": 1, "name": {"en": "Invented tiles"}, "subject": "aerial", "technique": "xyz", "delivery": "image",
            "url": format!("http://{host}/{{z}}/{{x}}/{{y}}.png"), "layers": [{"name": "tiles"}], "tiles": {"max_zoom": 18}, "attribution": "Invented"
        });
        let form = Form { read_from: ReadFrom::typed(Nearness::ThisComputer), ..Form::parse(&form.to_string(), &Kinds::shipped().unwrap()).unwrap() };
        let mut site = Site { crs: "EPSG:3857".into(), width: 400.0, height: 400.0, ..Site::default() };
        site.set_origin(500_000.0, 6_800_000.0).unwrap();
        let out = std::env::temp_dir().join(format!("ois-blank-{}-{}", std::process::id(), host.replace(':', "-")));
        let never = || false;
        let server = picture::server(&form, None, &never).unwrap();
        let asked = picture::Asked { placement: &Placement::start(), site: &site, resolution: 1.0, out_dir: &out, progress: &|_| {} };
        let pictured = picture::fetch(&server, &asked).unwrap();
        let _ = std::fs::remove_dir_all(&out);
        pictured.notes
    };
    assert!(notes(tiles(|_| false)).contains(&picture::Note::Blank));
    let once = AtomicUsize::new(0);
    assert!(!notes(tiles(move |_| once.fetch_add(1, Ordering::SeqCst) == 0)).contains(&picture::Note::Blank));
}

#[test]
fn a_building_that_reaches_in_from_the_next_square_arrives() {
    let host = measurements(|path| match path {
        "/400_5600.geojson" => Some(r#"{"type":"FeatureCollection","features":[{"type":"Feature","properties":{"id":"here"},"geometry":{"type":"Polygon","coordinates":[[[400010,5600010],[400020,5600010],[400020,5600020],[400010,5600010]]]}}]}"#),
        "/399_5600.geojson" => Some(r#"{"type":"FeatureCollection","features":[{"type":"Feature","properties":{"id":"next door"},"geometry":{"type":"Polygon","coordinates":[[[399980,5600010],[400005,5600010],[400005,5600020],[399980,5600010]]]}},{"type":"Feature","properties":{"id":"far"},"geometry":{"type":"Polygon","coordinates":[[[399100,5600010],[399110,5600010],[399110,5600020],[399100,5600010]]]}}]}"#),
        "/400_5599.geojson" => Some(r#"{"type":"FeatureCollection","features":[]}"#),
        _ => None,
    });
    let evidence: serde_json::Map<String, Json> = ["kind", "identifier", "status"].map(|claim| (claim.to_owned(), json!({"at": "field name", "says": "name"}))).into_iter().collect();
    let form = json!({
        "form": 1, "id": "invented-squares", "revision": 1, "name": {"en": "Invented squares"}, "subject": "buildings", "technique": "file", "delivery": "objects", "crs": "EPSG:25832",
        "url": format!("http://{host}/{{west:/1000}}_{{south:/1000}}.geojson"), "tiles": {"span": 1000}, "layers": [{"name": "*.geojson"}], "attribution": "Invented",
        "meaning": {"kind": "building", "identifier": ["id"], "status": {"all": "existing"}, "properties": {}, "evidence": evidence}
    });
    let form = Form { read_from: ReadFrom::typed(Nearness::ThisComputer), ..Form::parse(&form.to_string(), &Kinds::shipped().unwrap()).unwrap() };
    let never = || false;
    let area = Area { crs: "EPSG:25832".into(), bbox: [400000.0, 5600000.0, 400050.0, 5600050.0] };
    let request = Request { form: &form, layer: "*.geojson", together: &fetch::Together::default(), area, key: None, most: None, large: false, cancelled: &never, progress: &|_| {} };
    let delivery = fetch::fetch(request).unwrap();
    let arrived: BTreeSet<&str> = delivery.features.iter().filter_map(|f| f["properties"]["id"].as_str()).collect();
    assert_eq!(arrived, BTreeSet::from(["here", "next door"]));
    assert!(delivery.complete, "{:?}", delivery.notes);
}

fn measurements(of: fn(&str) -> Option<&'static str>) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let host = listener.local_addr().unwrap().to_string();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let request = request_in(&mut stream);
            let (status, body) = of(request.split_whitespace().nth(1).unwrap()).map_or((404, ""), |body| (200, body));
            let _ = write!(stream, "HTTP/1.1 {status} X\r\nContent-Type: text/csv\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
        }
    });
    host
}

#[test]
fn the_last_highest_and_lowest_level_count_only_what_was_measured_and_found_good() {
    let host = measurements(|path| match path {
        "/a/assessed" => Some("2024-03-01T12:00:00+01:00,-0.80,good,,\n,,,,\n2024-01-01T12:00:00+01:00,-1.10,good,,\n2024-02-01T12:00:00+01:00,,wrong,,\n"),
        "/a/preliminary" => Some("2024-05-01T12:00:00+02:00,-0.95,new,,\n2024-03-01T11:00:00Z,-0.10,new,,\n2024-02-01T12:00:00+01:00,3.00,new,,\n2999-01-01T12:00:00+01:00,9.00,good,,\n"),
        "/dry/assessed" => Some("2024-01-01T12:00:00+01:00,-1.00,good,,\n2024-06-01T12:00:00+02:00,,good,dry,-2.50\n2024-03-01T12:00:00+01:00,-2.40,good,,\n"),
        "/dry/preliminary" | "/silent/assessed" | "/silent/preliminary" => Some(""),
        "/lost/assessed" => Some("2024-01-01T12:00:00+01:00,-1.00,good,,\n"),
        _ => None,
    });
    let evidence: serde_json::Map<String, Json> = ["kind", "identifier", "status", "properties.measurements", "properties.measurements.unit", "series.level", "series.level.use_only", "series.level.limits"].map(|claim| (claim.to_owned(), json!({"at": "field name", "says": "name"}))).into_iter().collect();
    let form = json!({
        "form": 1, "id": "invented-tubes", "revision": 1, "name": {"en": "Invented tubes"}, "subject": "subsurface", "technique": "ogcapi_features", "delivery": "objects",
        "url": format!("http://{host}"), "layers": [{"name": "tubes"}], "attribution": "Invented",
        "meaning": {
            "kind": "groundwater_tube", "identifier": ["name"], "status": {"all": "existing"}, "properties": {"measurements": {"from": "@level.count", "unit": "1"}},
            "series": {"level": {
                "addresses": [format!("http://{host}/{{name}}/assessed"), format!("http://{host}/{{name}}/preliminary")],
                "rows": {"format": "csv", "columns": ["time", "value", "status", "reason", "limit"]}, "time": "time", "value": "value", "status": "status",
                "use_only": [{"field": "status", "op": "in", "value": ["good", "new"]}], "limits": {"reason": "reason", "value": "limit", "below": ["dry"]}
            }},
            "evidence": evidence
        }
    });
    let form = Form { read_from: ReadFrom::typed(Nearness::ThisComputer), ..Form::parse(&form.to_string(), &Kinds::shipped().unwrap()).unwrap() };
    let mut tubes = ["a", "dry", "silent", "lost"].map(|name| json!({"type": "Feature", "properties": {"name": name}, "geometry": {"type": "Point", "coordinates": [5.0, 52.0]}}));
    let never = || false;
    let request = Request { form: &form, layer: "tubes", together: &fetch::Together::default(), area: Area { crs: "EPSG:4326".into(), bbox: [4.9, 51.9, 5.1, 52.1] }, key: None, most: None, large: false, cancelled: &never, progress: &|_| {} };
    let gathered = series::gather(&request, &mut tubes, None).unwrap();
    let results = |tube: usize| ["last", "last_time", "highest", "lowest", "below", "count"].map(|result| tubes[tube]["properties"][format!("@level.{result}")].clone());
    assert_eq!(results(0), [json!(-0.95), json!("2024-05-01 12:00 +02:00"), json!(-0.8), json!(-1.1), Json::Null, json!(3)]);
    assert_eq!(results(1), [Json::Null, json!("2024-06-01 12:00 +02:00"), json!(-1.0), Json::Null, json!(-2.5), json!(3)]);
    assert_eq!(results(2), [Json::Null, Json::Null, Json::Null, Json::Null, Json::Null, json!(0)]);
    assert_eq!(results(3), [const { Json::Null }; 6]);
    assert!(gathered.missing.len() == 1 && gathered.missing[0].contains("lost"), "{:?}", gathered.missing);
}

fn refusing(status: u16, page: &'static str) -> (SocketAddr, Arc<AtomicUsize>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let host = listener.local_addr().unwrap();
    let asked = Arc::new(AtomicUsize::new(0));
    let counted = asked.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            request_in(&mut stream);
            counted.fetch_add(1, Ordering::SeqCst);
            let _ = write!(stream, "HTTP/1.1 {status} X\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{page}", page.len());
        }
    });
    (host, asked)
}

#[test]
fn a_server_that_refuses_is_asked_once() {
    const FIREWALL: &str = "<html><head><title>Request Rejected</title></head><body>The requested URL was rejected. Your support ID is: 1</body></html>";
    for (status, page) in [(401, "no"), (403, "no"), (407, "no"), (429, "no"), (200, FIREWALL)] {
        let (host, asked) = refusing(status, page);
        for source in ["lyon-trees", "nyc-buildings"] {
            let form = form(source, &host.to_string());
            let area = Area { crs: "EPSG:4326".into(), bbox: [4.825, 45.725, 4.835, 45.735] };
            let answer = fetch::fetch(Request { form: &form, layer: &form.layers[0].name, together: &fetch::Together::default(), area, key: None, most: None, large: true, cancelled: &|| false, progress: &|_| {} });
            assert!(!answer.is_ok_and(|delivery| delivery.complete), "{status}");
        }
        assert_eq!(asked.load(Ordering::SeqCst), 1, "{status}");
    }
}

#[test]
fn a_place_with_fewer_decimals_than_its_neighbours_is_not_promised_their_accuracy() {
    let at = |coordinates: Json| json!({"geometry": {"type": "", "coordinates": coordinates}});
    let fine = |n: usize| at(json!([4.0 + (n * 7919 % 999983) as f64 / 1e6, 51.0 + (n * 104729 % 999983) as f64 / 1e6]));
    let told = |objects: &[Json]| {
        let delivered: Vec<&Json> = objects.iter().collect();
        let rounded = Rounded::of(&delivered, "EPSG:4326", &|row| Some(format!("no. {row}")));
        rounded.beside(String::new(), Accuracy::Within(rounded.metres))
    };
    let mut objects: Vec<Json> = (1..=300).map(fine).collect();
    assert_eq!(told(&objects), "");
    objects.push(at(json!([4.671, 51.820001])));
    assert_eq!(told(&objects), "");
    objects.push(at(json!([4.671000000000001, 51.82])));
    objects.push(at(json!([[4.6711, 51.8202], [4.6713, 51.8204], [4.6715, 51.8206]])));
    let told = told(&objects);
    assert!(told.contains("65.4 m (no. 301)") && told.contains("6.5 m (no. 302)"), "{told}");
}
