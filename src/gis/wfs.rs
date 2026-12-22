use super::caps::{pick_geojson_format, WfsCaps, WfsType};
use super::crs::{normalize, Placement};
use super::http;
use super::site::Site;
use super::vector::{more_results, parse_geojson, Feature};

pub struct WfsResult {
    pub features: Vec<Feature>,
    pub data_crs: String,
    pub truncated: bool,
    pub address: String,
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

pub fn fetch(site: &Site, caps: &WfsCaps, ft: &WfsType, limit: usize, progress: &dyn Fn(String)) -> Result<WfsResult, String> {
    let v2 = caps.version.starts_with('2');
    let (identifier, data_crs) = request_crs(ft, &site.crs);
    let placement = Placement::start();
    let extent = if data_crs == site.crs { site.bbox() } else { super::site::envelope(site.bbox(), &placement.transformer(&site.crs, &data_crs)?)? };
    let bbox = bbox_in(extent, &identifier);
    let format = pick_geojson_format(&caps.output_formats);
    let page = limit.min(1000);
    let mut features = Vec::new();
    let mut truncated = false;
    let mut start = 0;
    let mut received = 0;
    while start < limit {
        let want = page.min(limit - start);
        let mut params: Vec<(&str, String)> = vec![
            ("SERVICE", "WFS".into()),
            ("VERSION", if v2 { "2.0.0" } else { "1.1.0" }.into()),
            ("REQUEST", "GetFeature".into()),
            (if v2 { "TYPENAMES" } else { "TYPENAME" }, ft.name.clone()),
            ("SRSNAME", identifier.clone()),
            ("BBOX", bbox.clone()),
            ("OUTPUTFORMAT", format.clone()),
            (if v2 { "COUNT" } else { "MAXFEATURES" }, want.to_string()),
        ];
        if start > 0 {
            params.push(("STARTINDEX", start.to_string()));
        }
        progress(crate::lang::tr_format!("Objecten ophalen… ({})", "Fetching objects… ({})", features.len()));
        let body = http::get_text(&http::with_params(&caps.get_feature_url, &params))?;
        let json: serde_json::Value = serde_json::from_str(&body)
            .map_err(|_| http::service_error(&body).unwrap_or_else(|| crate::lang::tr("server gaf geen GeoJSON terug", "the server returned no GeoJSON").into()))?;
        let got = parse_geojson(&json);
        let n = json["features"].as_array().map_or(0, Vec::len);
        features.extend(got);
        received += n;
        truncated = n >= want || more_results(&json, received);
        if !v2 || n == 0 || !truncated {
            break;
        }
        start = received;
    }
    super::vector::keep_reaching_the_area(&placement, site, &data_crs, &mut features)?;
    Ok(WfsResult { features, data_crs, truncated, address: caps.get_feature_url.clone(), placement })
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
