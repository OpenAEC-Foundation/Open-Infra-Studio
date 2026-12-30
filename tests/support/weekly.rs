use super::*;
use crate::gis::{arcgis, bag3d, bgt, caps, crs, ogcapi, pointcloud::Edition, raster, servers, site, wfs};
use crate::sources::{form::{AxisOrder, Delivery, Form}, gml, heights, techniques::{arcgis_layer, geotiff, located, ogcapi_features, wms, wmts}};
use serde_json::{json, Value};
use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;

const WORLD: &str = "EPSG:4326";

#[derive(Default)]
struct Batch {
    since: Cell<Option<Instant>>,
    refused: BTreeSet<String>,
}

struct Probe {
    id: String,
    name: String,
    kind: String,
    url: String,
    layer: String,
    area: [f64; 4],
    crs: String,
    form: Option<Form>,
}

fn centre([w, s, e, n]: [f64; 4]) -> [f64; 2] {
    [(w + e) / 2., (s + n) / 2.]
}

fn probes() -> Vec<Probe> {
    let forms: &[(&str, &str)] = include!(concat!(env!("OUT_DIR"), "/forms.rs"));
    let kinds = crate::things::kinds::Kinds::shipped().unwrap();
    let mut list = Vec::new();
    for (id, text) in forms {
        let f = Form::parse(text, &kinds).unwrap_or_else(|e| panic!("{id}: {e:?}"));
        let sample = f.check.as_ref().and_then(|check| check.sample.as_ref()).expect("missing sample");
        list.push(Probe { id: format!("form/{}", f.id), name: f.called("en").into(), kind: f.technique.clone(), url: f.url.clone(),
            layer: f.layers[0].name.clone(), area: sample.area, crs: sample.crs.clone(), form: Some(f) });
    }
    assert!(!list.is_empty() && !servers::world().is_empty());
    for s in servers::presets() {
        let world = servers::world().iter().find(|p| p.id == s.id);
        let kind = match s.kind { servers::ServerKind::Wms => "wms", servers::ServerKind::Wfs => "wfs", servers::ServerKind::Xyz => "xyz" };
        let [x, y] = world.and_then(|p| p.bbox).map(centre).unwrap_or(if s.id.starts_with("vl-") { [4.4, 51.2] } else { [5.12, 52.09] });
        let area = [x - 0.001, y - 0.001, x + 0.001, y + 0.001];
        list.push(Probe { id: format!("map/{}", s.id), name: s.name, kind: kind.into(), url: s.url,
            layer: s.default_layer, area, crs: WORLD.into(), form: None });
    }
    let mut builtin = |id: &str, name: &str, kind: &str, url: String, layer: &str| {
        list.push(Probe { id: format!("builtin/{id}"), name: name.into(), kind: kind.into(), url, layer: layer.into(),
            area: [104450., 425450., 104550., 425550.], crs: "EPSG:28992".into(), form: None });
    };
    builtin("bgt", "BGT", "bgt", bgt::API.into(), "wegdeel");
    builtin("bag3d", "3D BAG", "bag3d", bag3d::API.into(), "");
    for edition in Edition::ALL {
        builtin(&edition.short().to_lowercase(), edition.label(), "copc", edition.tile_url(104000, 425000), "");
    }
    list
}

impl Probe {
    fn bounds(&self, code: &str) -> Result<[f64; 4], String> {
        if self.crs == code { return Ok(self.area) }
        site::envelope(self.area, &crs::Transformer::new(&self.crs, code)?)
    }

    fn system(&self) -> &str {
        if let Some(f) = &self.form {
            return f.request_crs.as_deref().unwrap_or(match self.kind.as_str() {
                "wms" if f.delivery == Delivery::Heights => f.crs.as_deref().unwrap_or(&self.crs),
                "ogcapi_features" | "opendatasoft" | "socrata" => WORLD,
                _ => &self.crs,
            });
        }
        servers::world().iter().find(|p| self.id.strip_prefix("map/") == Some(p.id.as_str()))
            .and_then(|p| p.crs.first()).map_or(WORLD, String::as_str)
    }

    fn request(&self) -> Result<(&str, String), String> {
        let url = self.url.trim_end_matches('/');
        let layer = &self.layer;
        let code = self.system();
        let wkid = code.split(':').next_back().unwrap();
        let bbox = |b: [f64; 4]| b.map(|x| x.to_string()).join(",");
        let feature = "features";
        let tiles = self.form.as_ref().and_then(|f| f.tiles.as_ref());
        Ok(match self.kind.as_str() {
            "wfs" | "wms" if layer.is_empty() => ("layers", with_params(url, &[("service", self.kind.to_uppercase()), ("request", "GetCapabilities".into())])),
            "wms" => {
                let heights = self.form.as_ref().is_some_and(|f| f.delivery == Delivery::Heights);
                let format = if heights { tiles.and_then(|t| t.format.as_deref()).ok_or("Unknown height format")? } else { "image/png" };
                let style = tiles.and_then(|t| t.style.as_deref()).unwrap_or_default();
                (if heights { "heights" } else { "image" }, raster::map_url(url, true, layer, style, code, self.bounds(code)?, 64, 64, format))
            }
            "wfs" => {
                let b = self.bounds(code)?;
                let area = if self.form.as_ref().is_some_and(|f| f.axis_order == AxisOrder::EastNorth) {
                    format!("{},{code}", bbox(b))
                } else { wfs::bbox_in(b, code) };
                (feature, with_params(url, &[("service", "WFS".into()), ("version", "2.0.0".into()), ("request", "GetFeature".into()),
                    ("typeNames", layer.clone()), ("srsName", code.into()), ("bbox", area), ("count", "1".into())]))
            }
            "bgt" => (feature, ogcapi::first_page(url, layer, self.area, Some(bgt::CURRENT), 1)),
            "bag3d" => (feature, with_params(url, &[("bbox", bbox(self.area)), ("offset", "1".into()), ("limit", "1".into())])),
            "ogcapi_features" => {
                let mut params = vec![("limit", "1".into()), ("bbox", bbox(self.bounds(WORLD)?)), ("f", "json".into())];
                if code != WORLD { params.push(("crs", format!("http://www.opengis.net/def/crs/EPSG/0/{wkid}"))); }
                (feature, with_params(&format!("{url}/collections/{}/items", encode(layer)), &params))
            }
            "arcgis_layer" => (feature, with_params(&format!("{url}/{layer}/query"), &[("geometry", bbox(self.bounds(code)?)),
                ("geometryType", "esriGeometryEnvelope".into()), ("inSR", wkid.into()), ("outSR", wkid.into()), ("resultRecordCount", "1".into()), ("outFields", "*".into()), ("f", "json".into())])),
            "arcgis_image" => ("image", with_params(&format!("{url}/exportImage"), &[("bbox", bbox(self.area)), ("bboxSR", wkid.into()), ("size", "32,32".into()), ("f", "image".into())])),
            "opendatasoft" => (feature, with_params(&format!("{url}/api/explore/v2.1/catalog/datasets/{layer}/records"),
                &[("limit", "1".into()), ("where", { let [w,s,e,n] = self.bounds(WORLD)?; format!("in_bbox(geo_point_2d,{s},{w},{n},{e})") })])),
            "socrata" => ("one record", with_params(&format!("{url}/resource/{layer}.geojson"), &[("$limit", "1".into())])),
            "xyz" if arcgis::is_tile_cache(url) => ("tile grid", with_params(url, &[("f", "json".into())])),
            "xyz" | "height_tiles" => {
                let [lon, lat] = centre(self.bounds(WORLD)?);
                let z = i32::from(tiles.and_then(|t| t.max_zoom).unwrap_or(14).min(14));
                let n = 2f64.powi(z);
                let tile = |v: f64| (v * n).clamp(0., n - 1.) as i64;
                ("image", raster::tile_url(url, z, tile((lon + 180.) / 360.), tile((1. - lat.to_radians().tan().asinh() / std::f64::consts::PI) / 2.)))
            }
            "wmts" if url.ends_with(".xml") => ("layers", url.into()),
            "wmts" => ("layers", with_params(url, &[("service", "WMTS".into()), ("request", "GetCapabilities".into())])),
            "wcs" => ("coverage", with_params(url, &[("service", "WCS".into()), ("request", "DescribeCoverage".into()), ("version","2.0.1".into()), ("coverageId", layer.clone())])),
            "cog" | "points" if tiles.is_some() => {
                if let Some(index) = tiles.and_then(|t| t.index.as_ref()) { return Ok(("index", index.clone())) }
                let span = tiles.and_then(|t| t.span).ok_or("tile size")?;
                let [x, y] = centre(self.area).map(|p| (p / span).floor() * span);
                ("file", located::fill(url, x, y, span))
            }
            "points" if url.contains("/collections/") => ("items", with_params(&format!("{url}/items"), &[("bbox", bbox(self.bounds(WORLD)?)), ("limit","1".into())])),
            "cog" if url.ends_with(".json") => ("collection", url.into()),
            "cog" if !url.ends_with(".tif") => ("items", with_params(&format!("{url}/collections/{layer}/items"), &[("bbox", bbox(self.bounds(WORLD)?)), ("limit","1".into())])),
            "file" | "cog" | "copc" => ("file", self.url.clone()),
            _ => return Err(self.kind.clone()),
        })
    }

    fn routes(&self) -> Routes {
        let follows = self.form.as_ref().map(|f| f.follows.clone()).unwrap_or_default();
        Routes { named: vec![self.url.clone()], follows, ..Routes::default() }
    }

    fn ask(&self, batch: &mut Batch) -> (&'static str, String) {
        let host = hostname(&self.url);
        if excluded(&host, &self.url) || self.form.as_ref().is_some_and(|f| f.key.is_some()) {
            ("skipped", "Excluded".into())
        } else if let Ok((mode, url)) = self.request() {
            let caller = Caller::no_nearer_than(Nearness::Internet);
            let config = Agent::config_builder().user_agent("GIS client").http_status_as_error(false)
                .timeout_global(Some(Duration::from_secs(30))).max_redirects(0).build();
            let routes = self.routes();
            let hosts = routes.hosts();
            if !batch.refused.is_disjoint(&hosts) { return ("skipped", "Stopped after refusal".into()) }
            let destination = RefCell::new(host);
            let blocked = Cell::new(false);
            const LIMIT: usize = 2 << 20;
            let answer = caller.once(&url, Asking::Service, &|up_to, at, _| {
                let host = hostname(at);
                if excluded(&host, at) || !hosts.contains(&host) || !routes.way_to(at).is_ok_and(|(checked, _)| checked == at) {
                    blocked.set(true);
                    return Err(ureq::Error::Other("destination not offered".into()));
                }
                destination.replace(host);
                if let Some(start) = batch.since.get() { std::thread::sleep(Duration::from_secs(1).saturating_sub(start.elapsed())); }
                batch.since.set(Some(Instant::now()));
                let request = agent_that_reaches(up_to, config.clone()).get(at);
                if mode == "file" { request.header("Range", "bytes=0-4095").call() } else { request.call() }
            }).and_then(|response| caller.read(response, Some(if mode == "file" { 4096 } else { LIMIT as u64 + 1 })));
            let verdict = match answer {
                Ok(answer) if answer.body.len() > LIMIT => ("skipped", format!("Only the first 2 MiB of {mode} received")),
                Ok(answer) => self.check(mode, answer),
                Err(_) if blocked.get() => ("skipped", "Redirect outside supplier".into()),
                Err(e) if e.is_refused() => ("refused", format!("Access refused (HTTP {})", e.status.unwrap_or_default())),
                Err(e) if e.status == Some(400) && missing_layer(&e.to_string()) => ("failed", "Unknown layer".into()),
                Err(e) if e.status.is_none() && e.to_string().to_lowercase().contains("connection refused") => ("failed", "Connection refused".into()),
                Err(e) if matches!(e.status, Some(400..=499)) && !matches!(e.status, Some(404 | 408 | 410)) => ("skipped", format!("Check request (HTTP {})", e.status.unwrap())),
                Err(e) => ("failed", e.status.map_or("No answer".into(), |n| format!("HTTP {n}"))),
            };
            if verdict.0 == "refused" { batch.refused.insert(destination.into_inner()); }
            verdict
        } else { ("skipped", "No safe sample request".into()) }
    }

    fn check(&self, mode: &str, answer: Fetched) -> (&'static str, String) {
        let ok = ("works", if mode == "file" { "file header" } else { mode }.to_owned());
        let unreadable = ("failed", format!("Unreadable {mode}"));
        let body = &answer.body;
        if mode == "file" && matches!(self.kind.as_str(), "copc" | "points") {
            return if body.starts_with(b"LASF") { ok } else { unreadable };
        }
        if mode == "heights" {
            let Some(form) = &self.form else { return unreadable };
            let Ok(bounds) = self.bounds(self.system()) else { return unreadable };
            let grid = wms::lattice(bounds, 64, 64);
            let band = heights::band(form, &form.layers[0]);
            return match geotiff::decode_on(body, band, &heights::nodata(form), grid) {
                Ok(data) if data.z.iter().any(|z| z.is_finite()) => ok,
                Ok(_) => ("empty", "No heights in this sample".into()),
                Err(_) => unreadable,
            };
        }
        if mode == "image" {
            if image::ImageReader::new(std::io::Cursor::new(body)).with_guessed_format().is_ok_and(|r| r.into_dimensions().is_ok()) { return ok }
            if self.kind != "arcgis_image" { return unreadable }
        }
        let text = decode_text(answer.body);
        let text = text.trim_start_matches('\u{feff}').trim();
        if mode == "index" && text.contains(".tif") { return ok }
        if text.is_empty() || crate::gis::web::is_page(text) { return unreadable }
        if let Some(error) = service_error(text) {
            return if missing_layer(&error) { ("failed", "Unknown layer".into()) } else { unreadable };
        }
        if mode == "file" {
            return if ["PK", "SQLite format", "II", "MM", "{", "PAR1"].iter().any(|sig| text.starts_with(sig))
                || text.lines().next().is_some_and(|line| line.contains([',',';','\t'])) { ok } else { unreadable };
        }
        if mode == "layers" {
            let listed = match self.kind.as_str() {
                "wms" => caps::parse_wms(&self.url, text).is_ok_and(|c| !c.layers.is_empty()),
                "wfs" => caps::parse_wfs(&self.url, text).is_ok_and(|c| !c.types.is_empty()),
                _ => wmts::parse(text).is_ok_and(|c| c.layers.iter().any(|l| l.id == self.layer)),
            };
            return if listed { ok } else { unreadable };
        }
        if mode == "coverage" {
            return if crate::xmldoc::parse(text, false).is_ok_and(|d| d.descendants().any(|n| n.has_tag_name("Envelope") || n.has_tag_name("EnvelopeWithTimePeriod"))) { ok } else { unreadable };
        }
        let mut stated = match self.kind.as_str() {
            "ogcapi_features" if self.form.as_ref().is_none_or(|f| f.crs.is_none()) => answer.content_crs.as_deref().and_then(ogcapi_features::code_of),
            _ => None,
        };
        let rows = if text.starts_with('<') && text.contains("FeatureCollection") {
            let Ok(page) = gml::read(text, &|| crs::in_metres(self.system()), None) else { return unreadable };
            page.features
        } else {
            let Ok(mut json) = serde_json::from_str::<Value>(text) else { return unreadable };
            if (self.kind.starts_with("arcgis_") || mode == "tile grid") && matches!(json["error"]["code"].as_u64(), Some(401 | 403 | 429 | 498 | 499)) {
                return ("refused", format!("Access refused (ArcGIS {})", json["error"]["code"]));
            }
            if mode == "image" { return unreadable }
            if mode == "tile grid" { return if arcgis::grid_of(&self.url, &json).is_ok() { ok } else { unreadable } }
            if mode == "collection" && json["links"].is_array() { return ok }
            if self.kind == "arcgis_layer" {
                stated = arcgis_layer::wkid_of(&json).map(|id| format!("EPSG:{id}"));
            }
            let Value::Array(rows) = (if json["features"].is_array() { json["features"].take() } else { json["results"].take() }) else { return unreadable };
            rows
        };
        let expected = self.system();
        if let Some(code) = stated.map(|s| crs::normalize(&s)).filter(|code| code != &crs::normalize(expected) && !(crs::is_web_mercator(expected) && crs::is_web_mercator(code))) {
            return ("different", format!("Expected {expected}, received {}", if crs::is_code(&code) && code.split_once(':').is_some_and(|(_, digits)| digits.parse::<u32>().is_ok()) { &code } else { "another system" }));
        }
        let Some(row) = rows.first() else { return ("empty", "No objects in this sample".into()) };
        if !row.is_object() { return unreadable }
        if let Some(m) = self.form.as_ref().and_then(|f| f.meaning(&self.layer)) {
            let fields = row.get("properties").or_else(|| row.get("attributes")).unwrap_or(row);
            let missing: Vec<_> = m.fields_read().into_iter().filter(|name| fields.get(name).is_none()).collect();
            if !missing.is_empty() { return ("works", format!("Not seen in the sample: {}", missing.join(", "))) }
        }
        ok
    }
}

fn missing_layer(message: &str) -> bool {
    let lower = message.to_ascii_lowercase();
    lower.contains("layernotdefined") || (["layer", "feature type", "featuretype", "typename"].iter().any(|name| lower.contains(name))
        && ["unknown", "not found", "not defined", "no such", "does not exist", "could not find"].iter().any(|why| lower.contains(why)))
}

fn hostname(url: &str) -> String {
    url::Url::parse(url).ok().and_then(|u| u.host_str().map(|s| s.trim_end_matches('.').to_lowercase())).unwrap_or_default()
}

fn excluded(host: &str, url: &str) -> bool {
    if host.is_empty() { return true }
    ["usgs.gov", "nationalmap.gov", "wa.gov.au", "igac.gov.co", "cali.gov.co", "nb.ca", "gnb.ca", "snb.ca", "geodienste.ch", "big.go.id",
        "tanahair.indonesia.go.id", "geus.dk", "planning.data.gov.uk", "ipi.eprostor.gov.si", "storitve.eprostor.gov.si"].iter().any(|d| host == *d || host.ends_with(&format!(".{d}")))
        || host.contains("overpass") || url.contains("/api/interpreter") || host.contains("geonb") || host.contains("newbrunswick")
        || url.to_lowercase().contains("usa_structures") || url.to_lowercase().contains("fema")
}

fn run(list: Vec<Probe>, manual: bool) -> Vec<Value> {
    let mut groups = BTreeMap::<String, Vec<Probe>>::new();
    let linked: BTreeSet<_> = list.iter().filter(|p| p.form.as_ref().is_some_and(|f| !f.follows.is_empty())).flat_map(|p| p.routes().hosts()).collect();
    for probe in list {
        let host = hostname(&probe.url);
        groups.entry(if manual || linked.contains(&host) { String::new() } else { host }).or_default().push(probe);
    }
    let queue = Mutex::new(groups.into_values());
    let results = Mutex::new(Vec::new());
    std::thread::scope(|scope| {
        for _ in 0..8 {
            scope.spawn(|| loop {
                let Some(group) = queue.lock().unwrap().next() else { break };
                let mut batch = Batch::default();
                for p in group {
                    let (status, reason) = if manual && !batch.refused.is_empty() { ("skipped", "Stopped after refusal".into()) } else { p.ask(&mut batch) };
                    results.lock().unwrap().push(json!({"id": p.id, "name": p.name, "status": status, "reason": reason}));
                }
            });
        }
    });
    let mut rows = results.into_inner().unwrap();
    rows.sort_by(|a, b| a["id"].as_str().cmp(&b["id"].as_str()));
    rows
}

#[test]
#[ignore]
fn weekly_sources() {
    let mut list = probes();
    let ids = std::env::var("SOURCES").expect("give source ids or all");
    if ids == "plan" {
        for p in list {
            println!("plan {} {} {:?}", p.id, host_of(&p.url), if excluded(&hostname(&p.url), &p.url) { Err("excluded".to_owned()) } else { p.request() });
        }
        return;
    }
    if ids != "all" {
        let chosen: BTreeSet<_> = ids.split(',').collect();
        list.retain(|p| chosen.contains(p.id.as_str()));
        assert_eq!(list.len(), chosen.len());
    }
    let path = Path::new("target/catalogue-health");
    std::fs::create_dir_all(path).unwrap();
    let rows = run(list, ids != "all");
    std::fs::write(path.join("rows.json"), serde_json::to_vec_pretty(&rows).unwrap()).unwrap();
}

#[test]
fn the_catalogue_accepts_a_map_or_its_layers_but_never_an_error_page() {
    let mut probe = Probe { id: "map/test".into(), name: "test".into(), kind: "xyz".into(), layer: "sample".into(),
        url: "https://example.invalid/{z}/{y}/{x}".into(), area: [4.,51.,6.,53.], crs: WORLD.into(), form: None };
    assert_eq!(probe.request().unwrap().1, "https://example.invalid/14/5411/8419");
    for (kind, mode, fixture) in [("xyz", "image", "tile.png"), ("xyz", "tile grid", "arcgis.json"), ("wms", "layers", "wms.xml"),
        ("wfs", "layers", "wfs.xml"), ("wmts", "layers", "wmts.xml")] {
        probe.kind = kind.into();
        let check = |file| probe.check(mode, Fetched { status: 200, retry_after: None, body: std::fs::read(Path::new("tests/fixtures/catalogue-health").join(file)).unwrap(),
            url: probe.url.clone(), content_crs: None, content_type: String::new() }).0;
        assert_eq!(check(fixture), "works", "{fixture}");
        assert_eq!(check("exception.xml"), "failed");
    }
}
