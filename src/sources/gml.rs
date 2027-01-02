use roxmltree::Node;
use serde_json::{json, Map, Value as Json};

use crate::gis::crs::XY;
use crate::gis::gml_curve::{self, CurveError};
use crate::lang::tr;
use crate::sources::fetch::{append_property, Repeats};
use crate::things::kinds::Shape;

pub struct Page {
    pub features: Vec<Json>,
    pub matched: Option<u64>,
    pub counted: Option<u64>,
    pub more: bool,
}

type P = Vec<f64>;

pub(super) const OTHER_GEOMETRIES: &str = "gml_other_geometries";
pub const UNREAD: &str = "gml_unread";
pub const TYPE: &str = "gml_type";
const GML: [&str; 2] = ["http://www.opengis.net/gml", "http://www.opengis.net/gml/3.2"];
const ARCS: [&str; 5] = ["Arc", "ArcString", "Circle", "ArcByCenterPoint", "CircleByCenterPoint"];

fn gml(node: Node) -> bool {
    node.tag_name().namespace().is_some_and(|ns| GML.contains(&ns))
}

fn numbers(text: &str, separator: Option<char>) -> Result<Vec<f64>, String> {
    text.split(|c: char| separator.map_or(c.is_whitespace(), |s| c == s)).map(str::trim).filter(|t| !t.is_empty())
        .map(|t| t.parse::<f64>().ok().filter(|v| v.is_finite()).ok_or_else(|| format!("{} «{t}»", tr("ongeldig coördinaatgetal", "invalid coordinate number"))))
        .collect()
}

fn dimension(node: Node) -> Option<usize> {
    node.ancestors().find_map(|n| n.attribute("srsDimension")).and_then(|d| d.trim().parse().ok()).filter(|d| *d >= 2)
}

fn text(node: Node) -> String {
    node.children().filter(|n| n.is_text()).filter_map(|n| n.text()).collect()
}

fn positions(node: Node) -> Result<Vec<P>, String> {
    let incomplete = || tr("onvolledige coördinaat", "incomplete coordinate").to_owned();
    if let Some(list) = node.descendants().find(|d| d.has_tag_name("posList")) {
        let values = numbers(&text(list), None)?;
        let d = list.attribute("count").and_then(|c| c.trim().parse::<usize>().ok()).filter(|c| *c > 0 && values.len() % c == 0).map(|c| values.len() / c)
            .or_else(|| dimension(list)).unwrap_or(2);
        if d < 2 || values.len() % d != 0 {
            return Err(incomplete());
        }
        return Ok(values.chunks_exact(d).map(|c| c[..d.min(3)].to_vec()).collect());
    }
    let mut out = Vec::new();
    for pos in node.descendants().filter(|d| d.has_tag_name("pos")) {
        let values = numbers(&text(pos), None)?;
        if values.len() < 2 || dimension(pos).is_some_and(|d| d != values.len()) {
            return Err(incomplete());
        }
        out.push(values[..values.len().min(3)].to_vec());
    }
    if out.is_empty() {
        for c in node.descendants().filter(|d| d.has_tag_name("coordinates")) {
            let separator = c.attribute("cs").and_then(|s| s.chars().next()).unwrap_or(',');
            let tuples = c.attribute("ts").and_then(|s| s.chars().next());
            let body = text(c);
            let parts: Vec<&str> = match tuples {
                Some(t) if !t.is_whitespace() => body.split(t).collect(),
                _ => body.split_whitespace().collect(),
            };
            for tuple in parts.into_iter().filter(|t| !t.trim().is_empty()) {
                let values = numbers(tuple, Some(separator))?;
                if values.len() < 2 {
                    return Err(incomplete());
                }
                out.push(values[..values.len().min(3)].to_vec());
            }
        }
    }
    if out.is_empty() {
        for c in node.descendants().filter(|d| d.has_tag_name("coord")) {
            let at = |axis: &str| c.children().find(|n| n.has_tag_name(axis)).and_then(|n| n.text()).and_then(|t| t.trim().parse::<f64>().ok());
            let mut p = vec![at("X").ok_or_else(incomplete)?, at("Y").ok_or_else(incomplete)?];
            p.extend(at("Z"));
            out.push(p);
        }
    }
    Ok(out)
}

fn has_arcs(node: Node) -> bool {
    node.descendants().any(|d| ARCS.contains(&d.tag_name().name()))
}

fn along(control: &[P], at: XY) -> Option<f64> {
    if control.iter().any(|p| p.len() < 3) {
        return None;
    }
    let mut best = (f64::INFINITY, control.first()?[2]);
    for pair in control.windows(2) {
        let (a, b) = (&pair[0], &pair[1]);
        let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
        let span = dx * dx + dy * dy;
        let t = if span > 0.0 { (((at[0] - a[0]) * dx + (at[1] - a[1]) * dy) / span).clamp(0.0, 1.0) } else { 0.0 };
        let gap = (a[0] + t * dx - at[0]).hypot(a[1] + t * dy - at[1]);
        if gap < best.0 {
            best = (gap, a[2] + t * (b[2] - a[2]));
        }
    }
    Some(best.1)
}

struct Reader<'a, 'i, 'm> {
    ids: std::collections::HashMap<&'a str, Node<'a, 'i>>,
    metres: &'m dyn Fn() -> Result<bool, String>,
}

impl<'a, 'i> Reader<'a, 'i, '_> {
    fn line(&self, node: Node<'a, 'i>) -> Result<Vec<P>, String> {
        if !has_arcs(node) && node.descendants().all(|d| d.attribute(("http://www.w3.org/1999/xlink", "href")).is_none()) {
            return positions(node);
        }
        let control = positions(node)?;
        let resolve = |href: &str| -> Result<Node<'a, 'i>, CurveError> {
            href.strip_prefix('#').and_then(|id| self.ids.get(id).copied())
                .ok_or_else(|| CurveError::Invalid(format!("{} «{href}»", tr("verwijzing naar een onbekende geometrie", "reference to an unknown geometry"))))
        };
        let flat = |n: Node<'a, 'i>| -> Result<Vec<XY>, CurveError> { positions(n).map(|p| p.iter().map(|p| [p[0], p[1]]).collect()).map_err(CurveError::Invalid) };
        let drawn = gml_curve::curve(node, &flat, &resolve, self.metres).map_err(|e: CurveError| e.to_string())?;
        Ok(drawn.into_iter().map(|p| match along(&control, p) {
            Some(z) => vec![p[0], p[1], z],
            None => vec![p[0], p[1]],
        }).collect())
    }

    fn rings(&self, node: Node<'a, 'i>) -> Result<Vec<Vec<P>>, String> {
        let boundary = |n: &Node| matches!(n.tag_name().name(), "exterior" | "interior" | "outerBoundaryIs" | "innerBoundaryIs");
        let mut rings = Vec::new();
        for b in node.descendants().filter(boundary) {
            let ring = b.children().find(|n| n.is_element()).ok_or_else(|| tr("rand zonder ring", "boundary without ring").to_owned())?;
            let mut points = self.line(ring)?;
            if points.first() != points.last() {
                if let Some(first) = points.first().cloned() {
                    points.push(first);
                }
            }
            if points.len() < 4 {
                return Err(tr("ring met te weinig punten", "ring with too few points").into());
            }
            let outer = matches!(b.tag_name().name(), "exterior" | "outerBoundaryIs");
            if outer { rings.insert(0, points) } else { rings.push(points) }
        }
        Ok(rings)
    }

    fn polygons(&self, node: Node<'a, 'i>) -> Result<Vec<Vec<Vec<P>>>, String> {
        let patches: Vec<Node> = node.descendants().filter(|d| matches!(d.tag_name().name(), "Polygon" | "PolygonPatch") && gml(*d)).collect();
        if patches.is_empty() {
            return Ok(vec![self.rings(node)?]);
        }
        patches.into_iter().map(|p| self.rings(p)).collect()
    }

    fn geometry(&self, node: Node<'a, 'i>) -> Result<Json, String> {
        let name = node.tag_name().name();
        let coordinates = |p: &P| json!(p);
        let members = || node.children().filter(|c| c.is_element()).flat_map(|m| m.children().filter(|c| c.is_element())).collect::<Vec<_>>();
        Ok(match name {
            "Point" => {
                let p = positions(node)?;
                let [one] = p.as_slice() else { return Err(tr("punt zonder één coördinaat", "point without one coordinate").into()) };
                json!({"type": "Point", "coordinates": coordinates(one)})
            }
            "LineString" | "Curve" | "CompositeCurve" | "OrientableCurve" | "LineStringSegment" => {
                json!({"type": "LineString", "coordinates": self.line(node)?})
            }
            "Polygon" | "PolygonPatch" => json!({"type": "Polygon", "coordinates": self.rings(node)?}),
            "Surface" | "CompositeSurface" | "PolyhedralSurface" | "TriangulatedSurface" | "MultiSurface" | "MultiPolygon" => {
                let polygons = self.polygons(node)?;
                if polygons.len() == 1 && !name.starts_with("Multi") {
                    json!({"type": "Polygon", "coordinates": polygons[0]})
                } else {
                    json!({"type": "MultiPolygon", "coordinates": polygons})
                }
            }
            "MultiPoint" => {
                let points: Vec<Json> = members().into_iter().map(|m| positions(m).map(|p| p.first().map(coordinates).unwrap_or(Json::Null))).collect::<Result<_, _>>()?;
                json!({"type": "MultiPoint", "coordinates": points})
            }
            "MultiCurve" | "MultiLineString" => {
                let lines: Vec<Vec<P>> = members().into_iter().map(|m| self.line(m)).collect::<Result<_, _>>()?;
                json!({"type": "MultiLineString", "coordinates": lines})
            }
            "MultiGeometry" => {
                let parts: Vec<Json> = members().into_iter().map(|m| self.geometry(m)).collect::<Result<_, _>>()?;
                json!({"type": "GeometryCollection", "geometries": parts})
            }
            "Envelope" => {
                let corner = |tag: &str| node.children().find(|c| c.has_tag_name(tag)).map(|c| numbers(&text(c), None)).transpose();
                let (Some(lo), Some(hi)) = (corner("lowerCorner")?, corner("upperCorner")?) else { return Err(tr("envelope zonder hoeken", "envelope without corners").into()) };
                if lo.len() < 2 || hi.len() < 2 {
                    return Err(tr("envelope zonder hoeken", "envelope without corners").into());
                }
                json!({"type": "Polygon", "coordinates": [[[lo[0], lo[1]], [hi[0], lo[1]], [hi[0], hi[1]], [lo[0], hi[1]], [lo[0], lo[1]]]]})
            }
            other => return Err(format!("{} {other}", tr("geometrie die niet gelezen kan worden:", "geometry that cannot be read:"))),
        })
    }
}

fn holds_features(node: Node) -> bool {
    gml(node) && matches!(node.tag_name().name(), "FeatureCollection" | "featureMember" | "featureMembers")
}

fn is_geometry(node: Node) -> bool {
    node.is_element() && gml(node) && !holds_features(node) && node.tag_name().name() != "Null"
}

struct Found<'a, 'i> {
    shape: Node<'a, 'i>,
    path: Vec<&'a str>,
}

fn found<'a, 'i>(property: Node<'a, 'i>, above: &[&'a str], into: &mut Vec<Found<'a, 'i>>) {
    let path = [above, &[property.tag_name().name()]].concat();
    match property.children().find(|c| is_geometry(*c)) {
        Some(shape) => into.push(Found { shape, path }),
        None => property.children().filter(|c| c.is_element() && (!gml(*c) || holds_features(*c))).for_each(|c| found(c, &path, into)),
    }
}

fn bounds_or_name(property: Node) -> bool {
    gml(property) && matches!(property.tag_name().name(), "boundedBy" | "name" | "description" | "identifier")
}

fn is_the_reference(shape: Node) -> bool {
    let holder = shape.parent().and_then(|property| property.parent());
    holder.is_some_and(|h| h.children().any(|c| c.tag_name().name() == "referenceGeometry" && text(c).trim() == "true"))
}

fn parts_of_one_shape<'a, 'i>(shapes: &[Found<'a, 'i>], wanted: Option<Shape>) -> Vec<Node<'a, 'i>> {
    let shape_of = |f: &Found| shape_named(f.shape.tag_name().name());
    let Some(first) = shapes.iter().find(|f| wanted.is_some() && shape_of(f) == wanted).or(shapes.first()) else { return Vec::new() };
    match shape_of(first) {
        Some(Shape::Line | Shape::Area) => {
            let together: Vec<Node> = shapes.iter().filter(|f| f.path == first.path && shape_of(f) == shape_of(first)).map(|f| f.shape).collect();
            together.iter().copied().find(|s| is_the_reference(*s)).map_or(together, |reference| vec![reference])
        }
        _ => vec![first.shape],
    }
}

fn joined(mut parts: Vec<Json>) -> Json {
    if parts.len() == 1 {
        return parts.remove(0);
    }
    let area = parts.iter().any(|p| p["type"].as_str().is_some_and(|t| t.ends_with("Polygon")));
    let coordinates: Vec<Json> = parts.into_iter().flat_map(|mut part| {
        let several = part["type"].as_str().is_some_and(|t| t.starts_with("Multi"));
        match part["coordinates"].take() {
            Json::Array(members) if several => members,
            one => vec![one],
        }
    }).collect();
    json!({"type": if area { "MultiPolygon" } else { "MultiLineString" }, "coordinates": coordinates})
}

fn flatten(node: Node, at: String, into: &mut Map<String, Json>, shapes: &[Node], repeats: Option<Repeats>) {
    let xsi = "http://www.w3.org/2001/XMLSchema-instance";
    let nil = node.attribute((xsi, "nil")) == Some("true");
    if nil && repeats.is_none() { into.insert(at.clone(), Json::Null); }
    for attribute in node.attributes() {
        let name = attribute.name();
        if attribute.namespace() != Some(xsi) && name != "id" && name != "fid" {
            append_property(into, format!("{at}@{name}"), Json::String(attribute.value().to_owned()), repeats);
        }
    }
    let mut elements = node.children().filter(|c| c.is_element() && (repeats.is_some() || !shapes.contains(c))).peekable();
    if elements.peek().is_none() {
        let value = text(node).trim().to_owned();
        if !value.is_empty() || !into.contains_key(&at) {
            append_property(into, at, if value.is_empty() && nil { Json::Null } else { Json::String(value) }, repeats);
        }
    } else {
        for child in elements.filter(|c| repeats.is_none() || !is_geometry(*c)) {
            flatten(child, format!("{at}.{}", child.tag_name().name()), into, shapes, repeats);
        }
    }
}

pub fn shape_named(name: &str) -> Option<Shape> {
    let name = name.trim_start_matches("Multi").trim_start_matches("Composite");
    match name {
        n if n.starts_with("Point") => Some(Shape::Point),
        n if n.starts_with("Curve") || n.starts_with("LineString") || n.starts_with("Orientable") => Some(Shape::Line),
        n if n.starts_with("Surface") || n.starts_with("Polygon") || n.starts_with("Polyhedral") || n.starts_with("Triangulated") => Some(Shape::Area),
        _ => None,
    }
}

fn feature(node: Node, reader: &Reader, wanted: Option<Shape>, repeats: Option<Repeats>) -> Json {
    let id = node.attributes().find(|a| a.name() == "id" && a.namespace().is_some_and(|ns| GML.contains(&ns))).or_else(|| node.attributes().find(|a| a.name() == "fid")).map(|a| a.value().to_owned());
    let mut properties = Map::new();
    let mut shapes = Vec::new();
    node.children().filter(|c| c.is_element() && !bounds_or_name(*c)).for_each(|c| found(c, &[], &mut shapes));
    let parts = parts_of_one_shape(&shapes, wanted);
    let geometry = match parts.iter().map(|part| reader.geometry(*part)).collect::<Result<Vec<_>, _>>() {
        Ok(read) if read.is_empty() => Json::Null,
        Ok(read) => joined(read),
        Err(e) => {
            properties.insert(UNREAD.into(), Json::String(e));
            Json::Null
        }
    };
    for property in node.children().filter(|c| c.is_element()) {
        let name = property.tag_name().name().to_owned();
        if bounds_or_name(property) {
            if name != "boundedBy" {
                append_property(&mut properties, format!("gml_{name}"), Json::String(text(property).trim().to_owned()), repeats);
            }
            continue;
        }
        if repeats.is_none() {
            let mut within = Vec::new();
            found(property, &[], &mut within);
            let holds_the_shape = within.iter().any(|f| parts.contains(&f.shape));
            if !within.is_empty() && (!holds_the_shape || property.children().any(is_geometry)) { continue; }
        }
        flatten(property, name, &mut properties, &parts, repeats);
    }
    let others = shapes.len() - parts.len();
    if others > 0 {
        properties.insert(OTHER_GEOMETRIES.into(), json!(others));
    }
    let mut out = json!({"type": "Feature", "geometry": geometry, "properties": properties});
    if let Some(id) = id {
        out["id"] = Json::String(id);
    }
    out
}

fn count(root: Node, name: &str) -> Option<u64> {
    root.attribute(name).and_then(|n| n.trim().parse().ok())
}

pub fn read(text: &str, metres: &dyn Fn() -> Result<bool, String>, wanted: Option<Shape>) -> Result<Page, String> {
    read_columns(text, metres, wanted, None)
}

pub(super) fn read_columns(text: &str, metres: &dyn Fn() -> Result<bool, String>, wanted: Option<Shape>, repeats: Option<Repeats>) -> Result<Page, String> {
    let doc = crate::xmldoc::parse(text, false).map_err(|e| format!("GML: {e}"))?;
    let root = doc.root_element();
    if root.tag_name().name().contains("Exception") {
        return Err(crate::gis::http::service_error(text).unwrap_or_else(|| tr("de server gaf een foutmelding", "the server answered with an error").into()));
    }
    let ids = doc.descendants().filter(|n| n.is_element())
        .filter_map(|n| n.attributes().find(|a| a.name() == "id" && a.namespace().is_some_and(|ns| GML.contains(&ns))).map(|a| (a.value(), n)))
        .collect();
    let reader = Reader { ids, metres };
    let mut members: Vec<Node> = Vec::new();
    for m in root.children().filter(|c| c.is_element()) {
        match m.tag_name().name() {
            "featureMember" | "member" | "featureMembers" => members.extend(m.children().filter(|c| c.is_element())),
            _ => {}
        }
    }
    let nested: Vec<Node> = members.iter().filter(|m| m.tag_name().name() == "FeatureCollection").flat_map(|c| {
        c.children().filter(|m| m.is_element() && matches!(m.tag_name().name(), "featureMember" | "member" | "featureMembers")).flat_map(|m| m.children().filter(|c| c.is_element())).collect::<Vec<_>>()
    }).collect();
    members.retain(|m| m.tag_name().name() != "FeatureCollection");
    members.extend(nested);
    let mixed = members.iter().any(|m| m.tag_name().name() != members[0].tag_name().name());
    Ok(Page {
        features: members.into_iter().map(|m| {
            let mut read = feature(m, &reader, wanted, repeats);
            if mixed {
                read["properties"][TYPE] = Json::String(m.tag_name().name().to_owned());
            }
            read
        }).collect(),
        matched: count(root, "numberMatched"),
        counted: count(root, "numberReturned").or_else(|| count(root, "numberOfFeatures")),
        more: root.attribute("next").is_some_and(|next| !next.trim().is_empty()),
    })
}
