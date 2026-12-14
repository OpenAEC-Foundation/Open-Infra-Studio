//! De echte bestandsimport bewaart goede objecten en meldt overgeslagen invoer.
use std::path::Path;
use std::sync::Arc;

use open_infra::{bestand, bridge, gis::{files, site::Site}, lang::tr};

use crate::import_drawing::Drawing;

fn place(data: &files::FileData, tab: u64) -> (Result<String, String>, Arc<Drawing>) {
    let site = Site { crs: "EPSG:2056".into(), origin_e: 2600000.0, origin_n: 1200000.0, ..Site::default() };
    let drawing = Arc::new(Drawing::default());
    let target = bridge::Target { sender: drawing.clone(), tab_id: tab, unit_factor: 1.0, doc_path: None, writes: Default::default() };
    let options = bestand::FileOptions::for_file(Path::new("partial.gml"), data, &site);
    let result = bridge::with_command_context(target, Some(site.clone()), None, || {
        bestand::place(&site, data, &options, "partial.gml", &|_| {})
    });
    assert!(drawing.unexpected.lock().unwrap().is_empty());
    (result, drawing)
}

#[test]
fn partial_gml_import_draws_the_good_object_and_returns_its_read_warning() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/gml/mixed.gml");
    let data = files::read(&path, None).unwrap();
    assert_eq!((data.features.len(), data.skipped, data.warnings.len()), (1, 1, 1));
    assert_eq!(data.features[0].points, vec![[2600005.0, 1200005.0]]);
    let (result, drawing) = place(&data, 74101);
    assert!(!drawing.entities.lock().unwrap().is_empty());
    assert_eq!(drawing.undo.lock().unwrap().len(), 1);
    let message = result.unwrap();
    assert!(message.starts_with(&format!("GML 1 {}", tr("objecten", "features"))), "{message}");
    assert!(message.ends_with(&format!("\n{}", data.warnings[0])), "{message}");
}

#[test]
fn unreadable_gml_import_returns_the_object_and_reason_without_drawing() {
    let data = files::FileData { format: "GML", crs: Some("EPSG:2056".into()), warnings: vec!["GML: object broken-line: bad coordinate".into()], skipped: 1, ..Default::default() };
    let (result, drawing) = place(&data, 74102);
    assert!(drawing.entities.lock().unwrap().is_empty());
    assert!(drawing.undo.lock().unwrap().is_empty());
    assert_eq!(result.unwrap_err(), format!("{}\n{}", tr("geen tekenbare objecten in het bestand", "no drawable features in the file"), data.warnings[0]));
}

/// Older GIS software still writes the legacy URL form of an EPSG code.
/// A GeoJSON with it lands where it says, and GML names the same system.
#[test]
fn a_legacy_epsg_url_still_names_the_system_of_geojson_and_gml() {
    let srs = "http://www.opengis.net/gml/srs/epsg.xml#3857";
    let dir = std::env::temp_dir().join(format!("oi-legacy-srs-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let geojson = dir.join("legacy.geojson");
    std::fs::write(&geojson, serde_json::json!({"type": "FeatureCollection", "crs": {"type": "name", "properties": {"name": srs}},
        "features": [{"type": "Feature", "properties": {"naam": "A"}, "geometry": {"type": "Point", "coordinates": [1000.0, 1000.0]}}]}).to_string()).unwrap();
    let gml = dir.join("legacy.gml");
    std::fs::write(&gml, format!(r#"<wfs:FeatureCollection xmlns:wfs="http://www.opengis.net/wfs/2.0" xmlns:gml="http://www.opengis.net/gml/3.2" xmlns:t="urn:open-infra:test"><wfs:member><t:point gml:id="p1"><t:geometry><gml:Point srsName="{srs}"><gml:pos>1000 1000</gml:pos></gml:Point></t:geometry></t:point></wfs:member></wfs:FeatureCollection>"#)).unwrap();
    for path in [&geojson, &gml] {
        assert_eq!(files::read(path, None).unwrap().crs.as_deref(), Some("EPSG:3857"), "{}", path.display());
    }
    let site = Site { crs: "EPSG:3857".into(), origin_e: 1000.0, origin_n: 1000.0, ..Site::default() };
    let drawing = Arc::new(Drawing::default());
    let target = bridge::Target { sender: drawing.clone(), tab_id: 74103, unit_factor: 1.0, doc_path: None, writes: Default::default() };
    let result = bridge::with_command_context(target, Some(site.clone()), None, || bestand::import_path(&site, &geojson, None, &|_| {}));
    std::fs::remove_dir_all(&dir).unwrap();
    result.unwrap();
    let centres: Vec<_> = drawing.entities.lock().unwrap().iter().filter_map(|e| match e {
        ocs_plugin_api::host::codec::EntityType::Circle(c) => Some((c.center.x, c.center.y)),
        _ => None,
    }).collect();
    assert_eq!(centres, vec![(1000.0, 1000.0)]);
}
