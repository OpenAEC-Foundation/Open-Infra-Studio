use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::Read;
use std::sync::atomic::{AtomicU64, Ordering};

use ::i3s::{Geometry, GeometryCounts, GeometryDescriptor, GeometryValues, LegacyGeometryCodec, ResourceCodec, UncompressedGeometryCodec};
use flate2::read::MultiGzDecoder;
use i_overlay::core::fill_rule::FillRule;
use i_overlay::float::simplify::SimplifyShape;
use serde_json::{json, Map, Value as Json};

use crate::gis::citygml::{Part as Surface, Whole, Wholes};
use crate::gis::{arcgis, crs, globe, units, vector};
use crate::lang::tr;
use crate::sources::city;
use crate::sources::fetch::{self, Answer, Area, End, Fault, Field, Offered, Part, Server, Session, Technique};

pub struct Reader;

const MAX_NODES: usize = 2048;
const MAX_BYTES: u64 = 128 << 20;
const MAX_FACES: usize = 400_000;
const MAX_REQUESTS: usize = 4096;
const MAX_VALUES: usize = 2_000_000;

type Result<T> = std::result::Result<T, Fault>;
type Point = [f64; 3];
type Triangle = [Point; 3];

fn invalid(part: &str) -> Fault {
    format!("I3S · {} {part}", tr("ontbreekt of is ongeldig:", "missing or invalid:")).into()
}

fn segment(value: &Json) -> Result<String> {
    let name = crate::sources::meaning::text(value).ok_or_else(|| invalid("id"))?;
    if name.is_empty() || !name.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-')) {
        return Err(invalid("id"));
    }
    Ok(name)
}

fn number(value: &Json, name: &str) -> Result<usize> {
    value[name].as_u64().and_then(|v| u32::try_from(v).ok()).map(|v| v as usize).ok_or_else(|| invalid(name))
}

fn list<'a>(value: &'a Json, name: &str) -> Result<&'a [Json]> {
    match &value[name] {
        Json::Null => Ok(&[]),
        Json::Array(items) => Ok(items),
        _ => Err(invalid(name)),
    }
}

fn supported(layer: &Json) -> Result<()> {
    match layer["layerType"].as_str().ok_or_else(|| invalid("layerType"))? {
        "3DObject" | "Building" => Ok(()),
        other => Err(format!(
            "I3S · {other} · {}",
            tr(
                "dit type scènelaag kan niet worden gelezen. Kies 3DObject of Building.",
                "this scene layer type cannot be read. Choose 3DObject or Building."
            )
        )
        .into()),
    }
}

fn raw(definition: &Json) -> Result<(usize, &Json)> {
    let buffers = list(definition, "geometryBuffers")?;
    if let Some(raw) = buffers.iter().enumerate().find(|(_, b)| b["position"].is_object() && b["compressedAttributes"].is_null()) {
        return Ok(raw);
    }
    if buffers.iter().any(|b| b["compressedAttributes"]["encoding"] == "draco") {
        return Err(tr(
            "I3S · Alleen Draco. Kies een scènelaag met ongecomprimeerde geometrie.",
            "I3S · Draco only. Choose a scene layer with uncompressed geometry.",
        )
        .into());
    }
    Err(invalid("geometryBuffers"))
}

struct Reading<'a> {
    server: &'a Server<'a>,
    left: AtomicU64,
    requests: usize,
    nodes: usize,
    faces: usize,
    values: usize,
}

impl<'a> Reading<'a> {
    fn new(server: &'a Server<'a>) -> Self {
        Self { server, left: AtomicU64::new(MAX_BYTES), requests: 0, nodes: 0, faces: 0, values: 0 }
    }

    fn count(&self) -> String {
        format!(
            "I3S · {} {} · {} · {} {}",
            self.nodes,
            tr("knopen", "nodes"),
            fetch::megabytes(MAX_BYTES - self.left.load(Ordering::Relaxed)),
            self.faces,
            tr("driehoeken", "triangles")
        )
    }

    fn limit(&self, reached: String) -> Fault {
        format!("{} · {} {reached}. {}", self.count(), tr("Grens bereikt", "Limit reached"), tr("Kies een kleiner gebied.", "Choose a smaller area."))
            .into()
    }

    fn bytes(&mut self, url: &str) -> Result<Vec<u8>> {
        if self.requests >= MAX_REQUESTS {
            return Err(self.limit(format!("{MAX_REQUESTS} {}", tr("aanvragen", "requests"))));
        }
        if self.left.load(Ordering::Relaxed) == 0 {
            return Err(self.limit(fetch::megabytes(MAX_BYTES)));
        }
        self.requests += 1;
        let got = self.server.once_within(url, &self.left).map_err(|e| {
            if self.left.load(Ordering::Relaxed) == 0 {
                self.limit(fetch::megabytes(MAX_BYTES))
            } else {
                e
            }
        })?;
        let body = self.server.data(got)?.body;
        if !body.starts_with(&[31, 139]) {
            return Ok(body);
        }
        let room = self.left.load(Ordering::Relaxed) + body.len() as u64;
        let mut data = Vec::new();
        MultiGzDecoder::new(&body[..]).take(room + 1).read_to_end(&mut data).map_err(|_| invalid("gzip"))?;
        if data.len() as u64 > room {
            return Err(self.limit(fetch::megabytes(MAX_BYTES)));
        }
        self.left.store(room - data.len().max(body.len()) as u64, Ordering::Relaxed);
        Ok(data)
    }

    fn json(&mut self, url: &str) -> Result<Json> {
        let doc: Json = serde_json::from_slice(&self.bytes(url)?).map_err(|_| invalid("JSON"))?;
        if let Some(error) = doc.get("error") {
            let why = format!("I3S · {} · {}", error["code"], error["message"].as_str().unwrap_or_default());
            return Err(if matches!(error["code"].as_u64(), Some(401 | 403 | 498 | 499)) { Fault::Locked(why) } else { Fault::Refused(why) });
        }
        Ok(doc)
    }

    fn node(&mut self) -> Result<()> {
        if self.nodes >= MAX_NODES {
            return Err(self.limit(format!("{MAX_NODES} {}", tr("knopen", "nodes"))));
        }
        self.nodes += 1;
        self.server.tell(self.count());
        Ok(())
    }
}

struct Heights {
    scale: f64,
    model: String,
    datum: Option<String>,
}

impl Heights {
    fn of(layer: &Json, crs: &str) -> Result<Self> {
        let sr = &layer["spatialReference"];
        let info = &layer["heightModelInfo"];
        let vertical = info["vertCRS"].as_str().unwrap_or_default();
        let datum = sr["latestVcsWkid"]
            .as_u64()
            .or_else(|| sr["vcsWkid"].as_u64())
            .map(|n| format!("EPSG:{n}"))
            .or_else(|| crs::vertical_part(crs).map(str::to_owned))
            .or_else(|| vertical.to_ascii_uppercase().starts_with("EPSG:").then(|| crs::normalize(vertical)))
            .or_else(|| crs::code_for_name(vertical).filter(|code| crs::is_vertical(code)));
        let elevation = &layer["elevationInfo"];
        if let Some(mode) = elevation["mode"].as_str().filter(|mode| *mode != "absoluteHeight") {
            return Err(format!("I3S · {mode} · {}", tr("Kies een laag met absolute hoogtes.", "Choose a layer with absolute heights.")).into());
        }
        let scale = match info["heightUnit"].as_str().or_else(|| elevation["unit"].as_str()) {
            Some(unit) => units::length_in_metres(unit).ok_or_else(|| invalid(&format!("heightUnit {unit}")))?,
            None if crs::is_geographic(crs) => 1.0,
            None => datum.as_deref().and_then(crs::stated_height_unit).or_else(|| crs::metres_per_unit(crs)).ok_or_else(|| invalid("heightUnit"))?,
        };
        let model = info["heightModel"].as_str().filter(|s| !s.is_empty()).unwrap_or(tr("onbekend", "unknown"));
        let model = [tr("Hoogtemodel", "Height model"), model, vertical, datum.as_deref().unwrap_or_default()]
            .into_iter()
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(" · ");
        Ok(Self { scale, model, datum })
    }
}

fn system(layer: &Json) -> Result<String> {
    let sr = &layer["spatialReference"];
    let store = &layer["store"];
    let systems = sr["latestWkid"]
        .as_u64()
        .or_else(|| sr["wkid"].as_u64())
        .map(arcgis::wkid_crs)
        .into_iter()
        .chain(["indexCRS", "vertexCRS"].into_iter().filter_map(|name| store[name].as_str().map(crs::normalize)));
    let mut codes = systems.map(|code| crs::ensure(&code).map(|known| known.code));
    let code = codes.next().ok_or_else(|| invalid("spatialReference"))??;
    for other in codes {
        if crs::without_height(&other?) != crs::without_height(&code) {
            return Err(invalid("indexCRS / vertexCRS"));
        }
    }
    Ok(code)
}

struct Layer {
    url: String,
    info: Json,
    prefix: String,
    heights: Heights,
}

fn components<'a>(layer: &'a Json, parts: &mut Vec<&'a Json>) -> Result<()> {
    let children = list(layer, "sublayers")?;
    let full_model = children.iter().any(|s| s["modelName"] == "FullModel" && s["isEmpty"] != true);
    if children.is_empty() {
        return Err(invalid("sublayers"));
    }
    for child in children {
        if child["isEmpty"] == true || (child["modelName"] == "Overview" && full_model) {
            continue;
        }
        if child["layerType"] == "group" {
            components(child, parts)?;
        } else {
            supported(child)?;
            parts.push(child);
        }
    }
    Ok(())
}

struct Scene<'a> {
    reading: Reading<'a>,
    offered: Offered,
    layers: Vec<Layer>,
}

impl<'a> Scene<'a> {
    fn open(server: &'a Server<'a>) -> Result<Self> {
        server.objects_only()?;
        let mut reading = Reading::new(server);
        let id = &server.layer.name;
        let base = server.form.url.trim_end_matches('/');
        let key = layer_key(id).ok_or_else(|| invalid("layer id"))?;
        let url = format!("{base}/layers/{key}");
        let main = reading.json(&format!("{url}?f=json"))?;
        supported(&main)?;
        let crs = system(&main)?;
        if server.form.crs.as_ref().is_some_and(|s| crs::normalize(s) != crs) {
            return Err(invalid(&format!("CRS · {crs}")));
        }
        let extent = super::arcgis_layer::lonlat_extent(&main, "fullExtent").or_else(|| {
            let bbox = serde_json::from_value(main["store"]["extent"].clone()).ok()?;
            Area { crs: crs.clone(), bbox }.lonlat()
        });
        let mut offered = Offered {
            name: id.clone(),
            title: main["name"].as_str().unwrap_or_default().into(),
            description: main["description"].as_str().unwrap_or_default().into(),
            crs: vec![crs.clone()],
            storage: Some(crs.clone()),
            extent,
            said: fetch::said(&main),
            ..Default::default()
        };
        let mut layers = Vec::new();
        if main["layerType"] == "Building" && !main["sublayers"].is_null() {
            let mut parts = Vec::new();
            components(&main, &mut parts)?;
            for part in parts {
                let sub = number(part, "id")?;
                let url = format!("{url}/sublayers/{sub}");
                let mut info = reading.json(&format!("{url}?f=json"))?;
                supported(&info)?;
                for key in ["spatialReference", "heightModelInfo", "elevationInfo"] {
                    if info[key].is_null() {
                        info[key] = main[key].clone();
                    }
                }
                if system(&info)? != crs {
                    return Err(invalid("sublayers · CRS"));
                }
                layers.push(Layer { url, prefix: format!("{sub}/"), heights: Heights::of(&info, &crs)?, info });
            }
        } else {
            layers.push(Layer { url, prefix: String::new(), heights: Heights::of(&main, &crs)?, info: main });
        }
        let mut fields = BTreeMap::new();
        for layer in &layers {
            let info = &layer.info;
            if info["nodePages"].is_object() {
                let definitions = list(info, "geometryDefinitions")?;
                if !definitions.iter().any(|d| raw(d).is_ok()) {
                    raw(definitions.first().ok_or_else(|| invalid("geometryDefinitions"))?)?;
                }
            } else if !info["store"]["defaultGeometrySchema"].is_object() {
                return Err(invalid("defaultGeometrySchema"));
            }
            if !offered.description.contains(&layer.heights.model) {
                offered.description.push_str(&format!("\n{}", layer.heights.model));
            }
            for column in list(info, "attributeStorageInfo")? {
                let name = column["name"].as_str().ok_or_else(|| invalid("attributeStorageInfo.name"))?;
                if name.starts_with(city::OF_THE_BODY) {
                    return Err(invalid(&format!("attributeStorageInfo.name · {name}")));
                }
                let field = list(info, "fields")?.iter().find(|f| f["name"] == name).unwrap_or(&Json::Null);
                if field["type"] == "esriFieldTypeOID" && layers.len() == 1 {
                    offered.identifier = Some(name.into());
                }
                fields.entry(name.to_owned()).or_insert_with(|| Field {
                    name: name.into(),
                    number: column["attributeValues"]["valueType"] != "String",
                    alias: field["alias"].as_str().filter(|a| *a != name).map(str::to_owned),
                    ..Default::default()
                });
            }
        }
        offered.fields = fields.into_values().collect();
        for name in [city::LOWEST, city::HIGHEST] {
            offered.fields.push(Field { name: name.into(), number: true, description: Some("[m]".into()), ..Default::default() });
        }
        Ok(Self { reading, offered, layers })
    }
}

fn layer_key(id: &str) -> Option<String> {
    match id.split_once("/sublayers/") {
        Some((main, sub)) => Some(format!("{}/sublayers/{}", main.parse::<u32>().ok()?, sub.parse::<u32>().ok()?)),
        None => Some(id.parse::<u32>().ok()?.to_string()),
    }
}

impl Technique for Reader {
    fn recognise(&self, address: &str, _: Option<&Answer>) -> Option<(String, Option<String>)> {
        let path = address.split(['?', '#']).next()?.trim_end_matches('/');
        let lower = path.to_ascii_lowercase();
        let end = lower.rfind("/sceneserver")? + "/sceneserver".len();
        let layer = if path.len() == end { None } else { Some(layer_key(lower[end..].strip_prefix("/layers/")?)?) };
        Some((path[..end].to_owned(), layer))
    }

    fn offer(&self, server: &Server, _: Option<&Area>) -> Result<Vec<Offered>> {
        let root = Reading::new(server).json(&format!("{}?f=json", server.form.url.trim_end_matches('/')))?;
        let layers = list(&root, "layers")?;
        if layers.is_empty() {
            return Err(invalid("layers"));
        }
        layers
            .iter()
            .map(|l| {
                if layers.len() == 1 && !l["layerType"].is_null() {
                    supported(l)?;
                }
                Ok(Offered { name: number(l, "id")?.to_string(), title: l["name"].as_str().unwrap_or_default().into(), ..Default::default() })
            })
            .collect()
    }

    fn describe(&self, server: &Server) -> Result<Offered> {
        Ok(Scene::open(server)?.offered)
    }

    fn open<'a>(&self, server: &'a Server<'a>) -> Result<Box<dyn Session + 'a>> {
        Ok(Box::new(Scene::open(server)?))
    }
}

fn take<const N: usize>(data: &mut &[u8]) -> Result<[u8; N]> {
    data.split_off(..N).and_then(|b| b.try_into().ok()).ok_or_else(|| invalid("attributeValues"))
}

fn values(column: &Json, mut data: &[u8], rows: &mut [Map<String, Json>]) -> Result<()> {
    let name = column["name"].as_str().ok_or_else(|| invalid("name"))?;
    let value = column.get("attributeValues").unwrap_or(&column["objectIds"]);
    let kind = value["valueType"].as_str().ok_or_else(|| invalid(name))?;
    if u32::from_le_bytes(take(&mut data)?) as usize != rows.len() || value["valuesPerElement"].as_u64().unwrap_or(1) != 1 {
        return Err(invalid(name));
    }
    let mut sizes: &[u8] = &[];
    match kind {
        "String" => {
            let bytes = u32::from_le_bytes(take(&mut data)?) as usize;
            sizes = data.split_off(..rows.len() * 4).ok_or_else(|| invalid(name))?;
            if data.len() != bytes {
                return Err(invalid(name));
            }
        }
        "Float64" | "UInt64" | "Int64" | "Oid64" => {
            take::<4>(&mut data)?;
        }
        _ => {}
    }
    for row in rows {
        let v = match kind {
            "String" => {
                let length = u32::from_le_bytes(take(&mut sizes)?) as usize;
                if length == 0 {
                    Json::Null
                } else {
                    let bytes = data.split_off(..length).and_then(|b| b.strip_suffix(&[0])).ok_or_else(|| invalid(name))?;
                    Json::from(std::str::from_utf8(bytes).map_err(|_| invalid(name))?)
                }
            }
            "Float64" => Json::from(f64::from_le_bytes(take(&mut data)?)),
            "Float32" => Json::from(f32::from_le_bytes(take(&mut data)?)),
            "Int64" => Json::from(i64::from_le_bytes(take(&mut data)?)),
            "Int32" => Json::from(i32::from_le_bytes(take(&mut data)?)),
            "Int16" => Json::from(i16::from_le_bytes(take(&mut data)?)),
            "Int8" => Json::from(i8::from_le_bytes(take(&mut data)?)),
            "UInt64" | "Oid64" => Json::from(u64::from_le_bytes(take(&mut data)?)),
            "UInt32" | "Oid32" => Json::from(u32::from_le_bytes(take(&mut data)?)),
            "UInt16" => Json::from(u16::from_le_bytes(take(&mut data)?)),
            "UInt8" => Json::from(u8::from_le_bytes(take(&mut data)?)),
            _ => return Err(invalid(kind)),
        };
        if row.insert(name.to_owned(), v).is_some() {
            return Err(invalid(name));
        }
    }
    if !data.is_empty() {
        return Err(invalid(name));
    }
    Ok(())
}

#[derive(Default)]
struct Object {
    attributes: Map<String, Json>,
    triangles: Vec<Triangle>,
    touches: bool,
}

impl Object {
    fn whole(self, id: String) -> Result<Whole> {
        let mut whole = Whole { id, attributes: self.attributes, ..Default::default() };
        let mut plan = Vec::new();
        let mut low = f64::INFINITY;
        let mut seen = HashSet::new();
        for triangle in self.triangles {
            let mut key = triangle.map(|p| p.map(f64::to_bits));
            key.sort_unstable();
            if !seen.insert(key) {
                continue;
            }
            let [a, b, c] = triangle;
            low = low.min(a[2]).min(b[2]).min(c[2]);
            let cross = (b[0] - a[0]) * (c[1] - a[1]) - (c[0] - a[0]) * (b[1] - a[1]);
            if cross != 0.0 {
                let mut footprint = triangle.map(|[x, y, _]| [x, y]);
                if cross < 0.0 {
                    footprint.reverse();
                }
                plan.push(footprint.to_vec());
            }
            whole.surfaces.push((Surface::Any, vec![triangle.to_vec()]));
        }
        whole.footprint = plan
            .simplify_shape(FillRule::NonZero)
            .into_iter()
            .map(|shape| shape.into_iter().map(|ring| ring.into_iter().map(|[x, y]| [x, y, low]).collect()).collect())
            .collect();
        if whole.footprint.is_empty() {
            return Err(invalid(&format!("{} · {}", whole.id, tr("geen omtrek", "no outline"))));
        }
        Ok(whole)
    }
}

fn position(offset: &[f32], origin: Point, scale: f64) -> Result<Point> {
    let [x, y, z] = origin;
    let point = [x + f64::from(offset[0]), y + f64::from(offset[1]), (z + f64::from(offset[2])) * scale];
    if !point.iter().all(|v| v.is_finite()) {
        return Err(invalid("position"));
    }
    Ok(point)
}

struct Selection {
    area: [f64; 4],
    global: bool,
    objects: BTreeMap<String, Object>,
}

impl Selection {
    fn mesh(&mut self, layer: &Layer, reading: &mut Reading, center: Point, attributes: &str, geometry: Geometry) -> Result<()> {
        let Geometry {
            position: Some(GeometryValues::F32(xyz)),
            vertex_count,
            feature_count,
            feature_id: Some(ids),
            face_range: Some(GeometryValues::U32(ranges)),
            faces: None,
            ..
        } = geometry
        else {
            return Err(invalid("position / featureId / faceRange"));
        };
        if vertex_count == 0
            || !vertex_count.is_multiple_of(3)
            || xyz.len() != vertex_count * 3
            || ids.len() != feature_count
            || ranges.len() != feature_count * 2
            || feature_count > vertex_count / 3
        {
            return Err(invalid("vertexCount / featureCount"));
        }
        reading.faces += vertex_count / 3;
        if reading.faces > MAX_FACES {
            return Err(reading.limit(format!("{MAX_FACES} {}", tr("driehoeken", "triangles"))));
        }
        let mut features = Vec::with_capacity(feature_count);
        let mut next = 0;
        for (i, range) in ranges.chunks_exact(2).enumerate() {
            let id = match &ids {
                GeometryValues::U64(v) => v[i],
                GeometryValues::U32(v) => u64::from(v[i]),
                GeometryValues::U16(v) => u64::from(v[i]),
                _ => return Err(invalid("featureId")),
            };
            let first = range[0] as usize;
            let last = range[1] as usize;
            if first != next || first > last || last >= vertex_count / 3 {
                return Err(invalid("faceRange"));
            }
            next = last + 1;
            let key = format!("{}{id}", layer.prefix);
            let mut triangles = Vec::with_capacity(next - first);
            let mut touches = false;
            for points in xyz[first * 9..next * 9].chunks_exact(9) {
                let at = |i| position(&points[i..], center, layer.heights.scale);
                let triangle = [at(0)?, at(3)?, at(6)?];
                if !touches {
                    let [w, s, e, _] = self.area;
                    let ring = triangle.map(|[x, y, _]| if self.global { globe::beside([(w + e) * 0.5, s], [x, y]) } else { [x, y] });
                    touches =
                        vector::point_in_ring([w, s], &ring) || (0..3).any(|i| vector::span_inside(ring[i], ring[(i + 1) % 3], self.area).is_some());
                }
                triangles.push(triangle);
            }
            features.push((key, triangles, touches));
        }
        if next != vertex_count / 3 {
            return Err(invalid("faceRange"));
        }
        let columns = list(&layer.info, "attributeStorageInfo")?;
        reading.values += feature_count * columns.len();
        if reading.values > MAX_VALUES {
            return Err(reading.limit(format!("{MAX_VALUES} {}", tr("veldwaarden", "attribute values"))));
        }
        let mut rows = vec![Map::new(); feature_count];
        for column in columns {
            let key = segment(&column["key"])?;
            let data = reading.bytes(&format!("{}/nodes/{attributes}/attributes/{key}/0", layer.url))?;
            values(column, &data, &mut rows)?;
        }
        for ((key, triangles, touches), attrs) in features.into_iter().zip(rows) {
            let object = self.objects.entry(key.clone()).or_default();
            if !object.triangles.is_empty() && object.attributes != attrs {
                return Err(format!("I3S · {key} · {}", tr("tegenstrijdige kenmerken in twee knopen", "conflicting attributes in two nodes")).into());
            }
            object.attributes = attrs;
            object.touches |= touches;
            object.triangles.extend(triangles);
        }
        Ok(())
    }
}

fn legacy_geometry(info: &Json, data: &[u8]) -> Result<Geometry> {
    let mut schema = info["store"]["defaultGeometrySchema"].clone();
    if list(&schema, "header")?.iter().any(|v| v["type"] != "UInt32") {
        return Err(invalid("defaultGeometrySchema.header"));
    }
    if schema["topology"] != "PerAttributeArray" {
        return Err(invalid("topology"));
    }
    for key in ["normal", "uv0", "color"] {
        if schema["vertexAttributes"][key].is_null() && !list(&schema, "ordering")?.iter().any(|k| k == key) {
            let attributes = schema["vertexAttributes"].as_object_mut().ok_or_else(|| invalid("vertexAttributes"))?;
            attributes.insert(key.to_owned(), json!({"valueType":"Float32","valuesPerElement":0}));
        }
    }
    let layout = serde_json::from_value(schema).map_err(|_| invalid("defaultGeometrySchema"))?;
    LegacyGeometryCodec.decode(data, &layout).map_err(|e| invalid(&format!("geometry · {e}")))
}

fn paged_geometry(info: &Json, mesh: &Json, reading: &mut Reading, url: &str) -> Result<Geometry> {
    let def = &info["geometryDefinitions"][number(mesh, "definition")?];
    let (index, layout) = raw(def)?;
    let resource = number(mesh, "resource")?;
    let data = reading.bytes(&format!("{url}/nodes/{resource}/geometries/{index}"))?;
    let counts = GeometryCounts { vertex_count: number(mesh, "vertexCount")?, feature_count: number(mesh, "featureCount")? };
    let buffer = serde_json::from_value(layout.clone()).map_err(|_| invalid("geometryBuffers"))?;
    UncompressedGeometryCodec.decode(&data, &GeometryDescriptor { buffer, counts }).map_err(|e| invalid(&format!("geometry · {e}")))
}

fn array<const N: usize>(value: &Json, name: &str) -> Result<[f64; N]> {
    let a = list(value, name)?;
    if a.len() != N {
        return Err(invalid(name));
    }
    let mut result = [0.0; N];
    for (out, v) in result.iter_mut().zip(a) {
        *out = v.as_f64().ok_or_else(|| invalid(name))?;
    }
    Ok(result)
}

fn axes(obb: &Json) -> Result<[Point; 3]> {
    let [x, y, z, w] = array(obb, "quaternion")?;
    let norm = x * x + y * y + z * z + w * w;
    if (norm - 1.0).abs() > 0.001 {
        return Err(invalid("quaternion"));
    }
    let f = 2.0 / norm;
    let mut axes = [
        [1.0 - f * (y * y + z * z), f * (x * y + w * z), f * (x * z - w * y)],
        [f * (x * y - w * z), 1.0 - f * (x * x + z * z), f * (y * z + w * x)],
        [f * (x * z + w * y), f * (y * z - w * x), 1.0 - f * (x * x + y * y)],
    ];
    for (axis, half) in axes.iter_mut().zip(array::<3>(obb, "halfSize")?) {
        if half < 0.0 {
            return Err(invalid("halfSize"));
        }
        *axis = axis.map(|v| v * half);
    }
    Ok(axes)
}

fn intersects([west, south, east, north]: [f64; 4], axes: [Point; 3]) -> bool {
    let dx = (east + west) * 0.5;
    let dy = (north + south) * 0.5;
    let separates = |[a, b]: [f64; 2]| {
        let span: f64 = axes.iter().map(|[x, y, _]| (a * x + b * y).abs()).sum();
        (a * dx + b * dy).abs() > span + (a.abs() * (east - west) + b.abs() * (north - south)) * 0.5
    };
    !separates([1.0, 0.0]) && !separates([0.0, 1.0]) && !axes.iter().any(|[x, y, _]| separates([-y, *x]))
}

impl Selection {
    fn center(&self, node: &Json) -> Result<Option<Point>> {
        let obb = &node["obb"];
        let (center, radius, mut box_axes) = if obb.is_object() {
            let axes = axes(obb)?;
            let radius = axes.iter().flatten().map(|v| v * v).sum::<f64>().sqrt();
            (array(obb, "center")?, radius, Some(axes))
        } else {
            let [x, y, z, r] = array(node, "mbs")?;
            if r < 0.0 {
                return Err(invalid("mbs"));
            }
            ([x, y, z], r, None)
        };
        let [x, y, z] = center;
        let [w, s, e, n] = self.area;
        let mut area = [w - x, s - y, e - x, n - y];
        if self.global {
            let [lon, _] = globe::beside([(w + e) * 0.5, y], [x, y]);
            let (sin_lon, cos_lon) = x.to_radians().sin_cos();
            let (sin_lat, cos_lat) = y.to_radians().sin_cos();
            let [mx, my] = crs::step_in_metres("EPSG:4326", [x, y], false);
            let local_radius = 6_335_000.0 * cos_lat.abs();
            let margin = if radius >= local_radius * 0.5 { 40_100_000.0 } else { 2.0 * radius * (radius + z.abs()) / local_radius + 0.01 };
            area = [(w - lon) * mx - margin, (s - y) * my - margin, (e - lon) * mx + margin, (n - y) * my + margin];
            if let Some(axes) = &mut box_axes {
                for axis in axes {
                    let [a, b, c] = *axis;
                    *axis = [b * cos_lon - a * sin_lon, c * cos_lat - (a * cos_lon + b * sin_lon) * sin_lat, 0.0];
                }
            }
        }
        let touches = match box_axes {
            Some(axes) => intersects(area, axes),
            None => area[0].max(-area[2]).max(0.0).hypot(area[1].max(-area[3]).max(0.0)) <= radius,
        };
        Ok(touches.then_some(center))
    }

    fn legacy(&mut self, layer: &Layer, reading: &mut Reading) -> Result<()> {
        let mut pending = vec![String::from("root")];
        let mut seen = HashSet::new();
        while let Some(id) = pending.pop() {
            if !seen.insert(id.clone()) {
                return Err(invalid("children"));
            }
            reading.node()?;
            let url = format!("{}/nodes/{id}", layer.url);
            let node = reading.json(&url)?;
            let Some(center) = self.center(&node)? else { continue };
            let children = list(&node, "children")?;
            if !children.is_empty() {
                for child in children {
                    if (child["mbs"].is_null() && child["obb"].is_null()) || self.center(child)?.is_some() {
                        pending.push(segment(&child["id"])?);
                    }
                }
                continue;
            }
            if !node["transform"].is_null() && array::<16>(&node, "transform")? != [1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1.] {
                return Err(invalid("transform"));
            }
            let resources = list(&node, "geometryData")?;
            if resources.is_empty() {
                return Err(invalid("geometryData"));
            }
            for resource in resources {
                let name = resource["href"]
                    .as_str()
                    .and_then(|s| s.trim_start_matches("./").strip_prefix("geometries/"))
                    .and_then(|s| s.parse::<u32>().ok())
                    .ok_or_else(|| invalid("geometryData.href"))?;
                let data = reading.bytes(&format!("{url}/geometries/{name}"))?;
                let geometry = legacy_geometry(&layer.info, &data)?;
                self.mesh(layer, reading, center, &id, geometry)?;
            }
        }
        Ok(())
    }

    fn paged(&mut self, layer: &Layer, reading: &mut Reading) -> Result<()> {
        let pages = &layer.info["nodePages"];
        let size = number(pages, "nodesPerPage")?;
        if size == 0 {
            return Err(invalid("nodesPerPage"));
        }
        let root = if pages["rootIndex"].is_null() { 0 } else { number(pages, "rootIndex")? };
        let mut pending = vec![root];
        let mut loaded = HashMap::new();
        let mut seen = HashSet::new();
        while let Some(index) = pending.pop() {
            if !seen.insert(index) {
                return Err(invalid("children"));
            }
            reading.node()?;
            let page = index / size;
            if let std::collections::hash_map::Entry::Vacant(slot) = loaded.entry(page) {
                slot.insert(reading.json(&format!("{}/nodepages/{page}", layer.url))?);
            }
            let node = &loaded[&page]["nodes"][index % size];
            if number(node, "index")? != index {
                return Err(invalid("nodepages · index"));
            }
            let Some(center) = self.center(node)? else { continue };
            let children = list(node, "children")?;
            if !children.is_empty() {
                for child in children {
                    pending.push(child.as_u64().and_then(|v| usize::try_from(v).ok()).ok_or_else(|| invalid("children"))?);
                }
                continue;
            }
            let mesh = &node["mesh"];
            let geometry = paged_geometry(&layer.info, &mesh["geometry"], reading, &layer.url)?;
            let attributes = mesh["attribute"].get("resource").unwrap_or(&mesh["geometry"]["resource"]);
            self.mesh(layer, reading, center, &segment(attributes)?, geometry)?;
        }
        Ok(())
    }
}

impl Scene<'_> {
    fn common_datum(&self) -> Option<&str> {
        let datum = self.layers.first()?.heights.datum.as_deref()?;
        (crs::is_vertical(datum) && self.layers.iter().all(|layer| layer.heights.datum.as_deref() == Some(datum))).then_some(datum)
    }

    fn read(&mut self, area: [f64; 4], room: u64) -> Result<Part> {
        let mut selection = Selection { area, global: crs::is_geographic(self.crs()), objects: BTreeMap::new() };
        for layer in &self.layers {
            self.reading.server.tell(layer.heights.model.clone());
            if layer.info["nodePages"].is_object() {
                selection.paged(layer, &mut self.reading)?;
            } else {
                selection.legacy(layer, &mut self.reading)?;
            }
        }
        let mut objects = Vec::new();
        let mut matched = 0;
        for (id, object) in selection.objects {
            if self.reading.server.cancelled() {
                return Err(Fault::Cancelled);
            }
            if !object.touches {
                continue;
            }
            matched += 1;
            if matched <= room {
                objects.push(object.whole(id)?);
            }
        }
        let mut features = city::features(Wholes { objects, unread: 0 }, city::Axes { crs: Some(self.crs()), north_first: false });
        if let Some(datum) = self.common_datum() {
            for f in &mut features {
                for level in [city::LOWEST, city::HIGHEST] {
                    f["properties"][format!("{level}_datum")] = Json::from(datum);
                }
            }
        }
        self.reading.server.tell(format!("{} · {matched} {}", self.reading.count(), tr("objecten", "objects")));
        Ok(Part { features, matched: Some(matched), end: if matched > room { End::Capped } else { End::All } })
    }
}

impl Session for Scene<'_> {
    fn crs(&self) -> &str {
        &self.offered.crs[0]
    }
    fn stored(&self) -> Option<&str> {
        self.offered.storage.as_deref()
    }
    fn north_first(&self) -> bool {
        false
    }
    fn divisible(&self) -> bool {
        false
    }
    fn empty_is_an_omission(&self) -> bool {
        false
    }

    fn fetch(&mut self, bbox: [f64; 4], room: u64) -> Part {
        self.read(bbox, room).unwrap_or_else(|fault| Part { end: fault.into(), ..Default::default() })
    }

    fn notes(&self) -> Vec<fetch::Note> {
        self.layers
            .iter()
            .filter_map(|layer| {
                let file = layer.heights.datum.as_ref()?;
                let form = self
                    .reading
                    .server
                    .height_systems()
                    .into_iter()
                    .find(|code| crs::known_frame(code).zip(crs::known_frame(file)).is_some_and(|(a, b)| a != b))?;
                Some(fetch::Note::HeightsDisagree { form, file: file.clone() })
            })
            .collect()
    }
}
