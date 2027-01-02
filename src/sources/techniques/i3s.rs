use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::Read;
use std::sync::atomic::{AtomicU64, Ordering};

use flate2::read::MultiGzDecoder;
use i_overlay::core::fill_rule::FillRule;
use i_overlay::float::simplify::SimplifyShape;
use serde_json::{Map, Value as Json};

use crate::gis::citygml::{Part as Surface, Whole, Wholes};
use crate::gis::{arcgis, crs, globe, units, vector};
use crate::lang::tr;
use crate::sources::city;
use crate::sources::fetch::{self, Answer, Area, End, Fault, Field, Offered, Part, Server, Session, Technique};

pub struct Reader;

const MAX_NODES: usize = 2048;
const MAX_REFERENCES: usize = 65_536;
const MAX_BYTES: u64 = 128 << 20;
const MAX_FACES: usize = 400_000;
const MAX_REQUESTS: usize = 4096;
const MAX_VALUES: usize = 2_000_000;

type Result<T> = std::result::Result<T, Fault>;
type Point = [f64; 3];
type Triangle = [Point; 3];

fn invalid(part: &str) -> Fault {
    let message = match part {
        "spatialReference" => tr(
            "Het coördinatenstelsel ontbreekt of de laag gebruikt verschillende stelsels. Kies een laag met één bekend stelsel.",
            "The coordinate system is missing or inconsistent. Choose a layer with one known coordinate system.",
        ),
        "heightUnit" => tr(
            "De hoogte-eenheid of de hoogtecorrectie is onduidelijk. Vraag de leverancier welke eenheid de laag gebruikt.",
            "The height unit or offset is unclear. Ask the provider to check the height settings.",
        ),
        "geometry" | "topology" | "geometryBuffers" | "geometryDefinitions" | "defaultGeometrySchema" | "transform" | "geometryData.href" => tr(
            "De 3D-vormen zijn onvolledig of niet leesbaar. Vraag de leverancier om een laag met afzonderlijke objecten en ongecomprimeerde geometrie.",
            "The geometry is incomplete or unreadable. Ask the provider for a layer with individual objects and uncompressed geometry.",
        ),
        "layers" | "layer id" | "layerType" | "sublayers" => tr(
            "Geen leesbare objectlaag gevonden. Kies een 3D-objectlaag of een gebouwlaag.",
            "No readable object layer was found. Choose a 3D object or building layer.",
        ),
        "gzip" | "JSON" => tr(
            "De server stuurde onleesbare gegevens. Probeer het later opnieuw of meld dit bij de leverancier.",
            "The server returned unreadable data. Try again later or contact the provider.",
        ),
        _ => tr(
            "De indeling van de scènelaag is onvolledig of onleesbaar. Kies een andere laag of vraag de leverancier de laag opnieuw te publiceren.",
            "The scene layer layout is incomplete or unreadable. Choose another layer or ask the provider to republish this one.",
        ),
    };
    message.into()
}

#[derive(Default)]
struct Omissions(BTreeMap<String, usize>);

impl Omissions {
    fn add(&mut self, reason: impl Into<String>, count: usize) {
        if count > 0 {
            *self.0.entry(reason.into()).or_default() += count;
        }
    }

    fn message(&self) -> Option<String> {
        if self.0.is_empty() {
            return None;
        }
        let details = self.0.iter().map(|(what, count)| format!("{what} ({count})")).collect::<Vec<_>>().join(" · ");
        Some(format!("{details}. {}", tr("Controleer de bron of kies een andere scènelaag.", "Check the source or choose another scene layer.")))
    }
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
            tr("dit type scènelaag kan niet worden gelezen. Kies 3DObject of Building.", "this scene layer type cannot be read. Choose 3DObject or Building.")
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
            "De 3D-vormen zijn alleen in een niet-ondersteund compressieformaat beschikbaar. Vraag de leverancier om ongecomprimeerde geometrie.",
            "The 3D shapes are available only in an unsupported compressed format. Ask the provider for uncompressed geometry.",
        )
        .into());
    }
    Err(invalid("geometryBuffers"))
}

struct Reading<'a> {
    server: &'a Server<'a>,
    left: AtomicU64,
    requests_left: usize,
    omissions: Omissions,
    nowhere: super::file::Nowhere,
    nodes: usize,
    faces: usize,
    values: usize,
}

impl<'a> Reading<'a> {
    fn new(server: &'a Server<'a>) -> Self {
        Self {
            server,
            left: AtomicU64::new(MAX_BYTES),
            requests_left: MAX_REQUESTS,
            omissions: Omissions::default(),
            nowhere: super::file::Nowhere::default(),
            nodes: 0,
            faces: 0,
            values: 0,
        }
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
        format!("{} · {} {reached}. {}", self.count(), tr("Grens bereikt", "Limit reached"), tr("Kies een kleiner gebied.", "Choose a smaller area.")).into()
    }

    fn bytes(&mut self, url: &str) -> Result<Vec<u8>> {
        self.payload(url)?.ok_or_else(|| invalid("gzip"))
    }

    fn payload(&mut self, url: &str) -> Result<Option<Vec<u8>>> {
        if self.requests_left == 0 {
            return Err(self.limit(format!("{MAX_REQUESTS} {}", tr("aanvragen", "requests"))));
        }
        if self.left.load(Ordering::Relaxed) == 0 {
            return Err(self.limit(fetch::megabytes(MAX_BYTES)));
        }
        let got = self.server.get_within(url, &self.left, &mut self.requests_left).map_err(|e| {
            if self.left.load(Ordering::Relaxed) == 0 {
                self.limit(fetch::megabytes(MAX_BYTES))
            } else {
                e
            }
        })?;
        let body = self.server.data(got)?.body;
        if !body.starts_with(&[31, 139]) {
            return Ok(Some(body));
        }
        let room = self.left.load(Ordering::Relaxed) + body.len() as u64;
        let mut data = Vec::new();
        let decoded = MultiGzDecoder::new(&body[..]).take(room + 1).read_to_end(&mut data);
        if data.len() as u64 > room {
            return Err(self.limit(fetch::megabytes(MAX_BYTES)));
        }
        self.left.store(room - data.len().max(body.len()) as u64, Ordering::Relaxed);
        Ok(decoded.ok().map(|_| data))
    }

    fn json(&mut self, url: &str) -> Result<Json> {
        let doc: Json = serde_json::from_slice(&self.bytes(url)?).map_err(|_| invalid("JSON"))?;
        if let Some(error) = doc.get("error") {
            let why = format!("I3S · {} · {}", error["code"], error["message"].as_str().unwrap_or_default());
            return Err(if matches!(error["code"].as_u64(), Some(401 | 403 | 498 | 499)) { Fault::Locked(why) } else { Fault::Refused(why) });
        }
        Ok(doc)
    }

    fn empty_leaf(&mut self) {
        self.omissions.add(tr("Delen van de laag zonder 3D-vormen overgeslagen", "Layer sections without 3D shapes skipped"), 1);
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
    offset: f64,
    model: String,
    datum: Option<String>,
    conflicting: bool,
}

impl Heights {
    fn of(layer: &Json, crs: &str) -> Result<Self> {
        let sr = &layer["spatialReference"];
        let info = &layer["heightModelInfo"];
        let vertical = info["vertCRS"].as_str().unwrap_or_default();
        let declared =
            sr["latestVcsWkid"].as_u64().or_else(|| sr["vcsWkid"].as_u64()).map(|n| format!("EPSG:{n}")).or_else(|| crs::vertical_part(crs).map(str::to_owned));
        let named = crs::explicit_code(vertical).or_else(|| crs::code_for_name(vertical).filter(|code| crs::is_vertical(code)));
        let model = info["heightModel"].as_str().filter(|s| !s.is_empty()).unwrap_or(tr("onbekend", "unknown"));
        let conflicting =
            declared.as_ref().zip(named.as_ref()).is_some_and(|(a, b)| a != b && !crs::known_frame(a).zip(crs::known_frame(b)).is_some_and(|(x, y)| x == y))
                || declared.as_ref().or(named.as_ref()).is_some_and(|code| match model {
                    "ellipsoidal" => crs::is_vertical(code),
                    "gravity_related_height" | "orthometric" => crs::is_above_the_ellipsoid(code),
                    _ => false,
                });
        let datum = declared.or(named);
        let elevation = &layer["elevationInfo"];
        if elevation["mode"].as_str().is_some_and(|mode| mode != "absoluteHeight") || !elevation["featureExpressionInfo"].is_null() {
            return Err(tr(
                "Deze laag berekent hoogten ten opzichte van de omgeving. Kies een scènelaag met absolute hoogten.",
                "This layer calculates heights relative to its surroundings. Choose a scene layer with absolute heights.",
            )
            .into());
        }
        let offset = match elevation.get("offset") {
            None | Some(Json::Null) => 0.0,
            Some(value) => value.as_f64().ok_or_else(|| invalid("heightUnit"))?,
        };
        let unit = |name| units::length_in_metres(name).ok_or_else(|| invalid("heightUnit"));
        let offset = if offset == 0.0 { 0.0 } else { offset * unit(elevation["unit"].as_str().unwrap_or("meter"))? };
        let scale = match info["heightUnit"].as_str() {
            Some(name) => unit(name)?,
            None => datum
                .as_deref()
                .and_then(crs::stated_height_unit)
                .or_else(|| if crs::is_geographic(crs) { Some(1.0) } else { crs::metres_per_unit(crs) })
                .ok_or_else(|| invalid("heightUnit"))?,
        };
        let datum = datum.filter(|_| !conflicting);
        let model = [tr("Hoogtemodel", "Height model"), model, vertical, datum.as_deref().unwrap_or_default()]
            .into_iter()
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(" · ");
        Ok(Self { scale, offset, model, datum, conflicting })
    }
}

fn same_system(a: &str, b: &str) -> bool {
    let (a, b) = (crs::without_height(a), crs::without_height(b));
    if crs::is_web_mercator(&a) && crs::is_web_mercator(&b) || crs::same_plane(&a, &b, std::iter::empty()) {
        return true;
    }
    let alias = |code: &str| crs::known(code).and_then(|system| crs::code_for_name(&system.name));
    crs::known_frame(&a).zip(crs::known_frame(&b)).is_some_and(|(x, y)| x == y)
        && crs::metres_per_unit(&a) == crs::metres_per_unit(&b)
        && (alias(&a).as_ref() == Some(&b) || alias(&b).as_ref() == Some(&a))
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
        if !same_system(&other?, &code) {
            return Err(invalid("spatialReference"));
        }
    }
    Ok(code)
}

struct Layer {
    url: String,
    info: Json,
    prefix: String,
    heights: Heights,
    oid: Option<String>,
}

fn inherit_component(info: &mut Json, parent: &Json, parent_crs: &str) -> Result<String> {
    for key in ["spatialReference", "heightModelInfo", "elevationInfo"] {
        if info[key].is_null() {
            info[key] = parent[key].clone();
        }
    }
    let crs = system(info)?;
    if !same_system(&crs, parent_crs) {
        return Err(invalid("spatialReference"));
    }
    if crs::vertical_part(&crs).is_none() && crs::vertical_part(parent_crs).is_some() {
        return Ok(parent_crs.to_owned());
    }
    Ok(crs)
}

fn skip_sublayer(layer: &Json, omissions: &mut Omissions) {
    let name = layer["name"].as_str().unwrap_or_default();
    omissions.add(
        format!(
            "{} «{name}» ({})",
            tr("Onderliggende laag zonder gebouwen overgeslagen", "Sublayer without buildings skipped"),
            layer["layerType"].as_str().unwrap_or_default()
        ),
        1,
    );
}

fn components<'a>(layer: &'a Json, parts: &mut Vec<&'a Json>, omissions: &mut Omissions) -> Result<()> {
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
            components(child, parts, omissions)?;
        } else {
            if supported(child).is_err() && !child["layerType"].is_null() {
                skip_sublayer(child, omissions);
            } else {
                parts.push(child);
            }
        }
    }
    Ok(())
}

struct Scene<'a> {
    reading: Reading<'a>,
    offered: Offered,
    layers: Vec<Layer>,
    counts: Vec<fetch::FilterCount>,
    rejected: HashSet<String>,
}

impl<'a> Scene<'a> {
    fn open(server: &'a Server<'a>) -> Result<Self> {
        server.objects_only()?;
        let mut reading = Reading::new(server);
        let id = &server.layer.name;
        let base = server.form.url.trim_end_matches('/');
        let key = layer_key(id).ok_or_else(|| invalid("layer id"))?;
        let url = format!("{base}/layers/{key}");
        let mut main = reading.json(&format!("{url}?f=json"))?;
        supported(&main)?;
        let crs = if let Some((id, _)) = key.split_once("/sublayers/") {
            let parent = reading.json(&format!("{base}/layers/{id}?f=json"))?;
            inherit_component(&mut main, &parent, &system(&parent)?)?
        } else {
            system(&main)?
        };
        if server.form.crs.as_ref().is_some_and(|s| !same_system(s, &crs)) {
            return Err(invalid("spatialReference"));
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
            components(&main, &mut parts, &mut reading.omissions)?;
            for part in parts {
                let sub = number(part, "id")?;
                let url = format!("{url}/sublayers/{sub}");
                let mut info = reading.json(&format!("{url}?f=json"))?;
                if supported(&info).is_err() {
                    skip_sublayer(&info, &mut reading.omissions);
                    continue;
                }
                let component_crs = inherit_component(&mut info, &main, &crs)?;
                layers.push(Layer { oid: None, url, prefix: format!("{sub}/"), heights: Heights::of(&info, &component_crs)?, info });
            }
        } else {
            layers.push(Layer { oid: None, url, prefix: String::new(), heights: Heights::of(&main, &crs)?, info: main });
        }
        let mut fields = BTreeMap::new();
        if layers.is_empty() {
            return Err(invalid("sublayers"));
        }
        let single = layers.len() == 1;
        for layer in &mut layers {
            if layer.heights.conflicting {
                reading.omissions.add(
                    tr(
                        "Tegenstrijdige hoogtegegevens, hoogtestelsel onbekend voor deze lagen",
                        "Conflicting height information, vertical datum unknown for these layers",
                    ),
                    1,
                );
            }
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
                if field["type"] == "esriFieldTypeOID"
                    || column["objectIds"].is_object()
                    || matches!(column["attributeValues"]["valueType"].as_str(), Some("Oid32" | "Oid64"))
                {
                    layer.oid = Some(name.into());
                    if single {
                        offered.identifier = Some(name.into());
                    }
                }
                fields.entry(name.to_owned()).or_insert_with(|| Field {
                    name: name.into(),
                    number: column["attributeValues"]["valueType"] != "String",
                    alias: field["alias"].as_str().filter(|a| *a != name).map(str::to_owned),
                    ..Default::default()
                });
            }
        }
        if let Some(message) = reading.omissions.message() {
            offered.description.push_str(&format!("\n{message}"));
        }
        offered.fields = fields.into_values().collect();
        for name in [city::LOWEST, city::HIGHEST] {
            offered.fields.push(Field { name: name.into(), number: true, description: Some("[m]".into()), ..Default::default() });
        }
        let counts = server.filters().iter().map(|_| fetch::FilterCount::default()).collect();
        Ok(Self { reading, offered, layers, counts, rejected: HashSet::new() })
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
    bounds: Option<Bounds>,
    conflicting: bool,
}

impl Object {
    fn search_bounds(&self, margin: f64) -> Option<Bounds> {
        self.bounds.map(|[a, b, c, d]| [a - margin, b - margin, c + margin, d + margin])
    }

    fn whole(self, id: String) -> Whole {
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
        if plan.is_empty() {
            return whole;
        }
        whole.footprint = plan
            .simplify_shape(FillRule::NonZero)
            .into_iter()
            .map(|shape| shape.into_iter().map(|ring| ring.into_iter().map(|[x, y]| [x, y, low]).collect()).collect())
            .collect();
        whole
    }
}

struct Geometry<'a> {
    positions: &'a [u8],
    ids: &'a [u8],
    ranges: &'a [u8],
    features: usize,
}

fn geometry<'a>(layout: &Json, mesh: Option<&Json>, mut data: &'a [u8]) -> Result<Geometry<'a>> {
    let (mut vertices, mut features) = (0, 0);
    let mut blocks = Vec::new();
    if let Some(mesh) = mesh {
        vertices = number(mesh, "vertexCount")?;
        features = number(mesh, "featureCount")?;
        if !layout["offset"].is_null() {
            data = data.get(number(layout, "offset")?..).ok_or_else(|| invalid("geometry"))?;
        }
        for name in ["position", "normal", "uv0", "uv1", "color", "uvRegion", "featureId", "faceRange"] {
            if let Some(block) = layout.get(name).filter(|b| !b.is_null()) {
                blocks.push((name, block, matches!(name, "featureId" | "faceRange")));
            }
        }
    } else {
        if layout["topology"] != "PerAttributeArray" {
            return Err(invalid("topology"));
        }
        for field in list(layout, "header")? {
            if field["type"] != "UInt32" {
                return Err(invalid("geometry"));
            }
            let n = u32::from_le_bytes(take(&mut data)?) as usize;
            match field["property"].as_str() {
                Some("vertexCount") => vertices = n,
                Some("featureCount") => features = n,
                _ => {}
            }
        }
        for (order, attributes, per_feature) in [("ordering", "vertexAttributes", false), ("featureAttributeOrder", "featureAttributes", true)] {
            for name in list(layout, order)? {
                let name = name.as_str().ok_or_else(|| invalid("geometry"))?;
                blocks.push((name, &layout[attributes][name], per_feature));
            }
        }
    }
    if vertices == 0 || !vertices.is_multiple_of(3) || features == 0 || features > vertices / 3 {
        return Err(invalid("geometry"));
    }
    let mut result = Geometry { positions: &[], ids: &[], ranges: &[], features };
    let (kind, components) = if mesh.is_some() { ("type", "component") } else { ("valueType", "valuesPerElement") };
    for (name, block, per_feature) in blocks {
        let count = if per_feature { features } else { vertices };
        let n = number(block, components)?;
        let value = block[kind].as_str().unwrap_or_default();
        let size = match value {
            "UInt8" | "Int8" => 1,
            "UInt16" | "Int16" => 2,
            "UInt32" | "Int32" | "Float32" => 4,
            "UInt64" | "Int64" | "Float64" => 8,
            _ => return Err(invalid("geometry")),
        };
        let bytes = count.checked_mul(n).and_then(|v| v.checked_mul(size)).ok_or_else(|| invalid("geometry"))?;
        let block = data.split_off(..bytes).ok_or_else(|| invalid("geometry"))?;
        match (name, per_feature, n, value) {
            ("position", false, 3, "Float32") => result.positions = block,
            ("id" | "featureId", true, 1, "UInt16" | "UInt32" | "UInt64") => result.ids = block,
            ("faceRange", true, 2, "UInt32") => result.ranges = block,
            ("normal" | "uv0" | "uv1" | "color" | "uvRegion" | "region", false, _, _) => {}
            _ => return Err(invalid("geometry")),
        }
    }
    if !data.is_empty() || result.positions.is_empty() || result.ids.is_empty() || result.ranges.is_empty() {
        return Err(invalid("geometry"));
    }
    Ok(result)
}

struct Fragment {
    row: usize,
    id: u64,
    triangles: Vec<Triangle>,
    touches: bool,
}

struct Mesh {
    node: String,
    bounds: Json,
    attributes: String,
    rows: usize,
    fragments: Vec<Fragment>,
}

type Bounds = [f64; 4];

#[derive(Default)]
struct Selection {
    area: Bounds,
    global: bool,
    margin: f64,
    objects: BTreeMap<String, Object>,
    wanted: HashSet<u64>,
    meshes: Vec<Mesh>,
    incomplete: BTreeMap<String, Option<u64>>,
    uncertain: Vec<(Json, usize)>,
}

impl Selection {
    fn mesh(&mut self, layer: &Layer, reading: &mut Reading, center: Point, (node, bounds): (&str, &Json), attributes: String, geometry: Geometry) -> Result<()> {
        let faces = geometry.positions.len() / 36;
        reading.faces += faces;
        if reading.faces > MAX_FACES {
            return Err(reading.limit(format!("{MAX_FACES} {}", tr("driehoeken", "triangles"))));
        }
        let mut spans = Vec::new();
        let mut ranges = geometry.ranges;
        let mut ids = geometry.ids;
        let mut fragments = Vec::new();
        let invalid_row = |row, id| Fragment { row, id, triangles: Vec::new(), touches: false };
        for row in 0..geometry.features {
            let id = match geometry.ids.len() / geometry.features {
                2 => u64::from(u16::from_le_bytes(take(&mut ids)?)),
                4 => u64::from(u32::from_le_bytes(take(&mut ids)?)),
                _ => u64::from_le_bytes(take(&mut ids)?),
            };
            let first = u32::from_le_bytes(take(&mut ranges)?) as usize;
            let last = u32::from_le_bytes(take(&mut ranges)?) as usize;
            if first > last || last >= faces {
                fragments.push(invalid_row(row, id));
                continue;
            }
            spans.push((first, last + 1, row, id));
        }
        spans.sort_unstable();
        let mut end = 0;
        let mut unused = 0;
        for (i, &(first, stop, row, id)) in spans.iter().enumerate() {
            unused += first.saturating_sub(end);
            let overlap = first < end || spans.get(i + 1).is_some_and(|next| next.0 < stop);
            end = end.max(stop);
            if overlap {
                fragments.push(invalid_row(row, id));
                continue;
            }
            let mut triangles = Vec::with_capacity(stop - first);
            let mut touches = false;
            let mut bytes = &geometry.positions[first * 36..stop * 36];
            while !bytes.is_empty() {
                let mut point = || {
                    let mut delta = || take(&mut bytes).map(f32::from_le_bytes).map(f64::from);
                    Ok::<Point, Fault>([center[0] + delta()?, center[1] + delta()?, (center[2] + delta()?) * layer.heights.scale + layer.heights.offset])
                };
                let triangle = [point()?, point()?, point()?];
                if !triangle.iter().flatten().all(|v| v.is_finite()) {
                    triangles.clear();
                    break;
                }
                if !touches {
                    let [w, s, e, _] = self.area;
                    let ring = triangle.map(|[x, y, _]| if self.global { globe::beside([(w + e) * 0.5, s], [x, y]) } else { [x, y] });
                    touches = vector::point_in_ring([w, s], &ring) || (0..3).any(|i| vector::span_inside(ring[i], ring[(i + 1) % 3], self.area).is_some());
                }
                triangles.push(triangle);
            }
            if triangles.is_empty() {
                fragments.push(invalid_row(row, id));
                continue;
            }
            if touches && layer.oid.is_some() {
                self.wanted.insert(id);
            }
            if touches || layer.oid.is_some() {
                fragments.push(Fragment { row, id, triangles, touches });
            }
        }
        let bad = fragments.iter().filter(|f| f.triangles.is_empty()).count();
        reading.omissions.add(tr("Delen met ongeldige of overlappende vlakken overgeslagen", "Parts with invalid or overlapping faces skipped"), bad);
        reading.omissions.add(tr("Driehoeken zonder object overgeslagen", "Triangles without an object skipped"), unused + faces - end);
        if bad == 0 && unused + faces - end > 0 && geometry.features == 1 {
            for f in &mut fragments {
                f.triangles.clear();
            }
        }
        if !fragments.is_empty() {
            let bounds = serde_json::json!({"mbs": bounds["mbs"], "obb": bounds["obb"]});
            self.meshes.push(Mesh { node: node.into(), bounds, attributes, rows: geometry.features, fragments });
        }
        Ok(())
    }

    fn collect(&mut self, layer: &Layer, reading: &mut Reading) -> Result<Vec<Bounds>> {
        let oid = layer.oid.as_deref();
        let columns = list(&layer.info, "attributeStorageInfo")?;
        let mut changed = HashSet::new();
        for mesh in self.meshes.drain(..) {
            if !mesh.fragments.iter().any(|f| f.triangles.is_empty() || f.touches || self.wanted.contains(&f.id)) {
                continue;
            }
            let mut rows = vec![Map::new(); mesh.rows];
            let server = reading.server;
            let mut column = |field: &Json, rows: &mut [Map<String, Json>]| -> Result<()> {
                let name = field["name"].as_str().ok_or_else(|| invalid("name"))?;
                reading.values += rows.len();
                if reading.values > MAX_VALUES {
                    return Err(reading.limit(format!("{MAX_VALUES} {}", tr("veldwaarden", "attribute values"))));
                }
                if let Ok(key) = segment(&field["key"]) {
                    let url = format!("{}/nodes/{}/attributes/{key}/0", layer.url, mesh.attributes);
                    match reading.payload(&url) {
                        Ok(Some(bytes)) if values(field, &bytes, rows).is_ok() => return Ok(()),
                        Ok(_) | Err(Fault::Answered { status: 404 | 410, .. }) => {}
                        Err(error) => return Err(error),
                    }
                }
                for row in rows {
                    row.insert(name.to_owned(), Json::Null);
                }
                reading.omissions.add(
                    format!(
                        "{} «{name}»",
                        tr("Ontbrekende of onleesbare kolombestanden, waarden leeg gelaten voor", "Missing or unreadable column files, values left blank for")
                    ),
                    1,
                );
                Ok(())
            };
            if let Some(name) = oid {
                if let Some(field) = columns.iter().find(|f| f["name"] == name) {
                    column(field, &mut rows)?;
                }
            }
            let identifier = |row: &Map<String, Json>| oid.and_then(|name| row.get(name)).and_then(Json::as_u64);
            if oid.is_some() && rows.iter().any(|row| identifier(row).is_none()) {
                self.uncertain.push((mesh.bounds, mesh.rows));
                continue;
            }
            let targets: Vec<_> = mesh
                .fragments
                .into_iter()
                .filter_map(|f| {
                    let object_id = identifier(&rows[f.row]);
                    let across = object_id == Some(f.id);
                    if f.triangles.is_empty() {
                        let key = match object_id {
                            Some(id) => format!("{}{id}", layer.prefix),
                            None => format!("{}{}/{}", layer.prefix, mesh.node, f.id),
                        };
                        self.incomplete.insert(key, object_id);
                        return None;
                    }
                    if !f.touches && !(across && self.wanted.contains(&f.id)) {
                        return None;
                    }
                    let key = if across { format!("{}{}", layer.prefix, f.id) } else { format!("{}{}/{}", layer.prefix, mesh.node, f.id) };
                    Some((key, across, f))
                })
                .collect();
            if targets.is_empty() {
                continue;
            }
            for field in columns {
                let name = field["name"].as_str().ok_or_else(|| invalid("name"))?;
                if Some(name) != oid && server.reads_column(name) {
                    column(field, &mut rows)?;
                }
            }
            for (key, across, f) in targets {
                let object = self.objects.entry(key.clone()).or_insert_with(|| {
                    let mut object = Object::default();
                    if let Some(datum) = layer.heights.datum.as_deref().filter(|code| crs::is_vertical(code)) {
                        for level in [city::LOWEST, city::HIGHEST] {
                            object.attributes.insert(format!("{level}_datum"), Json::from(datum));
                        }
                    }
                    object
                });
                for (name, value) in std::mem::take(&mut rows[f.row]) {
                    let stored = object.attributes.entry(name).or_insert_with(|| value.clone());
                    if *stored != value {
                        *stored = Json::Null;
                        object.conflicting = true;
                    }
                }
                object.touches |= f.touches;
                if across {
                    for [x, y, _] in f.triangles.iter().flatten().copied() {
                        let [x, y] = if self.global { globe::beside([(self.area[0] + self.area[2]) * 0.5, self.area[1]], [x, y]) } else { [x, y] };
                        let bounds = object.bounds.get_or_insert([x, y, x, y]);
                        *bounds = super::file::around_both(*bounds, [x, y, x, y]);
                    }
                    changed.insert(key);
                }
                object.triangles.extend(f.triangles);
            }
        }
        let [w, s, e, n] = self.area;
        Ok(changed
            .into_iter()
            .map(|key| &self.objects[&key])
            .filter(|object| object.touches)
            .filter_map(|object| object.search_bounds(self.margin))
            .filter(|b| b[0] < w || b[1] < s || b[2] > e || b[3] > n)
            .collect())
    }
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
    fn center(&self, node: &Json, bbox: Bounds) -> Result<Option<Point>> {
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
        let [w, s, e, n] = bbox;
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

    fn in_reach(&self, node: &Json, search: &[Bounds]) -> Result<Option<Point>> {
        for &area in search {
            if let Some(center) = self.center(node, area)? {
                return Ok(Some(center));
            }
        }
        Ok(None)
    }

    fn traverse(&mut self, layer: &Layer, reading: &mut Reading) -> Result<()> {
        let pages = &layer.info["nodePages"];
        let paged = pages.is_object();
        let size = if paged { number(pages, "nodesPerPage")? } else { 1 };
        if size == 0 {
            return Err(invalid("nodesPerPage"));
        }
        let root = if !paged {
            String::from("root")
        } else if pages["rootIndex"].is_null() {
            String::from("0")
        } else {
            number(pages, "rootIndex")?.to_string()
        };
        let mut pending = vec![(root.clone(), Json::Null, false)];
        let mut seen = HashSet::from([root]);
        let mut loaded = HashMap::new();
        let mut search = vec![self.area];
        self.wanted.clear();
        while !pending.is_empty() && !search.is_empty() {
            let mut deferred = Vec::new();
            while let Some((id, mut node, opened)) = pending.pop() {
                if reading.server.cancelled() {
                    return Err(Fault::Cancelled);
                }
                if !opened {
                    if !paged && (!node["mbs"].is_null() || !node["obb"].is_null()) && self.in_reach(&node, &search)?.is_none() {
                        if layer.oid.is_some() {
                            deferred.push((id, node, false));
                        }
                        continue;
                    }
                    reading.node()?;
                    if paged {
                        let index = id.parse::<usize>().map_err(|_| invalid("index"))?;
                        let page = index / size;
                        if let std::collections::hash_map::Entry::Vacant(slot) = loaded.entry(page) {
                            slot.insert(reading.json(&format!("{}/nodepages/{page}", layer.url))?);
                        }
                        node = loaded
                            .get_mut(&page)
                            .and_then(|p| p.get_mut("nodes"))
                            .and_then(|nodes| nodes.get_mut(index % size))
                            .ok_or_else(|| invalid("index"))?
                            .take();
                        if number(&node, "index")? != index {
                            return Err(invalid("index"));
                        }
                    } else {
                        node = reading.json(&format!("{}/nodes/{id}", layer.url))?;
                    }
                }
                let Some(center) = self.in_reach(&node, &search)? else {
                    if layer.oid.is_some() {
                        deferred.push((id, node, true));
                    }
                    continue;
                };
                if !list(&node, "children")?.is_empty() {
                    let Json::Array(children) = node["children"].take() else {
                        return Err(invalid("children"));
                    };
                    for child in children {
                        let key = if paged { child.as_u64().ok_or_else(|| invalid("index"))?.to_string() } else { segment(&child["id"])? };
                        if seen.len() >= MAX_REFERENCES {
                            return Err(reading.limit(format!("{MAX_REFERENCES} {}", tr("verwijzingen naar knopen", "node references"))));
                        }
                        if !seen.insert(key.clone()) {
                            return Err(invalid("children"));
                        }
                        pending.push((key, child, false));
                    }
                } else if paged {
                    let mesh = &node["mesh"];
                    let shape = &mesh["geometry"];
                    if shape.is_null() {
                        if !mesh["attribute"].is_null() {
                            self.uncertain.push((node, 1));
                        }
                        reading.empty_leaf();
                        continue;
                    }
                    let def = &layer.info["geometryDefinitions"][number(shape, "definition")?];
                    let (index, layout) = raw(def)?;
                    let resource = number(shape, "resource")?;
                    let data = reading.bytes(&format!("{}/nodes/{resource}/geometries/{index}", layer.url))?;
                    let attributes = mesh["attribute"].get("resource").unwrap_or(&shape["resource"]);
                    self.mesh(layer, reading, center, (&id, &node), segment(attributes)?, geometry(layout, Some(shape), &data)?)?;
                } else {
                    if !node["transform"].is_null() && array::<16>(&node, "transform")? != [1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1.] {
                        return Err(invalid("transform"));
                    }
                    let resources = list(&node, "geometryData")?;
                    if resources.is_empty() {
                        if node["attributeData"].as_array().is_some_and(|a| !a.is_empty()) {
                            self.uncertain.push((node.clone(), 1));
                        }
                        reading.empty_leaf();
                    }
                    for resource in resources {
                        let name = resource["href"]
                            .as_str()
                            .and_then(|s| s.trim_start_matches("./").strip_prefix("geometries/"))
                            .and_then(|s| s.parse::<u32>().ok())
                            .ok_or_else(|| invalid("geometryData.href"))?;
                        let data = reading.bytes(&format!("{}/nodes/{id}/geometries/{name}", layer.url))?;
                        self.mesh(layer, reading, center, (&id, &node), id.clone(), geometry(&layer.info["store"]["defaultGeometrySchema"], None, &data)?)?;
                    }
                }
            }
            search = self.collect(layer, reading)?;
            pending = deferred;
        }
        self.withhold_incomplete(layer, reading)
    }

    fn withhold_incomplete(&mut self, layer: &Layer, reading: &mut Reading) -> Result<()> {
        if !self.uncertain.is_empty() {
            let unknown = self.uncertain.iter().map(|(_, rows)| rows).sum();
            reading.omissions.add(
                tr("Delen zonder herkenbaar object, aangrenzende gebouwen kunnen ontbreken", "Parts without an identifiable object, adjacent buildings may be withheld"),
                unknown,
            );
            for (key, object) in self.objects.range(layer.prefix.clone()..).take_while(|(key, _)| key.starts_with(&layer.prefix)) {
                let Some(bounds) = object.search_bounds(self.margin) else { continue };
                for (node, _) in &self.uncertain {
                    if self.center(node, bounds)?.is_some() {
                        self.incomplete.entry(key.clone()).or_insert(None);
                        break;
                    }
                }
            }
            reading.nowhere.unread(unknown as u64);
            self.uncertain.clear();
        }
        if !self.incomplete.is_empty() {
            let count = self.incomplete.len();
            for id in self.incomplete.values() {
                if let (Some(name), Some(id)) = (&layer.oid, id) {
                    let feature = serde_json::json!({"properties": {(name): id}});
                    reading.nowhere.see(reading.server, &feature, None);
                } else {
                    reading.nowhere.unread(1);
                }
            }
            let examples = self.incomplete.keys().take(crate::sources::meaning::NAMED_AT_MOST).cloned().collect::<Vec<_>>();
            let names = crate::sources::meaning::some_of(&examples, count);
            reading.omissions.add(format!("{} · {names}", tr("Onvolledige objecten in hun geheel overgeslagen", "Incomplete objects skipped in full")), count);
            self.objects.retain(|key, object| {
                if !key.starts_with(&layer.prefix) {
                    return true;
                }
                let id = layer.oid.as_ref().and_then(|name| object.attributes.get(name)).and_then(Json::as_u64);
                !self.incomplete.contains_key(key) && !id.is_some_and(|id| self.incomplete.contains_key(&format!("{}{id}", layer.prefix)))
            });
            self.incomplete.clear();
        }
        Ok(())
    }
}

impl Scene<'_> {
    fn read(&mut self, area: [f64; 4], room: u64) -> Result<Part> {
        let global = crs::is_geographic(self.crs());
        let margin = if global { 0.0 } else { 0.01 / crs::metres_per_unit(self.crs()).ok_or_else(|| invalid("spatialReference"))? };
        let mut selection = Selection { area, global, margin, ..Default::default() };
        for layer in &self.layers {
            self.reading.server.tell(layer.heights.model.clone());
            selection.traverse(layer, &mut self.reading)?;
        }
        let server = self.reading.server;
        let filters = server.filters();
        let mut features = Vec::new();
        let mut matched = 0;
        for (id, object) in selection.objects {
            if self.reading.server.cancelled() {
                return Err(Fault::Cancelled);
            }
            if !object.touches || self.rejected.contains(&id) {
                continue;
            }
            if filters.is_empty() && matched >= room {
                matched += 1;
                continue;
            }
            let conflicting = object.conflicting;
            let whole = Wholes { objects: vec![object.whole(id)], ..Default::default() };
            for mut feature in city::features(whole, city::Axes { crs: Some(self.crs()), north_first: false }) {
                if !fetch::FilterCount::keep_before_limit(server, &filters, &mut self.counts, &mut feature) {
                    if let Some(id) = feature["id"].as_str() { self.rejected.insert(id.to_owned()); }
                    continue;
                }
                matched += 1;
                if matched > room {
                    continue;
                }
                if conflicting {
                    self.reading.omissions.add(
                        tr(
                            "Objecten met tegenstrijdige kenmerken, die waarden zijn leeg gelaten",
                            "Objects with conflicting attributes, conflicting values left blank",
                        ),
                        1,
                    );
                }
                features.push(feature);
            }
        }
        self.reading.omissions.add(
            tr("Objecten zonder omtrek, niet te tekenen", "Objects without an outline, cannot be drawn"),
            features.iter().filter(|f| f["geometry"].is_null()).count(),
        );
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

    fn take_filter_counts(&mut self) -> Vec<fetch::FilterCount> {
        std::mem::take(&mut self.counts)
    }

    fn notes(&self) -> Vec<fetch::Note> {
        let scene = self.reading.omissions.message().map(|says| fetch::Note::Scene { says });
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
            .chain(self.reading.nowhere.note())
            .chain(scene)
            .collect()
    }
}
