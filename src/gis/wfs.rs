use serde_json::Value;

use super::caps::{WfsCaps, WfsType};
use super::crs::{normalize, Placement};
use super::http;
use super::site::Site;
use super::vector::{more_results, owned_geojson_feature, parse_geojson, Feature};
use crate::sources::fetch::swap;
use crate::sources::gml;
use crate::sources::techniques::wfs::{geojson_format, names_axis_order, read_north_first, widened};

pub struct WfsResult {
    pub features: Vec<Feature>,
    pub data_crs: String,
    pub truncated: bool,
    pub gaps: Vec<String>,
    pub address: String,
    pub credit: Option<String>,
    pub placement: Placement,
}

pub fn request_crs(ft: &WfsType, site_crs: &str) -> (String, String) {
    let offered = || ft.crs.iter().map(|identifier| (identifier, normalize(identifier)));
    if ft.crs.is_empty() {
        return (site_crs.to_owned(), site_crs.to_owned());
    }
    if let Some((identifier, code)) = offered().find(|(_, code)| code == site_crs) {
        return (identifier.clone(), code);
    }
    offered()
        .filter_map(|(identifier, code)| super::crs::best(&code, site_crs).map(|a| (a.metres(), super::crs::is_web_mercator(&code), code != "EPSG:4326", identifier, code)))
        .min_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)).then(a.2.cmp(&b.2)))
        .map_or_else(|| ("EPSG:4326".into(), "EPSG:4326".into()), |(.., identifier, code)| (identifier.clone(), code))
}

fn bbox_in(b: [f64; 4], identifier: &str) -> String {
    let [x0, y0, x1, y1] = if super::crs::northing_first(identifier) { [b[1], b[0], b[3], b[2]] } else { b };
    let name = match identifier.split_once(':') {
        Some((authority, number)) if ["EPSG", "ESRI"].iter().any(|a| a.eq_ignore_ascii_case(authority)) && !number.is_empty() && number.bytes().all(|b| b.is_ascii_digit()) => {
            format!("urn:ogc:def:crs:{}::{number}", authority.to_ascii_uppercase())
        }
        _ => identifier.to_owned(),
    };
    format!("{x0},{y0},{x1},{y1},{name}")
}

impl WfsResult {
    pub fn is_complete(&self) -> bool {
        !self.truncated && self.gaps.is_empty()
    }

    pub fn with_gaps(&self, said: String) -> String {
        self.gaps.iter().fold(said, |said, gap| format!("{said} {gap}"))
    }
}

struct Page {
    features: Vec<Feature>,
    received: usize,
    more: bool,
    unread: Vec<String>,
    content: u64,
}

struct Asked<'a> {
    identifier: &'a str,
    crs: &'a str,
    extent: [f64; 4],
    already: usize,
}

fn read_page(body: &str, asked: &Asked) -> Result<Page, String> {
    if let Ok(json) = serde_json::from_str::<Value>(body) {
        let objects = json["features"].as_array().map_or(&[][..], Vec::as_slice);
        let received = objects.len();
        return Ok(Page { features: parse_geojson(&json), received, more: more_results(&json, asked.already + received), unread: Vec::new(), content: content_of(objects) });
    }
    if !body.contains("FeatureCollection") {
        return Err(http::service_error(body).unwrap_or_else(|| crate::lang::tr("server gaf geen GeoJSON of GML terug", "the server returned no GeoJSON or GML").into()));
    }
    let gml::Page { mut features, matched, more, .. } = gml::read(body, &super::files::metres_once(Some(asked.crs.to_owned())), None)?;
    let received = features.len();
    let content = content_of(&features);
    let unread = features.iter().filter_map(|f| f["properties"][gml::UNREAD].as_str().map(str::to_owned)).collect();
    let stated = names_axis_order(asked.identifier) && super::crs::northing_first(asked.crs);
    if read_north_first(&features, widened(asked.extent)).unwrap_or(stated) {
        for geometry in features.iter_mut().filter_map(|f| f.get_mut("geometry")) {
            turn_axes(geometry);
        }
    }
    Ok(Page {
        features: features.into_iter().filter(|f| f["geometry"].is_object()).map(owned_geojson_feature).collect(),
        received,
        more: more || matched.is_some_and(|m| m > (asked.already + received) as u64),
        unread,
        content,
    })
}

fn content_of(objects: &[Value]) -> u64 {
    crate::identity::hash(&objects.iter().map(|o| format!("{}{}", o["geometry"], o["properties"])).collect::<String>())
}

fn turn_axes(geometry: &mut Value) {
    if let Some(coordinates) = geometry.get_mut("coordinates") {
        swap(coordinates);
    }
    geometry.get_mut("geometries").and_then(Value::as_array_mut).into_iter().flatten().for_each(turn_axes);
}

fn answer_formats(offered: &[String]) -> Vec<Option<String>> {
    let gml = offered.iter().find(|f| f.to_ascii_lowercase().contains("gml")).cloned().map(Some);
    let json = geojson_format(offered).unwrap_or_else(|| "application/json".into());
    [Some(json), None].into_iter().chain(gml).collect()
}

fn refuses_the_format(error: &http::Error) -> bool {
    matches!(error.status, Some(400 | 406 | 415 | 500 | 501))
}

pub fn fetch(site: &Site, caps: &WfsCaps, ft: &WfsType, limit: usize, progress: &dyn Fn(String)) -> Result<WfsResult, String> {
    let v2 = caps.version.starts_with('2');
    let (identifier, data_crs) = request_crs(ft, &site.crs);
    let placement = Placement::start();
    let extent = if data_crs == site.crs { site.bbox() } else { super::site::envelope(site.bbox(), &placement.transformer(&site.crs, &data_crs)?)? };
    let bbox = bbox_in(extent, &identifier);
    let mut formats = answer_formats(&caps.output_formats);
    let page_size = limit.min(1000);
    let mut features = Vec::new();
    let mut truncated = false;
    let mut unread = Vec::new();
    let mut gaps = Vec::new();
    let mut previous = None;
    let mut start = 0;
    let mut received = 0;
    while start < limit {
        let mut params: Vec<(&str, String)> = vec![
            ("SERVICE", "WFS".into()),
            ("VERSION", if v2 { "2.0.0" } else { "1.1.0" }.into()),
            ("REQUEST", "GetFeature".into()),
            (if v2 { "TYPENAMES" } else { "TYPENAME" }, ft.name.clone()),
            ("SRSNAME", identifier.clone()),
            ("BBOX", bbox.clone()),
            (if v2 { "COUNT" } else { "MAXFEATURES" }, page_size.to_string()),
        ];
        if start > 0 {
            params.push(("STARTINDEX", start.to_string()));
        }
        progress(crate::lang::tr_format!("Objecten ophalen… ({})", "Fetching objects… ({})", features.len()));
        let ask = |format: &Option<String>| -> Result<Page, (bool, String)> {
            let params: Vec<_> = params.iter().cloned().chain(format.clone().map(|f| ("OUTPUTFORMAT", f))).collect();
            let body = http::get_text(&http::with_params(&caps.get_feature_url, &params)).map_err(|e| (refuses_the_format(&e), e.into()))?;
            read_page(&body, &Asked { identifier: &identifier, crs: &data_crs, extent, already: received }).map_err(|e| (true, e))
        };
        let mut refused = None;
        let page = loop {
            match ask(&formats[0]) {
                Ok(page) => break page,
                Err((true, said)) if formats.len() > 1 => {
                    refused.get_or_insert(said);
                    formats.remove(0);
                }
                Err((true, said)) => return Err(refused.unwrap_or(said)),
                Err((false, said)) => return Err(said),
            }
        };
        formats.truncate(1);
        let n = page.received;
        if n > 0 && previous.replace(page.content) == Some(page.content) {
            truncated = false;
            gaps.push(crate::lang::tr_format!("De server stuurt steeds dezelfde {n} objecten; er kunnen er meer zijn.", "The server keeps sending the same {n} objects; there may be more."));
            break;
        }
        features.extend(page.features);
        received += n;
        unread.extend(page.unread);
        truncated = n >= page_size || page.more;
        if !v2 || n == 0 || !truncated {
            break;
        }
        start = received;
    }
    if features.len() > limit {
        features.truncate(limit);
        truncated = true;
    }
    if truncated {
        gaps.push(crate::lang::tr_format!("Gestopt na {} objecten; er kunnen er meer zijn.", "Stopped after {} objects; there may be more.", features.len()));
    }
    if let Some(why) = unread.first() {
        if features.is_empty() {
            return Err(why.clone());
        }
        gaps.push(crate::lang::tr_format!("Weggelaten: {} ({why}).", "Left out: {} ({why}).", unread.len()));
    }
    super::vector::keep_reaching_the_area(&placement, site, &data_crs, &mut features)?;
    Ok(WfsResult { features, data_crs, truncated, gaps, address: caps.get_feature_url.clone(), credit: caps.credits.for_layer(&ft.name), placement })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ft(crs: &[&str]) -> WfsType {
        WfsType { name: "t".into(), title: "t".into(), crs: crs.iter().map(|c| c.to_string()).collect(), bbox: None }
    }

    #[test]
    fn wfs_request_crs_choice() {
        assert_eq!(request_crs(&ft(&[]), "EPSG:28992").1, "EPSG:28992");
        assert_eq!(request_crs(&ft(&["EPSG:25832", "EPSG:28992"]), "EPSG:28992").1, "EPSG:28992");
        assert_eq!(request_crs(&ft(&["EPSG:4326", "EPSG:25832"]), "EPSG:28992").1, "EPSG:25832");
        assert_eq!(request_crs(&ft(&["EPSG:32631", "EPSG:4326"]), "EPSG:28992").1, "EPSG:4326");
        assert_eq!(request_crs(&ft(&["EPSG:3857", "EPSG:2180", "EPSG:25833"]), "EPSG:28992").1, "EPSG:25833");
        assert_eq!(request_crs(&ft(&["EPSG:2180"]), "EPSG:28992").1, "EPSG:2180");
        assert_eq!(request_crs(&ft(&["IGNF:LAMB93"]), "EPSG:2154").1, "EPSG:4326");
    }
}
