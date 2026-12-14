//! OGC GetCapabilities parsing for WMS (1.1.1 / 1.3.0) and WFS (1.1 / 2.0).

use roxmltree::{Document, Node};

use super::crs::normalize;
use super::http;

#[derive(Clone, Debug, PartialEq)]
pub struct WmsLayer {
    pub name: String,
    pub title: String,
    /// Advertised identifiers for GetMap. CRS:84 and EPSG:4326 differ
    /// in axis order even though they use the same transformation.
    pub crs: Vec<String>,
    /// Extent in WGS 84 [west, south, east, north], inherited from the parent
    /// layer when the layer has none.
    pub bbox: Option<[f64; 4]>,
}

#[derive(Clone, Debug)]
pub struct WmsCaps {
    pub version: String,
    pub title: String,
    pub(crate) source_url: String,
    pub get_map_url: String,
    pub formats: Vec<String>,
    pub max_width: Option<u32>,
    pub max_height: Option<u32>,
    pub layers: Vec<WmsLayer>,
    /// WMS 1.3 `Min`/`MaxScaleDenominator` per named layer that has them,
    /// inherited from the parent layer: see [`WmsCaps::scale_range`].
    scales: Vec<(String, [f64; 2])>,
}

fn requested<'a>(choice: Option<&'a str>, preset: &'a str) -> &'a str {
    choice.map(str::trim).filter(|s| !s.is_empty()).unwrap_or_else(|| preset.trim())
}

impl WmsCaps {
    /// Resolve a WMS LAYERS parameter in drawing order. The first advertised
    /// layer is a default only for a connection without a preset or a choice.
    pub fn resolve_layer(&self, choice: Option<&str>, preset: &str) -> Result<WmsLayer, String> {
        let names = requested(choice, preset);
        if names.is_empty() {
            return self.layers.first().cloned().ok_or_else(|| crate::lang::tr("Deze dienst heeft geen lagen.", "This service has no layers.").into());
        }
        let find = |name: &str| {
            if name.is_empty() {
                return Err(crate::lang::tr_format!("Lege laagnaam in WMS-keuze '{names}'.", "Empty layer name in WMS selection '{names}'."));
            }
            self.layers.iter().find(|l| l.name == name)
                .ok_or_else(|| crate::lang::tr_format!("WMS-laag '{name}' ontbreekt bij deze dienst.", "This service has no WMS layer named '{name}'."))
        };
        let mut parts = names.split(',').map(str::trim);
        let mut layer = find(parts.next().unwrap())?.clone();
        for name in parts {
            let next = find(name)?;
            // An unadvertised CRS list leaves the choice open. Two known
            // lists with no common CRS cannot form one GetMap request.
            if layer.crs.is_empty() {
                layer.crs.clone_from(&next.crs);
            } else if !next.crs.is_empty() {
                layer.crs.retain(|c| next.crs.iter().any(|id| same_wms_crs(id, c)));
                if layer.crs.is_empty() {
                    return Err(crate::lang::tr_format!(
                        "De WMS-lagen '{names}' hebben geen gemeenschappelijk coördinatenstelsel.",
                        "The WMS layers '{names}' have no coordinate system in common."
                    ));
                }
            }
            layer.bbox = layer.bbox.zip(next.bbox).map(|(a, b)| [
                a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3]),
            ]);
            layer.name.push(',');
            layer.name.push_str(&next.name);
            layer.title.push_str(" + ");
            layer.title.push_str(&next.title);
        }
        Ok(layer)
    }

    /// The scale denominators `[min, max]` between which `layer` draws
    /// anything (`[0, ∞]` without limits). A list of layers (`a,b`) takes the
    /// range they share.
    pub fn scale_range(&self, layer: &str) -> [f64; 2] {
        layer.split(',').map(str::trim).fold([0.0, f64::INFINITY], |[lo, hi], name| {
            match self.scales.iter().find(|(n, _)| n == name) {
                Some((_, [min, max])) => [lo.max(*min), hi.min(*max)],
                None => [lo, hi],
            }
        })
    }
}

#[derive(Clone, Debug)]
pub struct WfsType {
    pub name: String,
    pub title: String,
    pub crs: Vec<String>,
    /// Extent in WGS 84 [west, south, east, north].
    pub bbox: Option<[f64; 4]>,
}

#[derive(Clone, Debug)]
pub struct WfsCaps {
    pub version: String,
    pub title: String,
    pub get_feature_url: String,
    pub output_formats: Vec<String>,
    pub types: Vec<WfsType>,
}

impl WfsCaps {
    /// A menu choice already has the provider's spelling. Only an inherited
    /// preset is eligible for the legacy match used by the commands.
    pub fn menu_type(&self, choice: Option<&str>, server: &super::servers::MapServer) -> Result<&WfsType, String> {
        match choice {
            Some(name) => self.selected_type(Some(name), ""),
            None => self.resolve_type(None, server),
        }
    }

    /// Only typed arguments and legacy defaults may abbreviate the
    /// capitalization, and only when there is one possible match.
    pub fn resolve_type(&self, choice: Option<&str>, server: &super::servers::MapServer) -> Result<&WfsType, String> {
        let preset = &server.default_layer;
        if choice.is_none_or(|s| s.trim().is_empty()) && (server.builtin || server.exact_layer) {
            return self.selected_type(None, preset);
        }
        let name = requested(choice, preset);
        self.selected_type(choice, preset).or_else(|error| {
            let mut matches = self.types.iter().filter(|t| t.name.eq_ignore_ascii_case(name));
            match (matches.next(), matches.next()) {
                (Some(t), None) => Ok(t),
                _ => Err(error),
            }
        })
    }

    /// A choice made in the UI is the provider's exact name. On refresh
    /// a similar name can refer to an entirely different data set.
    pub(crate) fn selected_type(&self, choice: Option<&str>, preset: &str) -> Result<&WfsType, String> {
        let name = requested(choice, preset);
        if name.is_empty() {
            return self.types.first().ok_or_else(|| crate::lang::tr("Deze dienst heeft geen objecttypen.", "This service has no feature types.").into());
        }
        self.types.iter().find(|t| t.name == name)
            .ok_or_else(|| crate::lang::tr_format!("WFS-objecttype '{name}' ontbreekt bij deze dienst.", "This service has no WFS feature type named '{name}'."))
    }
}

/// Compare advertised identifiers on the wire. URI paths can be case
/// sensitive even when their final numbers give the same projection.
fn same_wms_crs(a: &str, b: &str) -> bool {
    a == b || a.split_once(':').is_some_and(|(key, code)| {
        (key.eq_ignore_ascii_case("EPSG") || key.eq_ignore_ascii_case("CRS"))
            && !code.is_empty() && code.bytes().all(|c| c.is_ascii_digit()) && a.eq_ignore_ascii_case(b)
    })
}

fn children<'a, 'i>(n: Node<'a, 'i>, local: &'a str) -> impl Iterator<Item = Node<'a, 'i>> + 'a {
    n.children().filter(move |c| c.is_element() && c.tag_name().name() == local)
}

fn child<'a, 'i>(n: Node<'a, 'i>, local: &'a str) -> Option<Node<'a, 'i>> {
    children(n, local).next()
}

fn text_of(n: Option<Node>, local: &str) -> String {
    n.and_then(|n| child(n, local)).and_then(|c| c.text()).unwrap_or("").trim().to_string()
}

fn parse(xml: &str) -> Result<Document<'_>, String> {
    if let Some(e) = http::service_error(xml) {
        return Err(e);
    }
    // WMS 1.1.1 capabilities often start with a DOCTYPE (WMS_MS_Capabilities.dtd).
    crate::xmldoc::parse(xml, true).map_err(|e| format!("ongeldig antwoord van de server: {e}"))
}

fn href(n: Node) -> Option<String> {
    n.attributes().find(|a| a.name() == "href").map(|a| a.value().to_string())
}

/// URL of an operation (WMS DCPType or OWS OperationsMetadata).
fn operation_url(root: Node, op: &str) -> Option<String> {
    for n in root.descendants().filter(|n| n.is_element()) {
        let is_op = n.tag_name().name() == op
            || (n.tag_name().name() == "Operation" && n.attribute("name") == Some(op));
        if !is_op {
            continue;
        }
        if let Some(r) = n.descendants().find(|d| d.tag_name().name() == "OnlineResource").and_then(href) {
            return Some(r);
        }
        if let Some(r) = n.descendants().find(|d| d.tag_name().name() == "Get").and_then(href) {
            return Some(r);
        }
    }
    None
}

/// Keep https when the capabilities advertise a plain-http endpoint.
fn same_scheme(service: &str, advertised: Option<String>) -> String {
    match advertised {
        Some(a) if service.starts_with("https:") && a.starts_with("http:") => format!("https:{}", &a[5..]),
        Some(a) if !a.is_empty() => a,
        _ => service.to_string(),
    }
}

/// A WGS 84 extent from the capabilities: WMS 1.3 `EX_GeographicBoundingBox`,
/// WMS 1.1 `LatLonBoundingBox`, WFS 1.0 `LatLongBoundingBox` or WFS 1.1/2.0
/// `ows:WGS84BoundingBox`. Degenerate or impossible boxes are dropped.
fn wgs84_bbox(n: Node) -> Option<[f64; 4]> {
    let num = |t: &str| t.trim().parse::<f64>().ok();
    let valid = |b: [f64; 4]| (b.iter().all(|v| v.is_finite()) && b[0] <= b[2] && b[1] <= b[3] && b[0] >= -180.5 && b[2] <= 180.5 && b[1] >= -90.5 && b[3] <= 90.5).then_some(b);
    if let Some(g) = child(n, "EX_GeographicBoundingBox") {
        let v = |k: &str| child(g, k).and_then(|c| c.text()).and_then(num);
        return valid([v("westBoundLongitude")?, v("southBoundLatitude")?, v("eastBoundLongitude")?, v("northBoundLatitude")?]);
    }
    if let Some(g) = child(n, "LatLonBoundingBox").or_else(|| child(n, "LatLongBoundingBox")) {
        let a = |k: &str| g.attribute(k).and_then(num);
        return valid([a("minx")?, a("miny")?, a("maxx")?, a("maxy")?]);
    }
    if let Some(g) = child(n, "WGS84BoundingBox") {
        let corner = |k: &str| -> Option<[f64; 2]> {
            let t = child(g, k)?.text()?;
            let v: Vec<f64> = t.split_whitespace().filter_map(num).collect();
            (v.len() == 2).then(|| [v[0], v[1]])
        };
        let (lo, hi) = (corner("LowerCorner")?, corner("UpperCorner")?);
        return valid([lo[0], lo[1], hi[0], hi[1]]);
    }
    None
}

pub fn fetch_wms(url: &str) -> Result<WmsCaps, String> {
    let xml = http::get_text(&http::with_params(url, &[("SERVICE", "WMS".into()), ("REQUEST", "GetCapabilities".into())]))?;
    parse_wms(url, &xml)
}

/// WMS capabilities from the XML `url` answered.
pub fn parse_wms(url: &str, xml: &str) -> Result<WmsCaps, String> {
    let doc = parse(xml)?;
    let root = doc.root_element();
    let version = root.attribute("version").unwrap_or("1.3.0").to_string();
    let capability = child(root, "Capability").ok_or("geen WMS-capabilities gevonden")?;
    let formats = child(capability, "Request")
        .and_then(|r| child(r, "GetMap"))
        .map(|g| children(g, "Format").filter_map(|f| f.text()).map(|t| t.trim().to_string()).collect())
        .unwrap_or_default();

    let mut layers = Vec::new();
    let mut scales = Vec::new();
    // Layers nest a few levels in real services. A tree hundreds of levels
    // deep would overflow the stack and copy the inherited CRS per level.
    type Out<'a> = (&'a mut Vec<WmsLayer>, &'a mut Vec<(String, [f64; 2])>);
    fn walk(n: Node, inherited: &[String], parent_bbox: Option<[f64; 4]>, parent_scale: [f64; 2], depth: usize, out: &mut Out) -> Result<(), String> {
        if depth > 64 {
            return Err("WMS-lagen te diep genest".into());
        }
        let mut crs: Vec<String> = inherited.to_vec();
        let bbox = wgs84_bbox(n).or(parent_bbox);
        let denominator = |k| text_of(Some(n), k).trim().parse::<f64>().ok().filter(|v| *v >= 0.0);
        let scale = [denominator("MinScaleDenominator").unwrap_or(parent_scale[0]), denominator("MaxScaleDenominator").unwrap_or(parent_scale[1])];
        for c in children(n, "CRS").chain(children(n, "SRS")) {
            for t in c.text().unwrap_or("").split_whitespace() {
                if !crs.iter().any(|code| same_wms_crs(code, t)) {
                    crs.push(t.to_owned());
                }
            }
        }
        let name = text_of(Some(n), "Name");
        if !name.is_empty() {
            let title = text_of(Some(n), "Title");
            if scale != [0.0, f64::INFINITY] {
                out.1.push((name.clone(), scale));
            }
            out.0.push(WmsLayer { title: if title.is_empty() { name.clone() } else { title }, name, crs: crs.clone(), bbox });
        }
        for sub in children(n, "Layer") {
            walk(sub, &crs, bbox, scale, depth + 1, out)?;
        }
        Ok(())
    }
    for top in children(capability, "Layer") {
        walk(top, &[], None, [0.0, f64::INFINITY], 0, &mut (&mut layers, &mut scales))?;
    }
    let service = child(root, "Service");
    let image_limit = |name| text_of(service, name).parse::<u32>().ok().filter(|&n| n > 0);
    Ok(WmsCaps {
        version,
        title: text_of(service, "Title"),
        source_url: url.to_string(),
        get_map_url: same_scheme(url, operation_url(capability, "GetMap")),
        formats,
        max_width: image_limit("MaxWidth"),
        max_height: image_limit("MaxHeight"),
        layers,
        scales,
    })
}

pub fn fetch_wfs(url: &str) -> Result<WfsCaps, String> {
    let xml = http::get_text(&http::with_params(url, &[("SERVICE", "WFS".into()), ("REQUEST", "GetCapabilities".into())]))?;
    parse_wfs(url, &xml)
}

/// WFS capabilities from the XML `url` answered.
pub fn parse_wfs(url: &str, xml: &str) -> Result<WfsCaps, String> {
    let doc = parse(xml)?;
    let root = doc.root_element();
    let version = root.attribute("version").unwrap_or("2.0.0").to_string();
    let ident = child(root, "ServiceIdentification").or_else(|| child(root, "Service"));
    let types = child(root, "FeatureTypeList")
        .into_iter()
        .flat_map(|list| children(list, "FeatureType"))
        .filter_map(|ft| {
            let name = text_of(Some(ft), "Name");
            if name.is_empty() {
                return None;
            }
            let mut crs: Vec<String> = Vec::new();
            for code in ft
                .children()
                .filter(|c| c.is_element() && ["DefaultCRS", "OtherCRS", "DefaultSRS", "OtherSRS", "SRS"].contains(&c.tag_name().name()))
                .filter_map(|c| c.text())
                .map(normalize)
            {
                if !crs.contains(&code) {
                    crs.push(code);
                }
            }
            let title = text_of(Some(ft), "Title");
            Some(WfsType { title: if title.is_empty() { name.clone() } else { title }, name, crs, bbox: wgs84_bbox(ft) })
        })
        .collect();
    let mut output_formats: Vec<String> = Vec::new();
    for p in root.descendants().filter(|n| n.is_element() && n.tag_name().name() == "Parameter") {
        if p.attribute("name").is_some_and(|a| a.eq_ignore_ascii_case("outputFormat")) {
            for v in p.descendants().filter(|v| v.tag_name().name() == "Value") {
                if let Some(t) = v.text() {
                    output_formats.push(t.trim().to_string());
                }
            }
        }
    }
    Ok(WfsCaps {
        version,
        title: text_of(ident, "Title"),
        get_feature_url: same_scheme(url, operation_url(root, "GetFeature")),
        output_formats,
        types,
    })
}

/// A GeoJSON output format from what the server advertises.
pub fn pick_geojson_format(formats: &[String]) -> String {
    let lower: Vec<String> = formats.iter().map(|f| f.to_ascii_lowercase()).collect();
    for want in ["application/json", "geojson", "json"] {
        if let Some(i) = lower.iter().position(|f| f == want || (want != "application/json" && f.contains(want))) {
            return formats[i].clone();
        }
    }
    "application/json".into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn geojson_format_preference() {
        let f = vec!["text/xml; subtype=gml/3.2".to_string(), "application/json; subtype=geojson".to_string(), "application/json".to_string()];
        assert_eq!(pick_geojson_format(&f), "application/json");
        assert_eq!(pick_geojson_format(&["GML2".into(), "geojson".into()]), "geojson");
    }

    #[test]
    fn wms_layer_extents_and_inheritance() {
        let xml = r#"<WMS_Capabilities version="1.3.0" xmlns="http://www.opengis.net/wms" xmlns:xlink="http://www.w3.org/1999/xlink">
          <Service><Title>Test</Title><MaxWidth>2500</MaxWidth><MaxHeight>1200</MaxHeight></Service>
          <Capability>
            <Request><GetMap><Format>image/png</Format><DCPType><HTTP><Get><OnlineResource xlink:href="http://example.org/wms?"/></Get></HTTP></DCPType></GetMap></Request>
            <Layer><Title>Root</Title><CRS>EPSG:25832</CRS><CRS>CRS:84</CRS>
              <EX_GeographicBoundingBox><westBoundLongitude>5.8</westBoundLongitude><eastBoundLongitude>15.1</eastBoundLongitude><southBoundLatitude>47.2</southBoundLatitude><northBoundLatitude>55.1</northBoundLatitude></EX_GeographicBoundingBox>
              <Layer><Name>flurstuecke</Name><Title>Flurstücke</Title></Layer>
              <Layer><Name>gebaeude</Name><Title>Gebäude</Title><CRS>EPSG:25833</CRS>
                <EX_GeographicBoundingBox><westBoundLongitude>11.2</westBoundLongitude><eastBoundLongitude>14.8</eastBoundLongitude><southBoundLatitude>51.3</southBoundLatitude><northBoundLatitude>53.6</northBoundLatitude></EX_GeographicBoundingBox>
              </Layer>
            </Layer>
          </Capability></WMS_Capabilities>"#;
        let c = parse_wms("https://example.org/wms", xml).unwrap();
        assert_eq!((c.max_width, c.max_height), (Some(2500), Some(1200)));
        assert_eq!(c.layers.len(), 2);
        assert_eq!(c.layers[0].bbox, Some([5.8, 47.2, 15.1, 55.1]));
        assert_eq!(c.layers[0].crs, vec!["EPSG:25832", "CRS:84"]);
        assert_eq!(c.layers[1].bbox, Some([11.2, 51.3, 14.8, 53.6]));
        assert_eq!(c.layers[1].crs, vec!["EPSG:25832", "CRS:84", "EPSG:25833"]);
        // https kept although the server advertises http.
        assert_eq!(c.get_map_url, "https://example.org/wms?");
    }

    #[test]
    fn wms_scale_limits_are_inherited_and_shared_by_a_layer_list() {
        let xml = r#"<WMS_Capabilities version="1.3.0" xmlns="http://www.opengis.net/wms">
          <Service><Title>Kadaster</Title></Service>
          <Capability>
            <Layer><Title>Root</Title><CRS>EPSG:28992</CRS>
              <Layer><Name>Kadastralekaart</Name><Title>Kadastrale kaart</Title><MaxScaleDenominator>6001</MaxScaleDenominator>
                <Layer><Name>Perceel</Name><Title>Perceel</Title><MinScaleDenominator>50</MinScaleDenominator></Layer>
                <Layer><Name>Nummeraanduidingreeks</Name><Title>Huisnummers</Title><MinScaleDenominator>50</MinScaleDenominator><MaxScaleDenominator>2001</MaxScaleDenominator></Layer>
              </Layer>
              <Layer><Name>vrij</Name><Title>Zonder grenzen</Title></Layer>
            </Layer>
          </Capability></WMS_Capabilities>"#;
        let c = parse_wms("https://example.org/wms", xml).unwrap();
        assert_eq!(c.scale_range("Kadastralekaart"), [0.0, 6001.0]);
        assert_eq!(c.scale_range("Perceel"), [50.0, 6001.0]);
        assert_eq!(c.scale_range("Nummeraanduidingreeks"), [50.0, 2001.0]);
        assert_eq!(c.scale_range("vrij"), [0.0, f64::INFINITY]);
        assert_eq!(c.scale_range("onbekend"), [0.0, f64::INFINITY]);
        assert_eq!(c.scale_range("Perceel, Nummeraanduidingreeks,vrij"), [50.0, 2001.0]);
    }

    #[test]
    fn wms_111_with_doctype() {
        let xml = r#"<?xml version="1.0"?>
          <!DOCTYPE WMT_MS_Capabilities SYSTEM "http://schemas.opengis.net/wms/1.1.1/WMS_MS_Capabilities.dtd" [ <!ELEMENT VendorSpecificCapabilities EMPTY> ]>
          <WMT_MS_Capabilities version="1.1.1"><Service><Title>Ortho</Title></Service><Capability>
            <Layer><SRS>EPSG:3879</SRS><Layer><Name>ortho</Name><LatLonBoundingBox minx="24.5" miny="60.05" maxx="24.86" maxy="60.36"/></Layer></Layer>
          </Capability></WMT_MS_Capabilities>"#;
        let c = parse_wms("https://example.org/wms", xml).unwrap();
        assert_eq!(c.version, "1.1.1");
        assert_eq!(c.layers[0].bbox, Some([24.5, 60.05, 24.86, 60.36]));
        assert_eq!(c.layers[0].crs, vec!["EPSG:3879"]);
    }

    #[test]
    fn wfs_type_extents() {
        let xml = r#"<wfs:WFS_Capabilities version="2.0.0" xmlns:wfs="http://www.opengis.net/wfs/2.0" xmlns:ows="http://www.opengis.net/ows/1.1">
          <wfs:FeatureTypeList><wfs:FeatureType><wfs:Name>cp:CadastralParcel</wfs:Name><wfs:Title>Parcels</wfs:Title>
            <wfs:DefaultCRS>urn:ogc:def:crs:EPSG::2180</wfs:DefaultCRS><wfs:OtherCRS>urn:ogc:def:crs:EPSG::4326</wfs:OtherCRS><wfs:OtherCRS>EPSG:2180</wfs:OtherCRS>
            <ows:WGS84BoundingBox><ows:LowerCorner>14.1 49.0</ows:LowerCorner><ows:UpperCorner>24.2 54.8</ows:UpperCorner></ows:WGS84BoundingBox>
          </wfs:FeatureType></wfs:FeatureTypeList></wfs:WFS_Capabilities>"#;
        let c = parse_wfs("https://example.org/wfs", xml).unwrap();
        assert_eq!(c.types[0].crs, vec!["EPSG:2180", "EPSG:4326"]);
        assert_eq!(c.types[0].bbox, Some([14.1, 49.0, 24.2, 54.8]));
        let v1 = r#"<WFS_Capabilities version="1.0.0"><FeatureTypeList><FeatureType><Name>roads</Name><SRS>EPSG:3006</SRS>
          <LatLongBoundingBox minx="10.9" miny="55.3" maxx="24.2" maxy="69.1"/></FeatureType></FeatureTypeList></WFS_Capabilities>"#;
        let c = parse_wfs("https://example.org/wfs", v1).unwrap();
        assert_eq!(c.types[0].bbox, Some([10.9, 55.3, 24.2, 69.1]));
        assert_eq!(c.types[0].title, "roads");
    }

    #[test]
    fn wfs_without_feature_type_list_has_no_types() {
        let xml = r#"<wfs:WFS_Capabilities version="2.0.0" xmlns:wfs="http://www.opengis.net/wfs/2.0">
          <wfs:Service><wfs:FeatureType><wfs:Name>misplaced</wfs:Name></wfs:FeatureType></wfs:Service>
        </wfs:WFS_Capabilities>"#;
        assert!(parse_wfs("https://example.org/wfs", xml).unwrap().types.is_empty());
    }

    #[test]
    fn wfs_reads_only_direct_feature_types_of_the_root_list() {
        let xml = r#"<WFS_Capabilities version="1.1.0" xmlns="http://www.opengis.net/wfs">
          <Service>
            <FeatureType><Name>in_service</Name></FeatureType>
            <FeatureTypeList><FeatureType><Name>nested_list</Name></FeatureType></FeatureTypeList>
          </Service>
          <FeatureTypeList>
            <FeatureType><Name>parcels</Name></FeatureType>
            <Metadata><FeatureType><Name>nested_type</Name></FeatureType></Metadata>
          </FeatureTypeList>
        </WFS_Capabilities>"#;
        let c = parse_wfs("https://example.org/wfs", xml).unwrap();
        assert_eq!(c.types.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(), vec!["parcels"]);
    }

    #[test]
    fn wfs_11_and_20_accept_default_and_prefixed_namespaces() {
        for (version, namespace, ows_namespace, default_crs, other_crs) in [
            ("1.1.0", "http://www.opengis.net/wfs", "http://www.opengis.net/ows", "DefaultSRS", "OtherSRS"),
            ("2.0.0", "http://www.opengis.net/wfs/2.0", "http://www.opengis.net/ows/1.1", "DefaultCRS", "OtherCRS"),
        ] {
            for prefix in ["", "wfs:"] {
                let xmlns = if prefix.is_empty() { "xmlns" } else { "xmlns:wfs" };
                let xml = format!(r#"<{p}WFS_Capabilities version="{version}" {xmlns}="{namespace}" xmlns:ows="{ows_namespace}" xmlns:cad="https://example.org/cad">
                  <{p}FeatureTypeList><{p}FeatureType>
                    <{p}Name>cad:parcels</{p}Name><{p}Title>Parcels</{p}Title>
                    <{p}{default_crs}>urn:ogc:def:crs:EPSG::28992</{p}{default_crs}>
                    <{p}{other_crs}>EPSG:4326</{p}{other_crs}>
                    <ows:WGS84BoundingBox><ows:LowerCorner>4 51</ows:LowerCorner><ows:UpperCorner>6 53</ows:UpperCorner></ows:WGS84BoundingBox>
                  </{p}FeatureType></{p}FeatureTypeList>
                </{p}WFS_Capabilities>"#, p = prefix);
                let c = parse_wfs("https://example.org/wfs", &xml).unwrap();
                assert_eq!(c.version, version);
                assert_eq!(c.types.len(), 1, "WFS {version}, prefix {prefix:?}");
                assert_eq!(c.types[0].name, "cad:parcels");
                assert_eq!(c.types[0].title, "Parcels");
                assert_eq!(c.types[0].crs, vec!["EPSG:28992", "EPSG:4326"]);
                assert_eq!(c.types[0].bbox, Some([4.0, 51.0, 6.0, 53.0]));
            }
        }
    }
}
