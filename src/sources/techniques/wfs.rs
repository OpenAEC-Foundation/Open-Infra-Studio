use std::collections::BTreeSet;

use roxmltree::Node;
use serde_json::Value as Json;

use super::file;
use crate::gis::crs::{self, Transformer};
use crate::gis::{globe, http};
use crate::gis::site::envelope;
use crate::lang::tr;
use crate::sources::fetch::{Answer, Area, End, Fault, Field, Offered, Part, Server, Session, Technique, askable, may_be_cut_off, with_one_for_any};
use crate::sources::form::{self, AxisOrder, Filter, Op};
use crate::sources::{gml, meaning};
use crate::things::kinds::Shape;

pub struct Reader;

const OURS: &[&str] = &["service", "request", "version", "acceptversions", "typename", "typenames", "srsname", "bbox", "outputformat", "count", "maxfeatures", "startindex", "resulttype", "sortby", "filter", "propertyname", "namespaces", "namespace", "f"];

#[derive(Default)]
struct Caps {
    version: String,
    formats: Vec<String>,
    paging: Option<bool>,
    sorting: bool,
    count_default: Option<u64>,
    types: Vec<Type>,
    said: String,
}

#[derive(Clone, Default)]
struct Type {
    name: String,
    title: String,
    description: String,
    crs: Vec<String>,
    formats: Vec<String>,
    lonlat: Option<[f64; 4]>,
    said: String,
    space: Option<Space>,
}

#[derive(Clone)]
struct Space {
    prefix: String,
    uri: String,
}

fn space_of(feature_type: Node) -> Option<Space> {
    let name = children(feature_type, "Name").next()?;
    let (prefix, _) = name.text()?.trim().split_once(':')?;
    name.lookup_namespace_uri(Some(prefix)).map(|uri| Space { prefix: prefix.to_owned(), uri: uri.to_owned() })
}

#[derive(Default)]
struct Schema {
    geometries: Vec<(String, Option<Shape>)>,
    fields: Vec<Field>,
    said: String,
}

struct Frame {
    srs: String,
    code: String,
    north_first: bool,
}

struct Features<'a> {
    server: &'a Server<'a>,
    version: String,
    type_name: String,
    stored: Option<String>,
    answer: Frame,
    area_north_first: bool,
    area_without_crs: bool,
    format: Option<String>,
    by_own_id: bool,
    filter: Option<(Vec<&'a Filter>, String)>,
    sort: Option<String>,
    paging: bool,
    page: u64,
    count_default: Option<u64>,
    fields: Option<BTreeSet<String>>,
    numbers: BTreeSet<String>,
    metres: Box<dyn Fn() -> Result<bool, String>>,
    counts: bool,
    table: bool,
    settled: bool,
    own_order: Option<Option<bool>>,
    reach: Option<[f64; 4]>,
    listed: Vec<String>,
    space: Option<Space>,
    tells_its_space: bool,
}

fn endpoint(address: &str) -> Option<(String, Option<String>)> {
    let (path, query) = address.split_once('?').unwrap_or((address, ""));
    let pairs: Vec<(String, String)> = query.split('&').filter(|kv| !kv.is_empty()).map(|kv| {
        let (k, v) = kv.split_once('=').unwrap_or((kv, ""));
        (k.to_ascii_lowercase(), crate::sources::recognise::decoded(v))
    }).collect();
    let said = pairs.iter().any(|(k, v)| k == "service" && v.eq_ignore_ascii_case("wfs"));
    let last = path.trim_end_matches('/').rsplit('/').next().unwrap_or_default().to_ascii_lowercase();
    if !said && !(last == "wfs" || last.ends_with("wfsserver") || last.ends_with("_wfs") || last.ends_with("-wfs")) {
        return None;
    }
    Some((bare(address), pairs.iter().find(|(k, _)| k == "typename" || k == "typenames").map(|(_, v)| v.split(',').next().unwrap_or_default().to_owned()).filter(|v| !v.is_empty())))
}

fn bare(address: &str) -> String {
    let (path, query) = address.split_once('?').unwrap_or((address, ""));
    let kept: Vec<&str> = query.split('&').filter(|kv| !kv.is_empty() && !OURS.contains(&kv.split('=').next().unwrap_or_default().to_ascii_lowercase().as_str())).collect();
    http::with_params(&if kept.is_empty() { path.trim_end_matches('/').to_owned() } else { format!("{path}?{}", kept.join("&")) }, &[("SERVICE", "WFS".into())])
}

fn local(name: &str) -> &str {
    name.rsplit(':').next().unwrap_or(name)
}

fn children<'a, 'i>(node: Node<'a, 'i>, name: &'a str) -> impl Iterator<Item = Node<'a, 'i>> {
    node.children().filter(move |c| c.is_element() && c.tag_name().name() == name)
}

fn child_text(node: Node, name: &str) -> String {
    children(node, name).next().map(|c| words(c)).unwrap_or_default()
}

fn words(node: Node) -> String {
    node.descendants().filter(|n| n.is_text()).filter_map(|n| n.text()).map(str::trim).filter(|t| !t.is_empty()).collect::<Vec<_>>().join(" ")
}

fn corner(node: Node, name: &str) -> Option<[f64; 2]> {
    let values: Vec<f64> = child_text(node, name).split_whitespace().filter_map(|v| v.parse().ok()).collect();
    (values.len() >= 2).then(|| [values[0], values[1]])
}

fn constraint(within: Node, name: &str) -> Option<String> {
    within.descendants().find(|n| n.tag_name().name() == "Constraint" && n.attribute("name") == Some(name)).map(|c| child_text(c, "DefaultValue"))
}

fn parse_caps(text: &str) -> Result<Caps, String> {
    let doc = crate::xmldoc::parse(text, false).map_err(|e| format!("WFS: {e}"))?;
    let root = doc.root_element();
    if !root.tag_name().name().ends_with("WFS_Capabilities") {
        return Err(http::service_error(text).unwrap_or_else(|| format!("{} {}", tr("geen WFS-capabilities maar", "no WFS capabilities but"), root.tag_name().name())));
    }
    let version = root.attribute("version").unwrap_or("2.0.0").to_owned();
    let mut caps = Caps { version, ..Caps::default() };
    if let Some(ops) = children(root, "OperationsMetadata").next() {
        let truth = |v: Option<String>| v.map(|v| v.eq_ignore_ascii_case("true"));
        caps.paging = truth(constraint(ops, "ImplementsResultPaging"));
        caps.count_default = constraint(ops, "CountDefault").and_then(|v| v.trim().parse().ok());
        for op in children(ops, "Operation").filter(|o| o.attribute("name") == Some("GetFeature")) {
            for p in op.descendants().filter(|p| p.tag_name().name() == "Parameter" && p.attribute("name").is_some_and(|n| n.eq_ignore_ascii_case("outputFormat"))) {
                caps.formats.extend(p.descendants().filter(|v| v.tag_name().name() == "Value").map(words));
            }
            caps.count_default = caps.count_default.or_else(|| constraint(op, "CountDefault").and_then(|v| v.trim().parse().ok()));
        }
    }
    for request in root.descendants().filter(|n| n.tag_name().name() == "GetFeature" && n.parent().is_some_and(|p| p.tag_name().name() == "Request")) {
        caps.formats.extend(request.descendants().filter(|n| n.tag_name().name() == "ResultFormat").flat_map(|r| r.children().filter(|c| c.is_element()).map(|c| c.tag_name().name().to_owned())));
    }
    caps.sorting = root.descendants().any(|n| n.tag_name().name() == "Constraint" && n.attribute("name") == Some("ImplementsSorting") && child_text(n, "DefaultValue").eq_ignore_ascii_case("true"));
    caps.said = ["ServiceIdentification", "Service", "ServiceProvider"].iter().filter_map(|n| children(root, n).next()).map(words).collect::<Vec<_>>().join("\n");
    for ft in children(root, "FeatureTypeList").flat_map(|l| children(l, "FeatureType")) {
        let name = child_text(ft, "Name");
        if name.is_empty() {
            continue;
        }
        let mut crs: Vec<String> = Vec::new();
        for c in ft.children().filter(|c| c.is_element() && ["DefaultCRS", "DefaultSRS", "SRS", "OtherCRS", "OtherSRS"].contains(&c.tag_name().name())) {
            let code = words(c);
            if !code.is_empty() && !crs.contains(&code) {
                crs.push(code);
            }
        }
        let lonlat = children(ft, "WGS84BoundingBox").next().and_then(|b| Some({
            let (lo, hi) = (corner(b, "LowerCorner")?, corner(b, "UpperCorner")?);
            [lo[0], lo[1], hi[0], hi[1]]
        })).or_else(|| children(ft, "LatLongBoundingBox").next().and_then(|b| {
            let v = |k: &str| b.attribute(k).and_then(|v| v.trim().parse::<f64>().ok());
            Some([v("minx")?, v("miny")?, v("maxx")?, v("maxy")?])
        }));
        caps.types.push(Type {
            title: child_text(ft, "Title"),
            description: child_text(ft, "Abstract"),
            crs,
            formats: children(ft, "OutputFormats").flat_map(|o| children(o, "Format")).map(words).collect(),
            lonlat,
            said: words(ft),
            space: space_of(ft),
            name,
        });
    }
    Ok(caps)
}

fn capabilities(server: &Server) -> Result<Caps, Fault> {
    let answered = |version: (&str, &str)| -> Result<Caps, Fault> {
        let url = http::with_params(&server.form.url, &[("SERVICE", "WFS".into()), ("REQUEST", "GetCapabilities".into()), (version.0, version.1.into())]);
        parse_caps(&http::decode_text(server.get(&url)?.body)).map_err(Fault::Failed)
    };
    let first = answered(("ACCEPTVERSIONS", "2.0.0,1.1.0,1.0.0")).or_else(|refused| match refused {
        Fault::Failed(_) | Fault::Refused(_) | Fault::Answered { status: 400..=499, .. } => answered(("VERSION", "2.0.0")).map_err(|_| refused),
        other => Err(other),
    })?;
    if !first.version.starts_with("1.0") {
        return Ok(first);
    }
    Ok(answered(("VERSION", "1.1.0")).ok().filter(|newer| !newer.version.starts_with("1.0")).unwrap_or(first))
}

fn kind_of<'c>(caps: &'c Caps, name: &str) -> Result<&'c Type, String> {
    caps.types.iter().find(|t| t.name == name).or_else(|| caps.types.iter().find(|t| local(&t.name) == local(name)))
        .ok_or_else(|| format!("{name} · {} {}", tr("geen laag van deze WFS; hij biedt", "not a layer of this WFS; it offers"), caps.types.iter().take(30).map(|t| t.name.as_str()).collect::<Vec<_>>().join(", ")))
}

fn type_param(version: &str) -> &'static str {
    if version.starts_with('2') { "TYPENAMES" } else { "TYPENAME" }
}

fn numeric(kind: &str) -> bool {
    matches!(local(kind), "int" | "integer" | "long" | "short" | "byte" | "decimal" | "double" | "float" | "nonNegativeInteger" | "positiveInteger" | "negativeInteger" | "nonPositiveInteger" | "unsignedInt" | "unsignedLong" | "unsignedShort")
}

fn parse_schema(text: &str, name: &str) -> Result<Schema, String> {
    let doc = crate::xmldoc::parse(text, false).map_err(|e| format!("XSD: {e}"))?;
    let root = doc.root_element();
    let top = children(root, "element").find(|e| e.attribute("name") == Some(local(name)));
    let complex = top.and_then(|e| e.children().find(|c| c.tag_name().name() == "complexType"))
        .or_else(|| {
            let wanted = top.and_then(|e| e.attribute("type")).map(local)?;
            children(root, "complexType").find(|c| c.attribute("name") == Some(wanted))
        })
        .or_else(|| children(root, "complexType").next())
        .ok_or_else(|| tr("de beschrijving van de laag noemt geen velden", "the layer's description names no fields").to_owned())?;
    let mut schema = Schema { said: words(root), ..Schema::default() };
    for element in complex.descendants().filter(|e| e.tag_name().name() == "element") {
        let Some(field) = element.attribute("name") else { continue };
        let kind = element.attribute("type").unwrap_or_default();
        if kind.contains("PropertyType") && (kind.starts_with("gml:") || ["Geometry", "Point", "Curve", "Surface", "Polygon", "LineString", "MultiPoint", "MultiCurve", "MultiSurface", "MultiPolygon", "MultiLineString", "MultiGeometry", "Solid"].iter().any(|g| local(kind).starts_with(g))) {
            schema.geometries.push((field.to_owned(), gml::shape_named(local(kind))));
            continue;
        }
        let restriction = element.descendants().find(|d| d.tag_name().name() == "restriction");
        let base = restriction.and_then(|r| r.attribute("base")).unwrap_or(kind);
        schema.fields.push(Field {
            name: field.to_owned(),
            alias: None,
            description: element.descendants().find(|d| d.tag_name().name() == "documentation").map(words).filter(|d| !d.is_empty()),
            number: numeric(base),
            labels: restriction.into_iter().flat_map(|r| children(r, "enumeration"))
                .filter_map(|e| Some((e.attribute("value")?.to_owned(), e.descendants().find(|d| d.tag_name().name() == "documentation").map(words).filter(|d| !d.is_empty())?))).collect(),
            values: restriction.into_iter().flat_map(|r| children(r, "enumeration")).filter_map(|e| e.attribute("value")).map(str::to_owned).collect(),
            date: matches!(local(base), "date" | "dateTime"),
        });
    }
    Ok(schema)
}

impl Schema {
    fn geometry(&self, wanted: Option<Shape>) -> Option<&String> {
        self.geometry_shaped(wanted).or(self.geometries.first().map(|(name, _)| name))
    }

    fn geometry_shaped(&self, wanted: Option<Shape>) -> Option<&String> {
        self.geometries.iter().find(|(_, shape)| wanted.is_some() && *shape == wanted).map(|(name, _)| name)
    }

    fn geometry_to_search(&self, wanted: Option<Shape>, filtered: bool) -> Option<&String> {
        if filtered {
            return self.geometry(wanted);
        }
        self.geometry_shaped(wanted).filter(|_| self.geometries.len() > 1)
    }
}

fn schema(server: &Server, version: &str, name: &str) -> Result<Schema, Fault> {
    Ok(parse_schema(&schema_text(server, version, name)?, name)?)
}

fn schema_text(server: &Server, version: &str, name: &str) -> Result<String, Fault> {
    let url = http::with_params(&server.form.url, &[("SERVICE", "WFS".into()), ("VERSION", version.to_owned()), ("REQUEST", "DescribeFeatureType".into()), ("TYPENAME", name.to_owned())]);
    let text = http::decode_text(server.data(server.get(&url)?)?.body);
    let is_a_schema = crate::xmldoc::parse(&text, false).is_ok_and(|doc| doc.root_element().tag_name().name() == "schema");
    if is_a_schema {
        return Ok(text);
    }
    Err(Fault::Failed(http::service_error(&text).unwrap_or_else(|| tr("de server gaf geen leesbare beschrijving van de velden", "the server gave no readable description of the fields").to_owned())))
}

pub(crate) fn geojson_format(formats: &[String]) -> Option<String> {
    let lower = |f: &String| f.to_ascii_lowercase();
    ["application/json", "application/geo+json", "application/vnd.geo+json"].iter().find_map(|want| formats.iter().find(|f| lower(f) == *want))
        .or_else(|| formats.iter().find(|f| lower(f).contains("geojson") || lower(f).contains("geo+json")))
        .or_else(|| formats.iter().find(|f| lower(f).contains("json")))
        .cloned()
}

fn written_like(listed: &str, want: &str) -> Option<String> {
    let number = crs::normalize(want).strip_prefix("EPSG:")?.to_owned();
    let before = listed.trim_end_matches(|c: char| c.is_ascii_digit());
    (before.len() < listed.len() && crs::normalize(listed).starts_with("EPSG:")).then(|| format!("{before}{number}"))
}

fn not_delivered(want: &str, listed: &[String]) -> String {
    format!("{want} · {} {}", tr("levert deze WFS-laag niet; hij biedt", "is not delivered by this WFS layer; it offers"), listed.join(", "))
}

pub(crate) fn names_axis_order(srs: &str) -> bool {
    let srs = srs.trim().to_ascii_lowercase();
    srs.starts_with("urn:") || srs.contains("opengis.net/def/crs/")
}

fn escaped(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

fn literal(value: &Json) -> String {
    escaped(&match value {
        Json::String(s) => s.clone(),
        other => other.to_string(),
    })
}

struct Fes {
    fes: &'static str,
    gml: &'static str,
    reference: &'static str,
    space: Option<Space>,
}

impl Fes {
    fn of(version: &str) -> Option<Fes> {
        match version {
            v if v.starts_with('2') => Some(Fes { fes: "http://www.opengis.net/fes/2.0", gml: "http://www.opengis.net/gml/3.2", reference: "ValueReference", space: None }),
            v if v.starts_with("1.1") => Some(Fes { fes: "http://www.opengis.net/ogc", gml: "http://www.opengis.net/gml", reference: "PropertyName", space: None }),
            _ => None,
        }
    }

    fn called(&self, field: &str) -> String {
        match &self.space {
            Some(space) if !field.contains([':', '/']) => format!("{}:{}", space.prefix, escaped(field)),
            _ => escaped(field),
        }
    }

    fn compare(&self, op: &str, field: &str, value: &Json) -> String {
        format!("<f:{op}><f:{r}>{}</f:{r}><f:Literal>{}</f:Literal></f:{op}>", self.called(field), literal(value), r = self.reference)
    }

    fn condition(&self, filter: &Filter) -> Option<String> {
        let value = filter.value.clone().unwrap_or(Json::Null);
        let null = format!("<f:PropertyIsNull><f:{r}>{}</f:{r}></f:PropertyIsNull>", self.called(&filter.field), r = self.reference);
        let any_of = |each: Vec<String>| if each.len() == 1 { each[0].clone() } else { format!("<f:Or>{}</f:Or>", each.concat()) };
        Some(match filter.op {
            Op::Equal => self.compare("PropertyIsEqualTo", &filter.field, &value),
            Op::NotEqual => format!("<f:Or>{}{null}</f:Or>", self.compare("PropertyIsNotEqualTo", &filter.field, &value)),
            Op::Less => self.compare("PropertyIsLessThan", &filter.field, &value),
            Op::Greater => self.compare("PropertyIsGreaterThan", &filter.field, &value),
            Op::In => any_of(filter.accepted().map(|v| self.compare("PropertyIsEqualTo", &filter.field, v)).chain(filter.accepts_null().then(|| null.clone())).collect()),
            Op::Null => null,
            Op::NotNull => format!("<f:Not>{null}</f:Not>"),
            Op::StartsWith => any_of(filter.beginnings().into_iter().map(|b| format!(
                "<f:PropertyIsLike wildCard=\"*\" singleChar=\"#\" escapeChar=\"!\"><f:{r}>{}</f:{r}><f:Literal>{}*</f:Literal></f:PropertyIsLike>",
                self.called(&filter.field), escaped(&with_one_for_any(b, &['*', '#', '!'], '#')), r = self.reference)).collect()),
            Op::NotStartsWith | Op::EndsWith => return None,
        })
    }

    fn filter(&self, filters: &[&Filter], area: Option<(&str, [f64; 4], &str)>) -> String {
        let mut parts: Vec<String> = filters.iter().filter_map(|f| self.condition(f)).collect();
        if let Some((geometry, b, srs)) = area {
            parts.insert(0, format!("<f:BBOX><f:{r}>{}</f:{r}><g:Envelope srsName=\"{}\"><g:lowerCorner>{} {}</g:lowerCorner><g:upperCorner>{} {}</g:upperCorner></g:Envelope></f:BBOX>",
                self.called(geometry), escaped(srs), b[0], b[1], b[2], b[3], r = self.reference));
        }
        let body = if parts.len() == 1 { parts.remove(0) } else { format!("<f:And>{}</f:And>", parts.concat()) };
        let space = self.space.as_ref().map(|space| format!(" xmlns:{}=\"{}\"", space.prefix, escaped(&space.uri))).unwrap_or_default();
        format!("<f:Filter xmlns:f=\"{}\" xmlns:g=\"{}\"{space}>{body}</f:Filter>", self.fes, self.gml)
    }
}

const JUDGED: u64 = 20;

const WORLD: [f64; 4] = [-180.0, -90.0, 180.0, 90.0];

fn swapped(b: [f64; 4]) -> [f64; 4] {
    [b[1], b[0], b[3], b[2]]
}

pub(crate) fn widened(b: [f64; 4]) -> [f64; 4] {
    let m = (b[2] - b[0]).max(b[3] - b[1]) * 0.01;
    [b[0] - m, b[1] - m, b[2] + m, b[3] + m]
}

pub(crate) fn read_north_first(features: &[Json], within: [f64; 4]) -> Option<bool> {
    let mut read = features.iter().filter_map(|f| {
        let extent = file::bounds(&f["geometry"])?;
        let (as_sent, turned) = (file::meets(Some(extent), within), file::meets(Some(swapped(extent)), within));
        (as_sent != turned).then_some(turned)
    });
    let first = read.next()?;
    read.all(|other| other == first).then_some(first)
}

fn reach(server: &Server, layer: Option<[f64; 4]>, code: &str) -> Option<[f64; 4]> {
    let form = server.form.coverage.as_ref().map(|c| c.bbox);
    let lonlat = layer.zip(form).and_then(|(a, b)| globe::around(globe::shared(a, b))).or(form).or(layer).or(crs::is_geographic(code).then_some(WORLD))?;
    envelope(if crs::is_geographic(code) { globe::span(lonlat) } else { globe::unrolled(lonlat) }, &Transformer::new("EPSG:4326", code).ok()?).ok()
}

fn lies_in_its_system(b: [f64; 4], code: &str) -> bool {
    let centre = [(b[0] + b[2]) / 2.0, (b[1] + b[3]) / 2.0];
    Transformer::new(code, "EPSG:4326").and_then(|to_lonlat| to_lonlat.apply(centre)).is_ok_and(|[lon, lat]| crs::reaches(code, lon, lat))
}

fn order(north_first: bool) -> &'static str {
    if north_first { "north-east" } else { "east-north" }
}

impl Features<'_> {
    fn ordered(&self, b: [f64; 4]) -> [f64; 4] {
        if self.area_north_first { swapped(b) } else { b }
    }

    fn space_told(&self) -> Option<Space> {
        self.space.clone().filter(|_| self.tells_its_space)
    }

    fn filter_in(&self, filters: &[&Filter], geometry: &str, bbox: Option<[f64; 4]>) -> String {
        let fes = Fes { space: self.space_told(), ..Fes::of(&self.version).expect("filters are kept only where FES is known") };
        fes.filter(filters, bbox.map(|b| (geometry, self.ordered(b), self.answer.srs.as_str())))
    }

    fn params(&self, bbox: Option<[f64; 4]>, count: Option<u64>, start: u64, hits: bool, sorted: bool) -> Vec<(&'static str, String)> {
        let v2 = self.version.starts_with('2');
        let mut params = vec![
            ("SERVICE", "WFS".to_owned()),
            ("VERSION", self.version.clone()),
            ("REQUEST", "GetFeature".into()),
            (type_param(&self.version), self.type_name.clone()),
            ("SRSNAME", self.answer.srs.clone()),
        ];
        if let Some(Space { prefix, uri }) = self.space_told() {
            params.push(if v2 { ("NAMESPACES", format!("xmlns({prefix},{uri})")) } else { ("NAMESPACE", format!("xmlns({prefix}={uri})")) });
        }
        if hits {
            params.push(("RESULTTYPE", "hits".into()));
        } else if let Some(format) = &self.format {
            params.push(("OUTPUTFORMAT", format.clone()));
        }
        if let Some(count) = count {
            params.push((if v2 { "COUNT" } else { "MAXFEATURES" }, count.to_string()));
        }
        if start > 0 {
            params.push(("STARTINDEX", start.to_string()));
        }
        if let Some(sort) = self.sort.as_ref().filter(|_| sorted) {
            params.push(("SORTBY", format!("{sort} ASC")));
        }
        match (&self.filter, bbox) {
            (Some((filters, _)), None) if filters.is_empty() => {}
            (Some((filters, geometry)), b) => params.push(("FILTER", self.filter_in(filters, geometry, b))),
            (_, Some(b)) => {
                let [a, b2, c, d] = self.ordered(b);
                let suffix = if self.version.starts_with("1.0") || self.area_without_crs { String::new() } else { format!(",{}", self.answer.srs) };
                params.push(("BBOX", format!("{a},{b2},{c},{d}{suffix}")));
            }
            _ => {}
        }
        params
    }

    fn url(&self, params: &[(&'static str, String)]) -> String {
        http::with_params(&self.server.form.url, params)
    }

    fn read(&self, fetched: http::Fetched) -> Result<(Vec<Json>, Option<u64>, Option<u64>), String> {
        let body = &fetched.body;
        let start = body.iter().position(|b| !b.is_ascii_whitespace()).unwrap_or(0);
        if body.get(start) == Some(&b'{') {
            let mut page: Json = serde_json::from_slice(body).map_err(|e| format!("{} ({e})", tr("geen leesbare JSON", "no readable JSON")))?;
            let matched = page["numberMatched"].as_u64().or_else(|| page["totalFeatures"].as_u64());
            let returned = page["numberReturned"].as_u64();
            let features = page.get_mut("features").and_then(Json::as_array_mut).map(std::mem::take)
                .ok_or_else(|| tr("antwoord zonder features", "answer without features").to_owned())?;
            return Ok((features, matched, returned));
        }
        let page = gml::read_columns(&http::decode_text(fetched.body), &*self.metres, self.server.shape(), self.server.repeats())?;
        let mut features = page.features;
        for feature in &mut features {
            if let Some(properties) = feature["properties"].as_object_mut() {
                for field in self.left_out_when_empty() {
                    properties.entry(field).or_insert(Json::Null);
                }
                for (_, value) in properties.iter_mut().filter(|(name, _)| self.numbers.contains(*name)) {
                    if let Some(number) = meaning::as_number(value) {
                        *value = number;
                    }
                }
            }
        }
        Ok((features, page.matched, page.counted))
    }

    fn left_out_when_empty(&self) -> impl Iterator<Item = &str> {
        let filters = if self.filter.is_none() { self.server.filters() } else { Vec::new() };
        filters.into_iter().map(|f| f.field.as_str()).filter(|field| self.fields.as_ref().is_none_or(|known| known.contains(*field)))
    }

    fn get(&self, params: &[(&'static str, String)]) -> Result<(Vec<Json>, Option<u64>, Option<u64>), End> {
        let fetched = self.server.get(&self.url(params)).and_then(|fetched| self.server.data(fetched)).map_err(End::from)?;
        self.read(fetched).map_err(|e| Fault::Refused(e).into())
    }

    fn first(&mut self, bbox: Option<[f64; 4]>) -> Result<Vec<Json>, End> {
        let found = self.first_in_any_format(bbox)?;
        let nameless = |features: &[Json]| features.iter().any(|f| f["id"].is_null());
        if !self.by_own_id || self.format.is_none() || !nameless(&found) {
            return Ok(found);
        }
        let geojson = self.format.take();
        match self.get(&self.params(bbox, Some(JUDGED), 0, false, false)) {
            Ok((named, _, _)) if !named.is_empty() && !nameless(&named) => return Ok(named),
            Err(End::Cancelled) => return Err(End::Cancelled),
            _ => self.format = geojson,
        }
        Ok(found)
    }

    fn first_in_any_format(&mut self, bbox: Option<[f64; 4]>) -> Result<Vec<Json>, End> {
        let refused = match self.get(&self.params(bbox, Some(JUDGED), 0, false, false)) {
            Err(refused) if refused.is_refusal() => refused,
            Ok((features, _, _)) if features.is_empty() => return self.first_without_crs(bbox),
            answered => return answered.map(|(features, _, _)| features),
        };
        if self.space.is_some() && !self.tells_its_space {
            self.tells_its_space = true;
            if let Ok((features, _, _)) = self.get(&self.params(bbox, Some(JUDGED), 0, false, false)) {
                return Ok(features);
            }
            self.tells_its_space = false;
        }
        let (filter, format) = (self.filter.take(), self.format.clone());
        let simpler = [filter.is_some().then(|| format.clone()), format.is_some().then_some(None)];
        for format in simpler.into_iter().flatten() {
            self.format = format;
            if let Ok((features, _, _)) = self.get(&self.params(bbox, Some(JUDGED), 0, false, false)) {
                return Ok(features);
            }
        }
        (self.filter, self.format) = (filter, format);
        Err(refused)
    }

    fn is_mirrored(&self, near: [f64; 4]) -> bool {
        self.reach.is_none_or(|reach| file::meets(Some(swapped(near)), reach)) && lies_in_its_system(swapped(near), &self.answer.code)
    }

    fn first_without_crs(&mut self, bbox: Option<[f64; 4]>) -> Result<Vec<Json>, End> {
        let Some(bbox) = bbox.filter(|_| self.version.starts_with("1.1") && self.filtered_there().is_empty() && !self.area_without_crs) else {
            return Ok(Vec::new());
        };
        self.area_without_crs = true;
        let named_geometry = self.filter.take();
        let found = match self.get(&self.params(Some(bbox), Some(JUDGED), 0, false, false)) {
            Err(refused) if refused.is_refusal() => Ok(Vec::new()),
            answered => answered.map(|(features, _, _)| features),
        };
        self.area_without_crs = found.as_ref().is_ok_and(|features| read_north_first(features, widened(bbox)).is_some());
        if !self.area_without_crs {
            self.filter = named_geometry;
        }
        found.map(|features| if self.area_without_crs { features } else { Vec::new() })
    }

    fn own_order(&mut self) -> Result<Option<bool>, End> {
        let Some(reach) = self.reach else { return Ok(None) };
        if self.own_order.is_none() {
            let asked_with = (self.filter.clone(), self.format.clone());
            let answered = self.first(None);
            (self.filter, self.format) = asked_with;
            if answered == Err(End::Cancelled) {
                return Err(End::Cancelled);
            }
            self.own_order = Some(read_north_first(&answered.unwrap_or_default(), widened(reach)));
        }
        Ok(self.own_order.flatten())
    }

    fn settle(&mut self, bbox: [f64; 4]) -> Result<(), End> {
        if self.server.form.axis_order != AxisOrder::Auto {
            return self.settle_as_stated(bbox);
        }
        let near = widened(bbox);
        let mirrored = self.is_mirrored(near);
        let own = if mirrored { self.own_order()? } else { None };
        let in_area = |features: &[Json]| read_north_first(features, near).filter(|read| own.is_none_or(|own| own == *read));

        self.area_north_first = self.table;
        let as_declared = match self.first(Some(bbox)) {
            Err(refusal) if !refusal.is_refusal() => return Err(refusal),
            answered => answered,
        };
        let mut read = as_declared.as_deref().ok().and_then(in_area);
        let mut elsewhere = as_declared.as_ref().is_ok_and(|found| !found.is_empty());
        if read.is_none() {
            self.area_north_first = !self.table;
            let turned = match self.first(Some(bbox)) {
                Err(End::Cancelled) => return Err(End::Cancelled),
                answered => answered.unwrap_or_default(),
            };
            elsewhere |= !turned.is_empty();
            read = in_area(&turned);
            if read.is_some() && mirrored && own.is_none() {
                return Err(End::Failed(Fault::Axes(self.undecided())));
            }
        }
        if let (None, Err(refused)) = (read, as_declared) {
            return Err(refused);
        }
        if read.is_none() {
            self.area_north_first = self.table;
            if elsewhere && !self.listed.contains(&self.answer.srs) {
                return Err(End::Failed(Fault::Failed(not_delivered(&self.answer.code, &self.listed))));
            }
        }
        self.answer.north_first = read.or(own).unwrap_or(self.table);
        self.settled = read.is_some();
        Ok(())
    }

    fn undecided(&self) -> String {
        let (table, turned) = (order(self.table), order(!self.table));
        format!("axis_order · {}", tr(
            "{crs} noemt {table} als asvolgorde, en zo gevraagd geeft de server hier niets. Omgedraaid gevraagd geeft hij wel objecten, maar niet te zien is of ze hier liggen of op de gespiegelde plek. Zoek er één op bij de leverancier. Ligt het hier, zet dan axis_order op {turned}; anders op {table}.",
            "{crs} names {table} as its axis order, and asked that way the server gives nothing here. Asked the other way round it does give objects, but whether they lie here or at the mirrored place cannot be told. Look one up at the supplier. If it lies here, set axis_order to {turned}; otherwise to {table}."))
            .replace("{crs}", &self.answer.code).replace("{table}", table).replace("{turned}", turned)
    }

    fn settle_as_stated(&mut self, bbox: [f64; 4]) -> Result<(), End> {
        let said = self.server.north_first(false);
        self.area_north_first = said;
        let near = widened(bbox);
        let found = self.first(Some(bbox))?;
        let read = read_north_first(&found, near);
        let own = if !found.is_empty() && self.is_mirrored(near) { self.own_order()? } else { None };
        if read.zip(own).is_some_and(|(read, own)| read != own) {
            return Err(End::Failed(Fault::Axes(format!("axis_order {} · {}", order(said), tr(
                "zo gevraagd geeft de server objecten op de gespiegelde plek, niet hier. Zet axis_order op {other}.",
                "asked that way the server gives objects at the mirrored place, not here. Set axis_order to {other}.").replace("{other}", order(!said))))));
        }
        self.answer.north_first = read.or(own).unwrap_or(said);
        self.settled = read.is_some();
        Ok(())
    }

    fn hits(&self, bbox: [f64; 4]) -> Option<u64> {
        let page = self.counted(&self.params(Some(bbox), None, 0, true, true))?;
        page.matched.or(page.counted)
    }

    fn counted(&self, params: &[(&'static str, String)]) -> Option<gml::Page> {
        let fetched = self.server.get(&self.url(params)).ok()?;
        gml::read(&http::decode_text(fetched.body), &*self.metres, None).ok()
    }

    fn whole_count(&self, page: &gml::Page) -> Option<u64> {
        let is_the_limit = |n: u64| n > 0 && self.count_default == Some(n);
        match page.matched {
            Some(matched) => Some(matched).filter(|n| !is_the_limit(*n)),
            None if self.version.starts_with('2') && page.counted == Some(0) => None,
            None => page.counted.filter(|n| !is_the_limit(*n) && !may_be_cut_off(*n, u64::MAX)),
        }
    }
}

impl Technique for Reader {
    fn recognise(&self, address: &str, answer: Option<&Answer>) -> Option<(String, Option<String>)> {
        if let Some(found) = endpoint(address) {
            return Some(found);
        }
        let text = answer?.text;
        text.contains("WFS_Capabilities").then(|| (bare(address), None))
    }

    fn capabilities(&self) -> Option<&'static str> {
        Some("WFS")
    }

    fn offer(&self, server: &Server, _: Option<&Area>) -> Result<Vec<Offered>, Fault> {
        let caps = capabilities(server)?;
        Ok(caps.types.iter().map(|t| Offered {
            name: t.name.clone(),
            title: t.title.clone(),
            description: t.description.clone(),
            crs: t.crs.iter().map(|c| crs::normalize(c)).collect(),
            storage: t.crs.first().map(|c| crs::normalize(c)),
            extent: t.lonlat,
            ..Offered::default()
        }).collect())
    }

    fn describe(&self, server: &Server) -> Result<Offered, Fault> {
        let caps = capabilities(server)?;
        let t = kind_of(&caps, &server.layer.name)?;
        let schema = schema(server, &caps.version, &t.name).unwrap_or_default();
        Ok(Offered {
            city: None,
            objects_in: None,
            sheet: None,
            pixels: None,
            cell: None,
            name: t.name.clone(),
            title: t.title.clone(),
            description: t.description.clone(),
            crs: t.crs.iter().map(|c| crs::normalize(c)).collect(),
            storage: t.crs.first().map(|c| crs::normalize(c)),
            extent: t.lonlat,
            fields: schema.fields,
            identifier: None,
            count: None,
            size: None,
            said: [caps.said.as_str(), t.said.as_str(), schema.said.as_str()].join("\n"),
        })
    }

    fn fields(&self, server: &Server) -> Result<Vec<Field>, Fault> {
        let caps = capabilities(server)?;
        let name = &kind_of(&caps, &server.layer.name)?.name;
        Ok(parse_schema(&schema_text(server, &caps.version, name)?, name).unwrap_or_default().fields)
    }

    fn open<'a>(&self, server: &'a Server<'a>) -> Result<Box<dyn Session + 'a>, Fault> {
        server.objects_only()?;
        let caps = capabilities(server)?;
        let t = kind_of(&caps, &server.layer.name)?.clone();
        let version = caps.version.clone();
        let srs = match &server.form.request_crs {
            Some(want) => t.crs.iter().find(|c| crs::normalize(c) == crs::normalize(want)).cloned()
                .or_else(|| written_like(t.crs.first()?, want)).ok_or_else(|| not_delivered(want, &t.crs))?,
            None => t.crs.first().cloned().ok_or_else(|| format!("{} · {}", t.name, tr("de laag noemt geen coördinatenstelsel", "the layer names no coordinate reference system")))?,
        };
        let code = crs::normalize(&srs);
        crs::ensure(&code)?;
        let schema = schema(server, &version, &t.name).ok();
        let table = !version.starts_with("1.0") && names_axis_order(&srs) && crs::northing_first(&code);
        let formats: Vec<String> = t.formats.iter().chain(&caps.formats).cloned().collect();
        let identifier = server.form.meaning(&server.layer.name).and_then(|m| m.identifier.first().cloned());
        let by_own_id = identifier.as_deref() == Some(form::OWN_ID);
        let mut session = Features {
            server,
            version: version.clone(),
            type_name: t.name.clone(),
            stored: t.crs.first().map(|c| crs::normalize(c)),
            answer: Frame { srs, code: code.clone(), north_first: table },
            area_north_first: table,
            area_without_crs: false,
            format: geojson_format(&formats),
            by_own_id,
            filter: None,
            sort: identifier.filter(|_| !by_own_id && caps.sorting && version.starts_with('2')),
            paging: caps.paging.unwrap_or(!version.starts_with("1.0")),
            page: 0,
            count_default: caps.count_default,
            fields: schema.as_ref().map(|s| s.fields.iter().map(|f| f.name.clone()).collect()),
            numbers: schema.iter().flat_map(|s| &s.fields).filter(|f| f.number).map(|f| f.name.clone()).collect(),
            metres: Box::new(crate::gis::files::metres_once(Some(code.clone()))),
            counts: true,
            table,
            settled: false,
            own_order: None,
            reach: reach(server, t.lonlat, &code),
            listed: t.crs.clone(),
            space: t.space.clone(),
            tells_its_space: false,
        };
        session.page = server.page(Some(caps.count_default.unwrap_or(u64::MAX).min(if session.format.is_some() { 5000 } else { 1000 })));
        let filters = askable(&server.filters());
        if let (Some(geometry), Some(_)) = (schema.as_ref().and_then(|s| s.geometry_to_search(server.shape(), !filters.is_empty()).cloned()), Fes::of(&version)) {
            session.filter = Some((filters, geometry));
        }
        Ok(Box::new(session))
    }
}

impl Session for Features<'_> {
    fn crs(&self) -> &str {
        &self.answer.code
    }

    fn stored(&self) -> Option<&str> {
        self.stored.as_deref()
    }

    fn north_first(&self) -> bool {
        self.answer.north_first
    }

    fn filtered_there(&self) -> Vec<&Filter> {
        self.filter.iter().flat_map(|(filters, _)| filters.iter().copied()).collect()
    }

    fn count_where(&self, bbox: [f64; 4], filters: &[&Filter]) -> Option<u64> {
        let (_, geometry) = self.filter.as_ref()?;
        let mut params = self.params(Some(bbox), None, 0, true, true);
        params.iter_mut().find(|(name, _)| *name == "FILTER")?.1 = self.filter_in(filters, geometry, Some(bbox));
        self.whole_count(&self.counted(&params)?)
    }

    fn fetch(&mut self, bbox: [f64; 4], room: u64) -> Part {
        if !self.settled {
            if let Err(end) = self.settle(bbox) {
                return Part { end, ..Part::default() };
            }
        }
        let limit = self.page.min(room).max(1);
        let mut part = Part::default();
        let mut seen = BTreeSet::new();
        let mut start = 0;
        let mut sorted = false;
        loop {
            let (features, matched, counted) = match self.get(&self.params(Some(bbox), Some(limit), start, false, sorted)) {
                Ok(page) => page,
                Err(refusal) if sorted && refusal.is_refusal() => {
                    self.sort = None;
                    (sorted, start) = (false, 0);
                    part.features.clear();
                    seen.clear();
                    continue;
                }
                Err(end) => return Part { end, ..part },
            };
            let returned = features.len() as u64;
            let truncated = counted.is_some_and(|said| said > returned);
            let cut_off = truncated || may_be_cut_off(returned, limit) || self.count_default == Some(returned);
            part.matched = part.matched.or(matched.filter(|m| !(cut_off && *m == returned)));
            if start == 0 && part.matched.is_none() && self.counts {
                let hits = self.hits(bbox);
                self.counts = hits.is_some();
                part.matched = hits.filter(|m| !(cut_off && *m <= returned));
            }
            let fresh = features.iter().filter(|f| seen.insert(Server::told_by(f))).count();
            if returned > 0 && fresh == 0 {
                self.paging = false;
                return Part { end: End::Repeated, ..part };
            }
            let total = start + returned;
            let more = match part.matched {
                Some(m) => total < m && returned > 0,
                None => cut_off,
            };
            if more && self.paging && self.sort.is_some() && !sorted && total < room {
                sorted = true;
                seen.clear();
                continue;
            }
            part.features.extend(features);
            if !more {
                return part;
            }
            if part.features.len() as u64 >= room {
                return Part { end: End::Capped, ..part };
            }
            if !self.paging {
                return Part { end: if part.matched.is_some() { End::All } else { End::Capped }, ..part };
            }
            start = total;
        }
    }
}
