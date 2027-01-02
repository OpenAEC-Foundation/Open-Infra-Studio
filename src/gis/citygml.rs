use roxmltree::{Document, Node};
use quick_xml::{events::Event, Reader};

#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum Theme {
    Building,
    Transport,
    Vegetation,
    Water,
    LandUse,
    Relief,
    Bridge,
    Other,
}

impl Theme {
    pub fn label(self) -> &'static str {
        match self {
            Theme::Building => crate::lang::tr("gebouwen", "buildings"),
            Theme::Transport => crate::lang::tr("wegen", "roads"),
            Theme::Vegetation => crate::lang::tr("groen", "vegetation"),
            Theme::Water => "water",
            Theme::LandUse => crate::lang::tr("terrein", "land use"),
            Theme::Relief => crate::lang::tr("reliëf", "relief"),
            Theme::Bridge => crate::lang::tr("kunstwerken", "bridges"),
            Theme::Other => crate::lang::tr("overig", "other"),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Part {
    Roof,
    Wall,
    Ground,
    Ceiling,
    Any,
}

pub type Rings = Vec<Vec<[f64; 3]>>;

pub fn corners(mut ring: Vec<[f64; 3]>) -> Vec<[f64; 3]> {
    let same = |p: &[f64; 3], q: &[f64; 3]| (0..3).all(|k| p[k] == q[k] || p[k].is_nan() && q[k].is_nan());
    ring.dedup_by(|p, q| same(p, q));
    while ring.len() > 1 && same(&ring[0], &ring[ring.len() - 1]) {
        ring.pop();
    }
    ring
}

#[derive(Clone, Debug)]
pub struct CityObject {
    pub id: String,
    pub theme: Theme,
    pub class: String,
    pub year: Option<i64>,
    pub height: Option<f64>,
    pub height_unit: Option<super::units::Stated>,
    pub surfaces: Vec<(Part, Rings)>,
    pub look: String,
    pub flat: bool,
}

#[derive(Clone, Debug, Default)]
pub struct Whole {
    pub measured_height_unit: Option<f64>,
    pub id: String,
    pub theme: Option<Theme>,
    pub attributes: serde_json::Map<String, serde_json::Value>,
    pub footprint: Vec<Rings>,
    pub surfaces: Vec<(Part, Rings)>,
    pub told_of_surfaces: Vec<(Part, serde_json::Map<String, serde_json::Value>)>,
}

#[derive(Debug, Default)]
pub struct Wholes {
    pub objects: Vec<Whole>,
    pub unread: usize,
    pub interiors: usize,
    pub interior_names: Vec<String>,
}

impl Wholes {
    pub(super) fn interior(&mut self, kind: &str, id: &str) {
        self.interiors += 1;
        if self.interior_names.len() < crate::sources::meaning::NAMED_AT_MOST && !crate::sources::columns::has_address(id) {
            self.interior_names.push(format!("{kind} {id}").trim_end().to_owned());
        }
    }
}

#[derive(Debug, Default)]
pub struct CityModel {
    pub height_system: Option<String>,
    pub crs: Option<String>,
    pub objects: Vec<CityObject>,
    pub seen: usize,
    pub warnings: Vec<String>,
}

pub(crate) fn adv_system(srs: &str) -> Option<String> {
    let up = srs.to_ascii_uppercase();
    if let Some(i) = up.find("ETRS89_UTM") {
        let zone: String = up[i + 10..].chars().take_while(|c| c.is_ascii_digit()).collect();
        return (!zone.is_empty()).then(|| format!("EPSG:258{zone}"));
    }
    if let Some(i) = up.find("DHDN_3GK") {
        return up[i + 8..].chars().next().and_then(|c| c.to_digit(10)).map(|z| format!("EPSG:{}", 31464 + z));
    }
    None
}

pub(crate) fn theme_of(name: &str) -> Theme {
    match name {
        "Building" | "BuildingPart" | "Pand" => Theme::Building,
        "Road" | "Railway" | "Track" | "Square" | "TransportSquare" | "TrafficArea" | "AuxiliaryTrafficArea" | "TransportationComplex" | "Wegdeel" | "OndersteunendWegdeel" | "Spoor" => Theme::Transport,
        "PlantCover" | "SolitaryVegetationObject" | "BegroeidTerreindeel" | "Vegetatieobject" => Theme::Vegetation,
        "WaterBody" | "Waterway" | "WaterSurface" | "WaterGroundSurface" | "Waterdeel" | "OndersteunendWaterdeel" => Theme::Water,
        "LandUse" | "OnbegroeidTerreindeel" => Theme::LandUse,
        "ReliefFeature" | "TINRelief" | "MassPointRelief" => Theme::Relief,
        "Bridge" | "BridgePart" | "Tunnel" | "TunnelPart" | "Overbruggingsdeel" | "Kunstwerkdeel" | "Tunneldeel" => Theme::Bridge,
        _ => Theme::Other,
    }
}

fn local<'a, 'i>(n: &Node<'a, 'i>) -> &'i str {
    n.tag_name().name()
}

fn xml_text(node: Node) -> String {
    node.children().filter(|n| n.is_text()).filter_map(|n| n.text()).collect()
}

fn dimension(node: Node, fallback: usize) -> Result<usize, String> {
    let dim = node.ancestors().find_map(|a| a.attribute("srsDimension").and_then(|v| v.trim().parse::<usize>().ok())).unwrap_or(fallback);
    if dim < 2 { return Err(crate::lang::tr("CityGML: dimensie kleiner dan twee", "CityGML: dimension smaller than two").into()); }
    Ok(dim)
}

fn coordinate_number(token: &str, decimal: &str) -> Result<f64, String> {
    let normalized = if decimal == "." { token.trim().to_string() } else { token.trim().replace(decimal, ".") };
    let value = normalized.parse::<f64>().map_err(|_| crate::lang::tr_format!("CityGML: ongeldig coördinaatgetal '{token}'", "CityGML: invalid coordinate number '{token}'"))?;
    if !value.is_finite() { return Err(crate::lang::tr_format!("CityGML: niet-eindig coördinaatgetal '{token}'", "CityGML: coordinate number '{token}' is not finite")); }
    Ok(value)
}

fn coordinates(node: Node, fallback: usize) -> Result<Vec<[f64; 3]>, String> {
    let text = xml_text(node);
    let point = |v: &[f64]| [v[0], v[1], v.get(2).copied().unwrap_or(f64::NAN)];
    if local(&node) != "coordinates" {
        let values = text.split(|c: char| c.is_whitespace() || c == ',').filter(|v| !v.is_empty())
            .map(|v| coordinate_number(v, ".")).collect::<Result<Vec<_>, _>>()?;
        let dim = dimension(node, if local(&node) == "pos" { values.len() } else { fallback })?;
        if values.len() % dim != 0 || (local(&node) == "pos" && values.len() != dim) {
            return Err(crate::lang::tr("CityGML: onvolledige coördinaattuple", "CityGML: incomplete coordinate tuple").into());
        }
        return Ok(values.chunks_exact(dim).map(point).collect());
    }
    let cs = node.attribute("cs").filter(|v| !v.is_empty()).unwrap_or(",");
    let ts = node.attribute("ts").filter(|v| !v.is_empty()).unwrap_or(" ");
    let decimal = node.attribute("decimal").filter(|v| !v.is_empty()).unwrap_or(".");
    let tuples: Vec<_> = if ts.chars().all(char::is_whitespace) { text.split_whitespace().collect() } else { text.trim().split(ts).collect() };
    let mut out = Vec::new();
    let mut expected = None;
    for tuple in tuples {
        let values = tuple.split(cs).map(|v| coordinate_number(v, decimal)).collect::<Result<Vec<_>, _>>()?;
        let dim = *expected.get_or_insert(dimension(node, values.len())?);
        if values.len() != dim { return Err(crate::lang::tr("CityGML: onvolledige coordinates-tuple", "CityGML: incomplete coordinates tuple").into()); }
        out.push(point(&values));
    }
    Ok(out)
}

fn ring(r: Node, fallback_dim: usize) -> Result<Vec<[f64; 3]>, String> {
    if let Some(pl) = r.descendants().find(|d| local(d) == "posList") {
        return coordinates(pl, fallback_dim);
    }
    let positions: Vec<_> = r.descendants().filter(|d| local(d) == "pos").collect();
    if !positions.is_empty() {
        let mut out = Vec::new();
        for position in positions { out.extend(coordinates(position, fallback_dim)?); }
        return Ok(out);
    }
    if let Some(cs) = r.descendants().find(|d| local(d) == "coordinates") {
        return coordinates(cs, fallback_dim);
    }
    Ok(Vec::new())
}

fn polygon(p: Node, dim: usize) -> Result<Rings, String> {
    let mut out = Vec::new();
    for side in ["exterior", "outerBoundaryIs", "interior", "innerBoundaryIs"] {
        for b in p.children().filter(|c| local(c) == side) {
            let r = corners(ring(b, dim)?);
            if r.len() >= 3 {
                if side.starts_with("ext") || side.starts_with("outer") { out.insert(0, r); } else { out.push(r); }
            }
        }
    }
    Ok(out)
}

fn lod_of(p: Node, stop: Node) -> u8 {
    for a in p.ancestors() {
        if a == stop {
            break;
        }
        let n = local(&a);
        if let Some(rest) = n.strip_prefix("lod") {
            if let Some(d) = rest.chars().next().and_then(|c| c.to_digit(10)) {
                return d as u8;
            }
        }
    }
    0
}

fn part_of(p: Node, stop: Node) -> Part {
    for a in p.ancestors() {
        if a == stop {
            break;
        }
        match local(&a) {
            "RoofSurface" => return Part::Roof,
            "WallSurface" | "ClosureSurface" | "InteriorWallSurface" => return Part::Wall,
            "OuterCeilingSurface" => return Part::Ceiling,
            "GroundSurface" | "OuterFloorSurface" | "FloorSurface" => return Part::Ground,
            _ => {}
        }
    }
    Part::Any
}

fn text_of(o: Node, name: &str) -> Option<String> {
    o.descendants().find(|d| local(d) == name).and_then(|d| d.text()).map(|t| t.trim().to_string())
}

fn surfaces_at(o: Node, polys: &[Node], lod: u8, fallback_dim: usize, latitude_first: Option<bool>) -> Result<Vec<(Part, Rings)>, String> {
    let mut surfaces = Vec::new();
    let mut axes = std::collections::HashMap::new();
    let mut north = |node: Node| *axes.entry(node.id()).or_insert_with(|| super::files::gml_axis_at(node, false));
    for p in polys.iter().filter(|p| lod_of(**p, o) == lod) {
        let mut rings = polygon(*p, fallback_dim)?;
        if latitude_first.is_some_and(|first| p.ancestors().find_map(&mut north).unwrap_or(first)) {
            for point in rings.iter_mut().flatten() { point.swap(0, 1); }
        }
        if !rings.is_empty() {
            surfaces.push((part_of(*p, o), rings));
        }
    }
    Ok(surfaces)
}

fn polygons_of<'a, 'i>(o: Node<'a, 'i>) -> Vec<Node<'a, 'i>> {
    let group = local(&o) == "CityObjectGroup";
    o.descendants().filter(|d| matches!(local(d), "Polygon" | "PolygonPatch" | "Triangle"))
        .filter(|d| !group || !d.ancestors().take_while(|a| *a != o).any(|a| local(&a) == "groupMember"))
        .collect()
}

fn told(o: Node) -> serde_json::Map<String, serde_json::Value> {
    let mut said = serde_json::Map::new();
    for child in o.children().filter(Node::is_element) {
        let words = |n: &Node| Some(xml_text(*n).trim().to_owned()).filter(|t| !t.is_empty());
        let (name, value) = match (child.attribute("name"), child.children().find(|c| local(c) == "value")) {
            (Some(name), Some(value)) => (name, words(&value)),
            _ if child.children().any(|c| c.is_element()) => continue,
            _ => (local(&child), words(&child)),
        };
        if let Some(value) = value {
            said.entry(name).or_insert_with(|| value.into());
        }
    }
    if let Some(number) = o.children().filter(|c| local(c) == "externalReference").find_map(|r| text_of(r, "name")) {
        said.entry("externalReference").or_insert_with(|| number.into());
    }
    said
}

fn told_alike(parts: Vec<serde_json::Map<String, serde_json::Value>>) -> serde_json::Map<String, serde_json::Value> {
    let mut parts = parts.into_iter();
    let mut alike = parts.next().unwrap_or_default();
    for part in parts {
        alike.retain(|name, value| part.get(name) == Some(&*value));
    }
    alike
}

fn whole(o: Node, fallback_dim: usize, latitude_first: Option<bool>, model: &mut Wholes) -> Result<Option<Whole>, String> {
    let mut polys = polygons_of(o);
    if theme_of(local(&o)) == Theme::Building {
        let interior = |node: &Node| matches!(local(node), "Room" | "BuildingRoom" | "BuildingFurniture");
        let before = model.interiors;
        for item in o.descendants().filter(interior) {
            model.interior(local(&item), item.attributes().find(|a| a.name() == "id").map_or("", |a| a.value()));
        }
        if model.interiors > before {
            polys.retain(|p| !p.ancestors().take_while(|a| *a != o && !matches!(local(a), "BuildingPart" | "BuildingInstallation" | "Storey")).any(|a| interior(&a)));
        }
    }
    let belongs_to = |p: &Node, name: &str| p.ancestors().take_while(|a| *a != o).any(|a| local(&a) == name);
    let owner = |p: &Node| p.ancestors().find(|a| *a == o || local(a) == "BuildingPart").map(|a| a.id());
    let footprints: std::collections::HashSet<_> = polys.iter().filter(|p| belongs_to(p, "lod0FootPrint")).map(owner).collect();
    if !footprints.is_empty() {
        polys.retain(|p| !belongs_to(p, "lod0RoofEdge") || !footprints.contains(&owner(p)));
    }
    let Some(top) = polys.iter().map(|p| lod_of(*p, o)).max() else { return Ok(None) };
    let footprint = surfaces_at(o, &polys, 0, fallback_dim, latitude_first)?.into_iter().map(|(_, rings)| rings).collect();
    let surfaces = if top == 0 { Vec::new() } else { surfaces_at(o, &polys, top, fallback_dim, latitude_first)? };
    let mut attributes = told_alike(o.children().filter(|c| local(c) == "consistsOfBuildingPart").filter_map(|c| c.first_element_child()).map(told).collect());
    attributes.extend(told(o));
    let id = o.attributes().find(|a| a.name() == "id").map(|a| a.value().to_string()).unwrap_or_default();
    let measured_height_unit = o.children().find(|c| local(c) == "measuredHeight")
        .and_then(|c| super::units::stated(c.attribute("uom")?))
        .and_then(|u| match u { super::units::Stated::Metres(m) => Some(m), _ => None });
    Ok(Some(Whole { measured_height_unit, id, theme: Some(theme_of(local(&o))), attributes, footprint, surfaces, told_of_surfaces: Vec::new() }))
}

fn object(o: Node, fallback_dim: usize, latitude_first: Option<bool>) -> Result<Option<CityObject>, String> {
    let class = local(&o).to_string();
    let polys = polygons_of(o);
    let Some(top) = polys.iter().map(|p| lod_of(*p, o)).max() else { return Ok(None) };
    let surfaces = surfaces_at(o, &polys, top, fallback_dim, latitude_first)?;
    if surfaces.is_empty() {
        return Ok(None);
    }
    let flat = surfaces.iter().all(|(_, r)| r.iter().flatten().all(|p| p[2].is_nan()));
    let id = o.attributes().find(|a| a.name() == "id").map(|a| a.value().to_string()).or_else(|| text_of(o, "lokaalID")).unwrap_or_default();
    Ok(Some(CityObject {
        id,
        theme: theme_of(&class),
        year: text_of(o, "yearOfConstruction").and_then(|y| y.get(..4).and_then(|s| s.parse().ok())),
        height: text_of(o, "measuredHeight").and_then(|h| h.parse().ok()),
        height_unit: o.descendants().find(|d| local(d) == "measuredHeight").and_then(|h| super::units::stated(h.attribute("uom")?)),
        look: o
            .descendants()
            .filter(|d| matches!(local(d), "function" | "class" | "usage" | "bgt-fysiekVoorkomen" | "plus-fysiekVoorkomen" | "bgt-functie" | "plus-functie" | "bgt-type"))
            .filter_map(|d| d.text())
            .map(|t| t.trim().to_lowercase())
            .collect::<Vec<_>>()
            .join(" "),
        class,
        surfaces,
        flat,
    }))
}

fn first_attribute(xml: &str, name: &str) -> Option<String> {
    let mut reader = Reader::from_str(xml);
    loop {
        match reader.read_event().ok()? {
            Event::Start(tag) | Event::Empty(tag) => {
                for attr in tag.attributes() {
                    let Ok(attr) = attr else { continue; };
                    if attr.key.as_ref() == name.as_bytes() {
                        return attr.decoded_and_normalized_value(quick_xml::XmlVersion::Implicit1_0, reader.decoder()).ok().map(|value| value.into_owned());
                    }
                }
            }
            Event::Eof => return None,
            _ => {}
        }
    }
}

pub(crate) fn crs_of(xml: &str) -> Result<super::files::Reference, super::files::Unresolved> {
    super::files::xml_system(xml, true).map(super::files::Reference::for_city)
}

pub(crate) fn latitude_first(reference: &super::files::Reference) -> Option<bool> {
    reference.code.as_deref().is_some_and(super::crs::is_geographic).then_some(reference.north)
}

fn members(xml: &str) -> Result<(Vec<(usize, usize)>, &str, usize), String> {
    let mut reader = Reader::from_str(xml);
    let mut out = Vec::new();
    let (mut depth, mut deepest, mut root_seen) = (0usize, 0usize, false);
    let mut member: Option<(usize, usize)> = None;
    let mut attrs = "";
    loop {
        match reader.read_event().map_err(|e| crate::lang::tr_format!("CityGML: ongeldige XML: {e}", "CityGML: invalid XML: {e}"))? {
            Event::Start(tag) => {
                let end = reader.buffer_position() as usize;
                let start = end - tag.len() - 2;
                if depth == 0 {
                    if root_seen { return Err("CityGML: meerdere XML-hoofdelementen".into()); }
                    root_seen = true;
                    attrs = xml[start + 1..end - 1].split_once(char::is_whitespace).map(|(_, a)| a).unwrap_or("");
                }
                depth += 1;
                deepest = deepest.max(depth);
                if member.is_none() && matches!(tag.local_name().as_ref(), b"cityObjectMember" | b"featureMember") {
                    member = Some((depth, start));
                }
            }
            Event::Empty(_) => {
                if depth == 0 {
                    if root_seen { return Err("CityGML: meerdere XML-hoofdelementen".into()); }
                    root_seen = true;
                }
            }
            Event::End(_) => {
                if member.is_some_and(|(d, _)| d == depth) {
                    let (_, start) = member.take().unwrap();
                    out.push((start, reader.buffer_position() as usize));
                }
                depth = depth.checked_sub(1).ok_or("CityGML: onverwachte XML-eindtag")?;
            }
            Event::Text(text) if depth == 0 && !text.iter().all(u8::is_ascii_whitespace) => return Err(crate::lang::tr("CityGML: tekst buiten XML-hoofdelement", "CityGML: text outside the XML root element").into()),
            Event::CData(_) | Event::GeneralRef(_) if depth == 0 => return Err(crate::lang::tr("CityGML: inhoud buiten XML-hoofdelement", "CityGML: content outside the XML root element").into()),
            Event::Eof => break,
            _ => {}
        }
    }
    if !root_seen || depth != 0 { return Err(crate::lang::tr("CityGML: leeg of afgebroken XML-document", "CityGML: empty or cut-off XML document").into()); }
    Ok((out, attrs, deepest))
}

fn document(xml: &str, depth: usize) -> Result<Document<'_>, String> {
    let parse = || Document::parse_with_options(xml, roxmltree::ParsingOptions { allow_dtd: true, ..Default::default() }).map_err(|e| e.to_string());
    if depth <= 64 { return parse(); }
    let stack = depth.checked_mul(32 * 1024).and_then(|s| s.checked_add(2 * 1024 * 1024)).ok_or(crate::lang::tr("XML stackgrootte niet beschikbaar", "XML stack size not available"))?;
    std::thread::scope(|scope| {
        let handle = std::thread::Builder::new().stack_size(stack).spawn_scoped(scope, parse).map_err(|e| e.to_string())?;
        handle.join().map_err(|_| crate::lang::tr("de XML-parser is gestopt", "the XML parser stopped").to_string())?
    })
}

fn unavailable() -> String {
    crate::lang::tr("CityGML: geen stadsobjecten met geometrie gevonden", "CityGML: no city objects with geometry found").to_string()
}

fn walk(xml: &str, progress: &dyn Fn(String), each: &mut dyn FnMut(Node, usize) -> Result<bool, String>) -> Result<Vec<String>, String> {
    let root_start = xml.match_indices('<').map(|(i, _)| i).find(|&i| !matches!(xml.as_bytes().get(i + 1), Some(b'?') | Some(b'!'))).ok_or(crate::lang::tr("CityGML: geen XML", "CityGML: not XML"))?;
    xml[root_start..].find('>').ok_or(crate::lang::tr("CityGML: geen XML", "CityGML: not XML"))?;
    let mut warnings = Vec::new();
    let (list, attrs, depth) = members(xml).map_err(|_| unavailable())?;
    let mut envelope = String::new();
    let mut previous = 0;
    for &(start, end) in &list { envelope.push_str(&xml[previous..start]); previous = end; }
    envelope.push_str(&xml[previous..]);
    let around_the_members = document(&envelope, depth).map_err(|_| unavailable())?;
    if list.is_empty() && polygons_of(around_the_members.root_element()).is_empty() {
        return Ok(Vec::new());
    }
    let global_end = list.first().map(|(s, _)| *s).unwrap_or(xml.len());
    let fallback_dim = first_attribute(&xml[..global_end], "srsDimension")
        .and_then(|v| v.trim().parse::<usize>().ok()).filter(|d| *d >= 2).unwrap_or(3);
    let mut seen = 0usize;
    for (k, (s, e)) in list.iter().enumerate() {
        if k % 2000 == 0 && k > 0 {
            progress(crate::lang::tr_format!("CityGML: {k} van {} objecten gelezen…", "CityGML: {k} of {} objects read…", list.len()));
        }
        let chunk = format!("<wrap {attrs}>{}</wrap>", &xml[*s..*e]);
        let doc = match document(&chunk, depth) {
            Ok(doc) => doc,
            Err(error) => { warnings.push(crate::lang::tr_format!("CityGML: member {} overgeslagen: onleesbare XML: {error}", "CityGML: member {} skipped: unreadable XML: {error}", k + 1)); continue; }
        };
        for member in doc.root_element().children().filter(|c| c.is_element()) {
            let mut objects = Vec::new();
            for object in member.children().filter(Node::is_element) {
                objects.push(object);
                if local(&object) == "CityObjectGroup" {
                    objects.extend(object.descendants().filter(|n| local(n) == "groupMember")
                        .flat_map(|m| m.children().filter(Node::is_element)).filter(|n| local(n) != "Role"));
                }
            }
            for o in objects {
                if local(&o) == "CityObjectGroup" && polygons_of(o).is_empty() { continue; }
                match each(o, fallback_dim) {
                    Ok(true) => seen += 1,
                    result => {
                        let id = o.attributes().find(|a| a.name() == "id").map(|a| a.value()).unwrap_or(crate::lang::tr("zonder id", "without id"));
                        let error = result.err().unwrap_or_else(|| crate::lang::tr("geen leesbare geometrie", "no readable geometry").into());
                        warnings.push(crate::lang::tr_format!("CityGML: object {id} overgeslagen: {error}", "CityGML: object {id} skipped: {error}"));
                    }
                }
            }
        }
    }
    if seen == 0 { Err(unavailable()) } else { Ok(warnings) }
}

pub fn parse_with(xml: &str, keep: &dyn Fn(&CityObject) -> bool, progress: &dyn Fn(String)) -> Result<CityModel, String> {
    let reference = crs_of(xml).map_err(|said| super::files::unread_warning("CityGML", &said))?;
    parse_in(xml, reference, keep, progress)
}

fn parse_in(xml: &str, reference: super::files::Reference, keep: &dyn Fn(&CityObject) -> bool, progress: &dyn Fn(String)) -> Result<CityModel, String> {
    let latitude_first = latitude_first(&reference);
    let mut model = CityModel { crs: reference.code, height_system: reference.height, ..Default::default() };
    model.warnings = walk(xml, progress, &mut |o, fallback_dim| {
        let Some(found) = object(o, fallback_dim, latitude_first)? else { return Ok(false) };
        model.seen += 1;
        if keep(&found) {
            model.objects.push(found);
        }
        Ok(true)
    })?;
    if model.seen == 0 { Err(unavailable()) } else { Ok(model) }
}

pub fn wholes(xml: &str, latitude_first: Option<bool>) -> Result<Wholes, String> {
    file(xml, latitude_first, &mut Vec::new())
}

pub(crate) fn file(xml: &str, latitude_first: Option<bool>, names: &mut Vec<String>) -> Result<Wholes, String> {
    let mut model = Wholes::default();
    model.unread = walk(xml, &|_| {}, &mut |o, fallback_dim| {
        let found = whole(o, fallback_dim, latitude_first, &mut model);
        if !matches!(found, Ok(Some(_))) {
            names.extend(o.attributes().find(|a| a.name() == "id").map(|a| a.value().to_owned()));
        }
        let Some(found) = found? else { return Ok(false) };
        model.objects.push(found);
        Ok(true)
    }).map_err(|why| {
        if model.interiors == 0 { return why; }
        let objects = crate::sources::meaning::some_of(names, names.len());
        let inside = crate::sources::meaning::some_of(&model.interior_names, model.interiors);
        format!("CityGML · {objects} · {} ({inside})", crate::lang::tr("geen leesbare gebouwvorm buiten de kamers en meubels", "no readable building geometry outside rooms and furniture"))
    })?.len();
    Ok(model)
}

pub fn parse(xml: &str) -> Result<CityModel, String> {
    parse_with(xml, &|_| true, &|_| {})
}

pub fn read_file(path: &std::path::Path, keep: &dyn Fn(Result<Option<&str>, &super::files::Unresolved>) -> Result<Box<dyn Fn(&CityObject) -> bool>, String>, progress: &dyn Fn(String)) -> Result<CityModel, String> {
    let size = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    progress(crate::lang::tr_format!("{} lezen ({:.0} MB)…", "Reading {} ({:.0} MB)…", path.display(), size as f64 / 1e6));
    let text = super::http::decode_text(std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?);
    let json = text.trim_start().starts_with('{');
    let system = if json { super::cityjson::crs_of(&text) } else { crs_of(&text) };
    let filter = keep(system.as_ref().map(|reference| reference.code.as_deref()))?;
    let reference = system.unwrap_or_default();
    if json {
        super::cityjson::parse_in(&text, reference, &*filter, progress)
    } else {
        parse_in(&text, reference, &*filter, progress)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BUILDING: &str = include_str!("../../tests/fixtures/citygml/building.gml");

    fn assert_local_crs_after_broken_first_member(label: &str, attribute: &str) {
        let base = BUILDING.replace(" srsName=\"urn:ogc:def:crs:EPSG::2056\"", "");
        let doc = Document::parse(&base).unwrap();
        let member = doc.descendants().find(|n| n.is_element() && local(n) == "cityObjectMember").unwrap();
        let range = member.range();
        let bad = base[range.clone()].replace("gml:id=\"synthetic-building\"", attribute);
        let good = base[range.clone()].replace("<gml:Polygon>", "<gml:Polygon srsName=\"urn:ogc:def:crs:EPSG::2056\">");
        let mut text = base.clone();
        text.replace_range(range, &format!("{bad}{good}"));
        assert_eq!(text.matches("srsName=").count(), 1);

        let scanned_crs = crs_of(&text).unwrap().code;
        let parsed = parse(&text).unwrap();
        let path = std::env::temp_dir().join(format!("oi-citygml-crs-{label}-{}.gml", std::process::id()));
        std::fs::write(&path, &text).unwrap();
        let filter_crs = std::cell::RefCell::new(None);
        let loaded = read_file(&path, &|crs| {
            *filter_crs.borrow_mut() = crs.unwrap().map(str::to_string);
            Ok(Box::new(|_| true))
        }, &|_| {}).unwrap();
        std::fs::remove_file(path).unwrap();
        let expected = parse(BUILDING).unwrap();
        for model in [&parsed, &loaded] {
            assert_eq!((model.objects.len(), model.warnings.len()), (1, 1));
            assert_eq!(model.objects[0].id, "synthetic-building");
            assert_eq!(model.objects[0].surfaces, expected.objects[0].surfaces);
            assert_eq!(model.objects[0].surfaces[0].1[0].len(), 4);
        }
        assert_eq!(vec![scanned_crs, parsed.crs, filter_crs.into_inner(), loaded.crs],
            vec![Some("EPSG:2056".to_string()); 4]);
    }

    #[test]
    fn sol_duplicate_id_before_valid_building_preserves_local_crs_in_file_route() {
        assert_local_crs_after_broken_first_member("duplicate", "gml:id=\"broken\" gml:id=\"duplicate\"");
    }

    #[test]
    fn sol_missing_equals_before_valid_building_preserves_local_crs_in_file_route() {
        assert_local_crs_after_broken_first_member("missing-equals", "gml:id \"broken\"");
    }

    #[test]
    fn sol_non_xml_input_preserves_the_original_complete_error() {
        for text in ["", "<", "gewone tekst"] {
            assert_eq!(parse(text).unwrap_err(), crate::lang::tr("CityGML: geen XML", "CityGML: not XML"), "{text:?}");
        }
    }

    fn with_coordinates(element: &str) -> String {
        let doc = Document::parse(BUILDING).unwrap();
        let list = doc.descendants().find(|n| n.is_element() && local(n) == "posList").unwrap();
        let mut text = BUILDING.to_string();
        text.replace_range(list.range(), element);
        text
    }

    fn with_neighbour(member_source: &str) -> String {
        let doc = Document::parse(member_source).unwrap();
        let member = doc.descendants().find(|n| n.is_element() && local(n) == "cityObjectMember").unwrap();
        let neighbour = member_source[member.range()].replace("synthetic-building", "neighbour");
        BUILDING.replace("</core:CityModel>", &format!("{neighbour}</core:CityModel>"))
    }

    fn with_lod0_coordinates(element: &str) -> String {
        let footprint = format!("<bldg:lod0FootPrint><gml:MultiSurface><gml:surfaceMember><gml:Polygon><gml:exterior><gml:LinearRing>{element}</gml:LinearRing></gml:exterior></gml:Polygon></gml:surfaceMember></gml:MultiSurface></bldg:lod0FootPrint>");
        BUILDING.replace("<bldg:boundedBy>", &format!("{footprint}<bldg:boundedBy>"))
    }

    #[test]
    fn sol_lod0_semicolon_coordinates_preserve_lod2_roof() {
        let expected = parse(BUILDING).unwrap();
        let text = with_lod0_coordinates("<gml:coordinates cs=\";\">2600000;1200000;0 2600010;1200000;0 2600010;1200010;0 2600000;1200010;0 2600000;1200000;0</gml:coordinates>");
        let model = parse(&text).unwrap();
        assert_eq!(model.objects.len(), 1);
        assert_eq!(model.objects[0].surfaces[0].1[0].len(), 4);
        assert_eq!(model.objects[0].surfaces, expected.objects[0].surfaces);
        assert!(model.warnings.is_empty());
    }

    #[test]
    fn sol_lod0_custom_decimal_and_tuple_separator_preserve_lod2_roof() {
        let expected = parse(BUILDING).unwrap();
        let text = with_lod0_coordinates("<gml:coordinates decimal=\",\" cs=\";\" ts=\"|\">2600000,5;1200000,5;0|2600010,5;1200000,5;0|2600010,5;1200010,5;0|2600000,5;1200010,5;0|2600000,5;1200000,5;0</gml:coordinates>");
        let model = parse(&text).unwrap();
        assert_eq!(model.objects.len(), 1);
        assert_eq!(model.objects[0].surfaces[0].1[0].len(), 4);
        assert_eq!(model.objects[0].surfaces, expected.objects[0].surfaces);
        assert!(model.warnings.is_empty());
    }

    #[test]
    fn citygml_selected_gml2_coordinates_use_the_declared_separators() {
        let expected = parse(BUILDING).unwrap();
        let values = ["2600000 1200000 5", "2600010 1200000 5", "2600010 1200010 5", "2600000 1200010 5", "2600000 1200000 5"];
        for (attrs, cs, ts, decimal) in [("", ",", " ", "."), (" cs=\";\"", ";", " ", "."), (" decimal=\",\" cs=\";\" ts=\"|\"", ";", "|", ",")] {
            let text = values.iter().map(|p| p.split_whitespace().map(|v| if decimal == "," { format!("{v},0") } else { v.to_string() }).collect::<Vec<_>>().join(cs)).collect::<Vec<_>>().join(ts);
            let model = parse(&with_coordinates(&format!("<gml:coordinates{attrs}>{text}</gml:coordinates>"))).unwrap();
            assert_eq!(model.objects[0].surfaces, expected.objects[0].surfaces, "{attrs}");
        }
    }

    #[test]
    fn citygml_reads_every_text_part_around_comments_and_cdata() {
        let expected = parse(BUILDING).unwrap();
        for (from, to) in [
            ("2600010 1200010 5", "2600010 1200010 5<!--comment-->"),
            ("2600010 1200010 5", "26000<!--number-->10 1200010 5"),
            ("2600010 1200010 5", "<![CDATA[2600010 1200010 5]]>"),
        ] {
            let text = BUILDING.replace(from, to);
            let model = parse(&text).unwrap();
            assert_eq!(model.objects[0].surfaces, expected.objects[0].surfaces, "{to}");
        }
    }

    #[test]
    fn sol_roof_comment_after_third_tuple_keeps_four_corners() {
        let text = with_coordinates("<gml:posList>2600000 1200000 5 2600010 1200000 5 2600010 1200010 5<!--comment--> 2600000 1200010 5 2600000 1200000 5</gml:posList>");
        let model = parse(&text).unwrap();
        assert_eq!(model.objects.len(), 1);
        assert_eq!(model.objects[0].surfaces[0].1[0].len(), 4);
        assert_eq!(model.objects[0].surfaces, parse(BUILDING).unwrap().objects[0].surfaces);
        assert!(model.warnings.is_empty());
    }

    #[test]
    fn sol_bad_after_roof_comment_rejects_only_that_object() {
        let bad = with_coordinates("<gml:posList>2600000 1200000 5 2600010 1200000 5 2600010 1200010 5<!--comment--> BAD 2600000 1200010 5 2600000 1200000 5</gml:posList>");
        assert!(parse(&bad).is_err(), "BAD achter commentaar mag geen gedeeltelijk dak opleveren");
        let model = parse(&with_neighbour(&bad)).unwrap();
        assert_eq!((model.seen, model.objects.len(), model.warnings.len()), (1, 1, 1));
        assert_eq!(model.objects[0].id, "synthetic-building");
        assert_eq!(model.objects[0].surfaces, parse(BUILDING).unwrap().objects[0].surfaces);
    }

    #[test]
    fn citygml_bad_xml_in_one_member_keeps_the_other_member() {
        let bad = BUILDING.replace("2600010 1200010 5", "2600010 &unknown; 5");
        let text = with_neighbour(BUILDING).replace("gml:id=\"neighbour\">", "gml:id=\"neighbour\"><bldg:name>&unknown;</bldg:name>");
        let model = parse(&text).unwrap();
        assert_eq!((model.objects.len(), model.warnings.len()), (1, 1));
        assert_eq!(model.objects[0].id, "synthetic-building");
        assert_eq!(parse(&bad).unwrap_err(), crate::lang::tr("CityGML: geen stadsobjecten met geometrie gevonden", "CityGML: no city objects with geometry found"));
    }

    #[test]
    fn citygml_main_compatible_member_isolation() {
        let expected = parse(BUILDING).unwrap();
        let text = with_neighbour(BUILDING).replace("gml:id=\"neighbour\">", "gml:id=\"neighbour\"><bldg:name>&unknown;</bldg:name>");
        let model = parse(&text).unwrap();
        assert_eq!(model.objects.len(), 1);
        assert_eq!(model.objects[0].id, "synthetic-building");
        assert_eq!(model.objects[0].surfaces, expected.objects[0].surfaces);
    }

    #[test]
    fn citygml_legacy_comma_separated_poslist_keeps_main_coordinates() {
        let expected = parse(BUILDING).unwrap();
        let doc = Document::parse(BUILDING).unwrap();
        let list = doc.descendants().find(|n| n.is_element() && local(n) == "posList").unwrap();
        let text = with_coordinates(&format!("<gml:posList>{}</gml:posList>", list.text().unwrap().replace(' ', ",")));
        let model = parse(&text).unwrap();
        assert_eq!(model.objects[0].surfaces, expected.objects[0].surfaces);
    }

    #[test]
    fn sol_duplicate_gml_id_in_second_building_keeps_first() {
        let text = with_neighbour(BUILDING).replace("gml:id=\"neighbour\">", "gml:id=\"neighbour\" gml:id=\"duplicate\">");
        let model = parse(&text).unwrap();
        assert_eq!(model.objects.len(), 1);
        assert_eq!(model.objects[0].id, "synthetic-building");
        assert_eq!(model.objects[0].surfaces, parse(BUILDING).unwrap().objects[0].surfaces);
    }

    #[test]
    fn sol_missing_attribute_equals_in_second_building_keeps_first() {
        let text = with_neighbour(BUILDING).replace("gml:id=\"neighbour\"", "gml:id \"neighbour\"");
        assert!(text.contains("gml:id \"neighbour\""));
        let model = parse(&text).unwrap();
        assert_eq!(model.objects.len(), 1);
        assert_eq!(model.objects[0].id, "synthetic-building");
        assert_eq!(model.objects[0].surfaces, parse(BUILDING).unwrap().objects[0].surfaces);
    }

    #[test]
    fn citygml_file_route_keeps_valid_objects_and_internal_skip_details() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/citygml/mixed.gml");
        let progress = std::cell::RefCell::new(Vec::new());
        let model = read_file(&path, &|crs| {
            assert_eq!(crs, Ok(Some("EPSG:2056")));
            Ok(Box::new(|_| true))
        }, &|message| progress.borrow_mut().push(message)).unwrap();
        assert_eq!((model.seen, model.objects.len(), model.warnings.len()), (1, 1, 2));
        assert_eq!(model.objects[0].id, "synthetic-building");
        assert_eq!(model.objects[0].surfaces[0].1[0].len(), 4);
        assert!(model.warnings[0].contains("broken-coordinates"));
        assert!(model.warnings[1].contains(crate::lang::tr("onleesbare XML", "unreadable XML")));
        assert_eq!(progress.borrow().len(), 1);
        assert!(progress.borrow()[0].contains("mixed.gml"));
    }

    #[test]
    fn citygml_document_errors_use_the_existing_empty_geometry_error() {
        for text in [
            BUILDING.replace("<core:cityObjectMember>", "&unknown;<core:cityObjectMember>"),
            format!("{BUILDING}<?xml version=\"1.0\"?>"),
        ] {
            assert_eq!(parse(&text).unwrap_err(), crate::lang::tr("CityGML: geen stadsobjecten met geometrie gevonden", "CityGML: no city objects with geometry found"));
        }
    }

    #[test]
    fn citygml_declared_and_builtin_entities_outside_members_remain_valid() {
        let named = BUILDING.replace("<core:CityModel", "<!DOCTYPE core:CityModel [<!ENTITY outside \"metadata\">]><core:CityModel")
            .replace("<core:cityObjectMember>", "<gml:name>&outside; &amp; &#65;</gml:name><core:cityObjectMember>");
        assert_eq!(parse(&named).unwrap().objects.len(), 1);
    }

    #[test]
    fn citygml_whitespace_and_irrelevant_dimension_metadata_keep_the_roof() {
        let expected = parse(BUILDING).unwrap();
        for dimension in [" 3 ", "unknown", "bad", "0"] {
            let model = parse(&BUILDING.replace("srsDimension=\"3\"", &format!("srsDimension=\"{dimension}\""))).unwrap();
            assert_eq!(model.objects[0].surfaces, expected.objects[0].surfaces);
        }
    }

    #[test]
    fn citygml_outer_containers_do_not_impose_a_geometry_depth_limit() {
        let text = BUILDING.replace("<core:cityObjectMember>", &format!("{}<core:cityObjectMember>", "<group>".repeat(300)))
            .replace("</core:cityObjectMember>", &format!("</core:cityObjectMember>{}", "</group>".repeat(300)));
        let model = parse(&text).unwrap();
        assert_eq!(model.objects[0].id, "synthetic-building");
    }

    #[test]
    fn citygml_reads_comments_in_pos_and_coordinates() {
        let expected = parse(BUILDING).unwrap();
        let values = ["2600000 1200000 5", "2600010 1200000 5", "2600010 1200010 5", "2600000 1200010 5", "2600000 1200000 5"];
        let pos = values.iter().map(|v| format!("<gml:pos>{}</gml:pos>", v.replace("2600010", "26000<!--number-->10"))).collect::<String>();
        let coords = format!("<gml:coordinates>{}</gml:coordinates>", values.iter().map(|v| v.replace(' ', ",")).collect::<Vec<_>>().join(" ").replace("2600010,1200010,5", "2600010,1200010,5<!--comment-->"));
        for element in [pos, coords] {
            let model = parse(&with_coordinates(&element)).unwrap();
            assert_eq!(model.objects[0].surfaces, expected.objects[0].surfaces);
        }
    }

    #[test]
    fn citygml_bad_member_keeps_the_valid_adjacent_building() {
        let doc = Document::parse(BUILDING).unwrap();
        let member = doc.descendants().find(|n| n.is_element() && local(n) == "cityObjectMember").unwrap();
        let broken = BUILDING[member.range()].replace("synthetic-building", "broken-building").replace("2600010 1200010 5", "2600010 bad 5");
        let text = BUILDING.replace("</core:CityModel>", &format!("{broken}</core:CityModel>"));
        let data = parse(&text).unwrap();
        assert_eq!((data.seen, data.objects.len()), (1, 1));
        assert_eq!(data.objects[0].id, "synthetic-building");
        assert_eq!(data.warnings.len(), 1);
        assert!(data.warnings[0].contains(crate::lang::tr("broken-building overgeslagen", "broken-building skipped")));
    }

    #[test]
    fn citygml_projects_complete_four_dimensional_tuples_to_xyz() {
        let doc = Document::parse(BUILDING).unwrap();
        let list = doc.descendants().find(|n| n.is_element() && local(n) == "posList").unwrap();
        let values = list.text().unwrap().split_whitespace().map(|v| v.parse::<f64>().unwrap()).collect::<Vec<_>>().chunks_exact(3).map(|p| format!("{} {} {} 42", p[0], p[1], p[2])).collect::<Vec<_>>().join(" ");
        let text = BUILDING.replace("srsDimension=\"3\"", "srsDimension=\"4\"").replace(list.text().unwrap(), &values)
            .replace("<gml:lowerCorner>2600000 1200000 0</gml:lowerCorner>", "<gml:lowerCorner>2600000 1200000 0 42</gml:lowerCorner>")
            .replace("<gml:upperCorner>2600010 1200010 5</gml:upperCorner>", "<gml:upperCorner>2600010 1200010 5 42</gml:upperCorner>");
        let data = parse(&text).unwrap();
        assert_eq!(data.objects[0].surfaces[0].1[0][2], [2600010.0, 1200010.0, 5.0]);
    }

    #[test]
    fn fixture_preserves_versions_crs_geometry_and_filtering() {
        for version in ["1.0", "2.0", "3.0"] {
            let text = BUILDING.replace("/2.0", &format!("/{version}"));
            let model = parse(&text).unwrap();
            assert_eq!(model.crs.as_deref(), Some("EPSG:2056"));
            assert_eq!((model.seen, model.objects.len()), (1, 1));
            assert_eq!(model.objects[0].surfaces[0].0, Part::Roof);
            assert_eq!(model.objects[0].surfaces[0].1[0].len(), 4);
            assert_eq!(model.objects[0].surfaces[0].1[0][2], [2600010.0, 1200010.0, 5.0]);
            let filtered = parse_with(&text, &|_| false, &|_| {}).unwrap();
            assert_eq!((filtered.seen, filtered.objects.len()), (1, 0));
        }
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/citygml/building.gml");
        let model = read_file(&path, &|crs| {
            assert_eq!(crs, Ok(Some("EPSG:2056")));
            Ok(Box::new(|_| true))
        }, &|_| {}).unwrap();
        assert_eq!(model.objects[0].id, "synthetic-building");
    }

    #[test]
    fn citygml_rejects_broken_xml_instead_of_partial_success() {
        for text in [
            BUILDING.replace("</core:CityModel>", ""),
            BUILDING.replace("</core:CityModel>", "<core:cityObjectMember>"),
            BUILDING.replace("</core:CityModel>", "<core:cityObjectMember><bldg:Building></core:cityObjectMember></core:CityModel>"),
            format!("{BUILDING}<extra/>"),
            format!("{BUILDING}trailing text"),
        ] {
            assert!(parse(&text).unwrap_err().starts_with("CityGML:"));
        }
    }

    #[test]
    fn citygml_ignores_member_names_in_comments_and_cdata() {
        let commented = BUILDING.replace("cityObjectMember", "featureMember").replace("<gml:boundedBy>", "<!-- cityObjectMember -->\n<gml:boundedBy>");
        assert_eq!(parse(&commented).unwrap().objects.len(), 1);
        let cdata = BUILDING.replace("<bldg:boundedBy>", "<bldg:name><![CDATA[</core:cityObjectMember>]]></bldg:name><bldg:boundedBy>");
        assert_eq!(parse(&cdata).unwrap().objects.len(), 1);
    }

    #[test]
    fn citygml_accepts_single_quotes_and_whitespace_around_crs_attributes() {
        let text = BUILDING.replace("srsName=\"urn:ogc:def:crs:EPSG::2056\"", "srsName = 'urn:ogc:def:crs:EPSG::2056'");
        assert_eq!(crs_of(&text).unwrap().code.as_deref(), Some("EPSG:2056"));
        assert_eq!(parse(&text).unwrap().crs.as_deref(), Some("EPSG:2056"));
    }

    #[test]
    fn citygml_rejects_invalid_numbers_and_coordinate_dimensions() {
        for (from, to) in [
            ("2600010 1200010 5", "2600010 bad 1200010 5"),
            ("2600010 1200010 5", "2600010 1200010"),
            ("2600010 1200010 5", "2600010 NaN 5"),
            ("2600010 1200010 5", "2600010 inf 5"),
        ] {
            assert!(parse(&BUILDING.replace(from, to)).is_err(), "{from} -> {to}");
        }
        for dimension in [0, 1] {
            let text = BUILDING.replace("<gml:posList>", &format!("<gml:posList srsDimension=\"{dimension}\">"));
            assert_eq!(parse(&text).unwrap_err(), crate::lang::tr("CityGML: geen stadsobjecten met geometrie gevonden", "CityGML: no city objects with geometry found"));
        }
        let huge = parse(&BUILDING.replace("2600010", "1e100")).unwrap();
        assert_eq!(huge.objects[0].surfaces[0].1[0][2][0], 1e100);
    }

    #[test]
    fn citygml_reports_empty_and_truncated_input() {
        for text in ["", "<CityModel/>", "<", &BUILDING[..BUILDING.len() / 2]] {
            assert!(parse(text).is_err());
        }
    }

    #[test]
    fn citygml_unknown_bounds_and_optional_geometry_preserve_the_building() {
        let expected = parse(BUILDING).unwrap();
        let doc = Document::parse(BUILDING).unwrap();
        let bounds = doc.descendants().find(|n| n.is_element() && local(n) == "boundedBy" && n.tag_name().namespace() == Some("http://www.opengis.net/gml")).unwrap();
        let mut unknown_bounds = BUILDING.to_string();
        unknown_bounds.replace_range(bounds.range(), "<gml:boundedBy xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\" xsi:nil=\"true\" nilReason=\"unknown\"/>");
        assert_eq!(parse(&unknown_bounds).unwrap().crs, None);
        let unknown_lod = BUILDING.replace("<bldg:boundedBy>", "<bldg:lod1Solid nilReason=\"unknown\"/><bldg:boundedBy>");
        for text in [unknown_bounds, unknown_lod] {
            let model = parse(&text).unwrap();
            assert_eq!((model.seen, model.objects.len()), (1, 1));
            assert_eq!(model.objects[0].id, expected.objects[0].id);
            assert_eq!(model.objects[0].surfaces, expected.objects[0].surfaces);
            assert_eq!((model.objects[0].height, model.objects[0].year), (None, None));
        }
    }

    const LOD2: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<core:CityModel xmlns:core="http://www.opengis.net/citygml/2.0" xmlns:bldg="http://www.opengis.net/citygml/building/2.0" xmlns:gml="http://www.opengis.net/gml">
 <gml:boundedBy><gml:Envelope srsName="urn:ogc:def:crs:EPSG::7415" srsDimension="3"><gml:lowerCorner>0 0 0</gml:lowerCorner><gml:upperCorner>10 10 9</gml:upperCorner></gml:Envelope></gml:boundedBy>
 <core:cityObjectMember>
  <bldg:Building gml:id="b1">
   <bldg:yearOfConstruction>1931</bldg:yearOfConstruction>
   <bldg:measuredHeight>9.0</bldg:measuredHeight>
   <bldg:lod1Solid><gml:Solid><gml:exterior><gml:CompositeSurface><gml:surfaceMember><gml:Polygon><gml:exterior><gml:LinearRing><gml:posList>0 0 6 10 0 6 10 10 6 0 10 6 0 0 6</gml:posList></gml:LinearRing></gml:exterior></gml:Polygon></gml:surfaceMember></gml:CompositeSurface></gml:exterior></gml:Solid></bldg:lod1Solid>
   <bldg:boundedBy><bldg:RoofSurface><bldg:lod2MultiSurface><gml:MultiSurface><gml:surfaceMember><gml:Polygon><gml:exterior><gml:LinearRing><gml:posList>0 0 6 10 0 6 10 5 9 0 5 9 0 0 6</gml:posList></gml:LinearRing></gml:exterior></gml:Polygon></gml:surfaceMember></gml:MultiSurface></bldg:lod2MultiSurface></bldg:RoofSurface></bldg:boundedBy>
   <bldg:boundedBy><bldg:WallSurface><bldg:lod2MultiSurface><gml:MultiSurface><gml:surfaceMember><gml:Polygon><gml:exterior><gml:LinearRing><gml:pos>0 0 0</gml:pos><gml:pos>10 0 0</gml:pos><gml:pos>10 0 6</gml:pos><gml:pos>0 0 6</gml:pos><gml:pos>0 0 0</gml:pos></gml:LinearRing></gml:exterior></gml:Polygon></gml:surfaceMember></gml:MultiSurface></bldg:lod2MultiSurface></bldg:WallSurface></bldg:boundedBy>
  </bldg:Building>
 </core:cityObjectMember>
</core:CityModel>"#;

    #[test]
    fn building_lod2_with_semantics() {
        let m = parse(LOD2).unwrap();
        assert_eq!(m.crs.as_deref(), Some("EPSG:28992"));
        assert_eq!(m.objects.len(), 1);
        let b = &m.objects[0];
        assert_eq!((b.theme, b.year, b.height, b.flat), (Theme::Building, Some(1931), Some(9.0), false));
        assert_eq!(b.surfaces.len(), 2);
        assert_eq!(b.surfaces[0].0, Part::Roof);
        assert_eq!(b.surfaces[1].0, Part::Wall);
        assert_eq!(b.surfaces[0].1[0].len(), 4);
    }

    #[test]
    fn imgeo_2d_and_srs_names() {
        let xml = r#"<cit:CityModel xmlns:cit="http://www.opengis.net/citygml/2.0" xmlns:tra="http://www.opengis.net/citygml/transportation/2.0" xmlns:imgeo="http://www.geostandaarden.nl/imgeo/2.1" xmlns:gml="http://www.opengis.net/gml">
<cit:cityObjectMember><tra:TrafficArea gml:id="w1"><imgeo:identificatie><imgeo:NEN3610ID><imgeo:lokaalID>G0505.abc</imgeo:lokaalID></imgeo:NEN3610ID></imgeo:identificatie>
<imgeo:geometrie2dWegdeel><gml:Polygon srsName="urn:ogc:def:crs:EPSG::28992"><gml:exterior><gml:LinearRing><gml:posList srsDimension="2">0 0 10 0 10 10 0 10 0 0</gml:posList></gml:LinearRing></gml:exterior>
<gml:interior><gml:LinearRing><gml:posList srsDimension="2">2 2 4 2 4 4 2 2</gml:posList></gml:LinearRing></gml:interior></gml:Polygon></imgeo:geometrie2dWegdeel></tra:TrafficArea></cit:cityObjectMember></cit:CityModel>"#;
        let m = parse(xml).unwrap();
        let w = &m.objects[0];
        assert_eq!((w.theme, w.flat, w.id.as_str()), (Theme::Transport, true, "w1"));
        assert_eq!(w.surfaces[0].1.len(), 2, "outer ring and a hole");
        let epsg = |name| super::super::files::named_system(name).unwrap().map(|code| super::super::crs::without_height(&code));
        assert_eq!(epsg("http://www.opengis.net/def/crs/EPSG/0/7415").as_deref(), Some("EPSG:28992"));
        assert_eq!(epsg("EPSG:4326").as_deref(), Some("EPSG:4326"));
        assert_eq!(epsg("urn:adv:crs:ETRS89_UTM32*DE_DHHN2016_NH").as_deref(), Some("EPSG:25832"));
        assert_eq!(epsg("urn:adv:crs:DE_DHDN_3GK3*DE_DHHN92_NH").as_deref(), Some("EPSG:31467"));
        assert!(parse("<a/>").is_err());
    }

    #[test]
    #[ignore]
    fn city_files() {
        for f in std::env::var("CITY_FILES").unwrap_or_default().split(':').filter(|f| !f.is_empty()) {
            let t = std::time::Instant::now();
            let m = read_file(std::path::Path::new(f), &|_| Ok(Box::new(|_| true)), &|_| {}).unwrap();
            let mut themes = std::collections::BTreeMap::new();
            let (mut surfaces, mut points, mut years) = (0, 0, 0);
            for o in &m.objects {
                *themes.entry(format!("{:?}", o.theme)).or_insert(0) += 1;
                surfaces += o.surfaces.len();
                points += o.surfaces.iter().flat_map(|(_, r)| r.iter()).map(Vec::len).sum::<usize>();
                years += o.year.is_some() as usize;
            }
            let roofs = m.objects.iter().flat_map(|o| &o.surfaces).filter(|(p, _)| *p == Part::Roof).count();
            println!("{f}: {:?}, {} objects ({themes:?}), {surfaces} surfaces ({roofs} roofs), {points} points, {years} with year, {:.1} s", m.crs, m.objects.len(), t.elapsed().as_secs_f64());
        }
    }
}
