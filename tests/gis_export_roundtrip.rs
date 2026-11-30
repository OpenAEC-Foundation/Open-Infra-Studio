//! Een eigen GeoPackage- of GeoJSON-export komt via de echte bestandsimport
//! terug als de tekening: lagen met hun stijl, soorten elementen, teksten en
//! objectgegevens.
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use ocs_plugin_api::host::codec::entities::{Arc as CadArc, Circle, Insert, LwPolyline, MText, Text, TextHorizontalAlignment, TextVerticalAlignment};
use ocs_plugin_api::host::codec::tables::Layer;
use ocs_plugin_api::host::codec::{CadDocument, Color, EntityType, Line, LineWeight, Vector2, Vector3};
use open_infra::{bestand, bridge, geoexport, gis::site::Site, library::infra::host::data};

#[path = "support/import_drawing.rs"]
mod import_drawing;
use import_drawing::Drawing;

const DUIKER: &str = "B-XX-KW-KUNSTWERK_DUIKER-G";
const DUIKER_TEKST: &str = "B-XX-KW-KUNSTWERK_DUIKER-T";
const ASFALT: &str = "N-WE-VH-GESLOTENVERHARDING_ASFALT-A";
const EIGEN: &str = "MIJN-EIGEN-LAAG";

fn site() -> Site {
    let mut s = Site::default();
    s.crs = "EPSG:28992".into();
    s.set_origin(104885.0, 425330.0);
    s.absolute = false;
    s
}

fn on(mut e: EntityType, layer: &str, data: &[(&str, &str)]) -> EntityType {
    let c = e.common_mut();
    c.layer = layer.into();
    if !data.is_empty() {
        c.extended_data.add_record(bridge::object_data(data.iter().map(|(k, v)| (*k, v.to_string()))));
    }
    e
}

/// A drawing with NLCS layers, a text, a circle, closed and bulged
/// polylines, an arc, symbols and object data.
fn drawing() -> CadDocument {
    let mut doc = CadDocument::new();
    let mut own = Layer::new(EIGEN);
    own.color = Color::Index(5);
    own.line_type = "DASHED".into();
    own.line_weight = LineWeight::Value(50);
    let _ = doc.layers.add(own);
    // An NLCS layer as an NLCS import makes it; the other NLCS layers are
    // not in the layer table, so they take the NLCS style of their name.
    let mut duiker = Layer::new(DUIKER);
    duiker.color = Color::Index(170);
    duiker.line_weight = LineWeight::Value(18);
    let _ = doc.layers.add(duiker);
    let mut add = |e: EntityType| {
        doc.add_entity(e).unwrap();
    };
    add(on(EntityType::Line(Line::from_points(Vector3::new(0.0, 0.0, 1.5), Vector3::new(10.0, 0.0, 1.25))), DUIKER, &[("bron", "BGT"), ("lokaal_id", "G0599.123")]));
    let mut t = Text::with_value("Duiker D1", Vector3::new(5.0, 2.0, 0.0)).with_height(0.75);
    t.rotation = 30f64.to_radians();
    t.horizontal_alignment = TextHorizontalAlignment::Center;
    t.vertical_alignment = TextVerticalAlignment::Middle;
    t.alignment_point = Some(Vector3::new(5.0, 2.0, 0.0));
    add(on(EntityType::Text(t), DUIKER_TEKST, &[("label", "duiker")]));
    let mut m = MText::with_value("Twee\\Pregels", Vector3::new(20.0, 2.0, 0.0)).with_height(0.5);
    m.rectangle_width = 8.0;
    add(on(EntityType::MText(Box::new(m)), DUIKER_TEKST, &[]));
    add(on(EntityType::Circle(Circle::from_center_radius(Vector3::new(30.0, 30.0, 0.0), 2.5)), DUIKER, &[("diameter", "5 m")]));
    let mut closed = LwPolyline::new();
    for (x, y) in [(0.0, 10.0), (10.0, 10.0), (10.0, 20.0), (0.0, 20.0)] {
        closed.add_point_with_bulge(Vector2::new(x, y), 0.0);
    }
    closed.is_closed = true;
    add(on(EntityType::LwPolyline(closed), ASFALT, &[("functie", "rijbaan")]));
    let mut bulge = LwPolyline::new();
    bulge.add_point_with_bulge(Vector2::new(40.0, 0.0), 1.0);
    bulge.add_point_with_bulge(Vector2::new(50.0, 0.0), 0.0);
    let mut bulge = on(EntityType::LwPolyline(bulge), EIGEN, &[]);
    bulge.common_mut().color = Color::Index(1);
    bulge.common_mut().linetype = "CONTINUOUS".into();
    add(bulge);
    let mut arc = CadArc::new();
    arc.center = Vector3::new(60.0, 0.0, 0.0);
    arc.radius = 4.0;
    arc.start_angle = 0.25;
    arc.end_angle = 2.0;
    add(on(EntityType::Arc(arc), DUIKER, &[]));
    let mut tree = Insert::new("OI_SYMBOOL_BOOM", Vector3::new(70.0, 5.0, 0.0)).with_scale(0.5, 0.5, 0.5);
    tree.rotation = 0.5;
    add(on(EntityType::Insert(tree), DUIKER, &[("soort", "eik")]));
    add(on(EntityType::Insert(Insert::new("ONBEKEND_BLOK", Vector3::new(80.0, 5.0, 0.0))), DUIKER, &[]));
    doc
}

fn temp(name: &str) -> PathBuf {
    let nonce = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
    std::env::temp_dir().join(format!("oi-roundtrip-{}-{nonce}-{name}", std::process::id()))
}

/// Export the drawing to `ext` and import it back through the real file import.
fn round_trip(ext: &str, edit: impl FnOnce(&Path)) -> (Arc<Drawing>, String) {
    let s = site();
    let doc = drawing();
    let feats = geoexport::features(&doc, &s, 1.0, &geoexport::Options::default());
    let layers = geoexport::layer_styles(&doc, &feats);
    let path = temp(&format!("export.{ext}"));
    if ext == "gpkg" {
        geoexport::geopackage(&feats, &s, &path, &layers).unwrap();
    } else {
        std::fs::write(&path, geoexport::geojson(&feats, &s, &layers).unwrap()).unwrap();
    }
    edit(&path);
    let drawing = Arc::new(Drawing::default());
    drawing.blocks.lock().unwrap().push("OI_SYMBOOL_BOOM".into());
    let target = bridge::Target { sender: drawing.clone(), tab_id: 191000 + ext.len() as u64, unit_factor: 1.0, doc_path: None };
    let message = bridge::with_command_context(target, Some(s.clone()), None, || bestand::import_path(&s, &path, None, &|_| {})).unwrap();
    let _ = std::fs::remove_file(&path);
    assert!(drawing.unexpected.lock().unwrap().is_empty(), "{:?}", drawing.unexpected.lock().unwrap());
    (drawing, message)
}

fn find<'a>(all: &'a [EntityType], f: impl Fn(&EntityType) -> bool) -> &'a EntityType {
    all.iter().find(|e| f(e)).unwrap_or_else(|| panic!("niet gevonden in {all:#?}"))
}

fn close(a: f64, b: f64, tol: f64) -> bool {
    (a - b).abs() <= tol
}

/// Every element back as it was. `tol` is the coordinate tolerance of the
/// format's geometry (GeoJSON rounds WGS 84 to 8 decimals).
fn assert_restored(drawing: &Drawing, message: &str, tol: f64) {
    let all = drawing.entities.lock().unwrap().clone();
    assert_eq!(all.len(), 9, "{message}");
    assert!(message.contains("(versie 1)") || message.contains("(version 1)"), "{message}");

    // Layers: NLCS colour and lineweight for the NLCS layers, the drawing's own style for the other.
    let configs = drawing.layer_configs.lock().unwrap().clone();
    let layer = |n: &str| configs.iter().find(|c| c.name == n).unwrap_or_else(|| panic!("laag {n} ontbreekt: {configs:#?}")).clone();
    let duiker = layer(DUIKER);
    assert_eq!(duiker.color, Some(Color::Index(170)));
    assert_eq!(duiker.lineweight, Some(LineWeight::Value(18)));
    assert_eq!(layer(ASFALT).color, Some(Color::Index(10)));
    let own = layer(EIGEN);
    assert_eq!((own.color, own.linetype.as_deref(), own.lineweight), (Some(Color::Index(5)), Some("DASHED"), Some(LineWeight::Value(50))));

    let line = find(&all, |e| matches!(e, EntityType::Line(_)));
    let EntityType::Line(l) = line else { unreachable!() };
    assert_eq!(l.common.layer, DUIKER);
    assert!(close(l.start.x, 0.0, tol) && close(l.end.x, 10.0, tol) && close(l.end.y, 0.0, tol), "{l:?}");
    assert_eq!((l.start.z, l.end.z), (1.5, 1.25), "heights come back");
    let xdata = data(line);
    assert_eq!(xdata, BTreeMap::from([("bron".to_string(), "BGT".to_string()), ("lokaal_id".to_string(), "G0599.123".to_string())]), "object data without the export's own fields");

    let EntityType::Text(t) = find(&all, |e| matches!(e, EntityType::Text(_))) else { unreachable!() };
    assert_eq!((t.value.as_str(), t.common.layer.as_str()), ("Duiker D1", DUIKER_TEKST));
    assert!(close(t.height, 0.75, 1e-12) && close(t.rotation, 30f64.to_radians(), 1e-12), "{t:?}");
    assert_eq!((t.horizontal_alignment, t.vertical_alignment), (TextHorizontalAlignment::Center, TextVerticalAlignment::Middle));
    let a = t.alignment_point.unwrap();
    assert!(close(a.x, 5.0, 1e-6) && close(a.y, 2.0, 1e-6), "{a:?}");
    assert_eq!(data(&EntityType::Text(t.clone())), BTreeMap::from([("label".to_string(), "duiker".to_string())]));

    let EntityType::MText(m) = find(&all, |e| matches!(e, EntityType::MText(_))) else { unreachable!() };
    assert_eq!(m.value, "Twee\\Pregels");
    assert!(close(m.height, 0.5, 1e-12) && close(m.rectangle_width, 8.0, 1e-9));

    let EntityType::Circle(c) = find(&all, |e| matches!(e, EntityType::Circle(c) if c.common.layer == DUIKER && data(e).contains_key("diameter"))) else { unreachable!() };
    assert!(close(c.center.x, 30.0, 1e-6) && close(c.center.y, 30.0, 1e-6) && close(c.radius, 2.5, 1e-9), "{c:?}");

    let EntityType::LwPolyline(p) = find(&all, |e| matches!(e, EntityType::LwPolyline(p) if p.common.layer == ASFALT)) else { unreachable!() };
    assert!(p.is_closed);
    assert_eq!(p.vertices.len(), 4);

    let EntityType::LwPolyline(b) = find(&all, |e| matches!(e, EntityType::LwPolyline(p) if p.common.layer == EIGEN)) else { unreachable!() };
    assert_eq!(b.vertices.len(), 2);
    assert_eq!(b.vertices[0].bulge, 1.0, "the bulge itself, not arc points");
    assert!(close(b.vertices[1].location.x, 50.0, 1e-6));
    assert_eq!((b.common.color, b.common.linetype.as_str()), (Color::Index(1), "CONTINUOUS"), "the element's own colour and linetype");

    let EntityType::Arc(r) = find(&all, |e| matches!(e, EntityType::Arc(_))) else { unreachable!() };
    assert!(close(r.radius, 4.0, 1e-9) && close(r.start_angle, 0.25, 1e-12) && close(r.end_angle, 2.0, 1e-12) && close(r.center.x, 60.0, 1e-6), "{r:?}");

    let EntityType::Insert(i) = find(&all, |e| matches!(e, EntityType::Insert(_))) else { unreachable!() };
    assert_eq!((i.block_name.as_str(), i.x_scale(), i.rotation), ("OI_SYMBOOL_BOOM", 0.5, 0.5));
    assert_eq!(data(&EntityType::Insert(i.clone())), BTreeMap::from([("soort".to_string(), "eik".to_string())]));
    // A block the drawing lacks: a small circle that keeps the block name.
    let missing = find(&all, |e| data(e).get("blok").map(String::as_str) == Some("ONBEKEND_BLOK"));
    assert!(matches!(missing, EntityType::Circle(_)));
}

#[test]
fn own_geopackage_export_comes_back_as_the_drawing() {
    let (drawing, message) = round_trip("gpkg", |_| {});
    assert_restored(&drawing, &message, 1e-6);
}

#[test]
fn own_geojson_export_comes_back_as_the_drawing() {
    let (drawing, message) = round_trip("geojson", |_| {});
    assert_restored(&drawing, &message, 3e-3);
}

/// An export from before the marker and the `cad_vorm`, `teksthoogte` and
/// `teksthoek` fields: recognised by its fields, shapes from the geometry.
#[test]
fn geopackage_export_from_before_the_marker_is_recognised() {
    let (drawing, message) = round_trip("gpkg", |path| {
        let db = rusqlite::Connection::open(path).unwrap();
        db.execute_batch("DROP TABLE gpkg_metadata_reference; DROP TABLE gpkg_metadata; DELETE FROM gpkg_extensions;").unwrap();
        for table in ["punten", "lijnen", "vlakken"] {
            let cols: Vec<String> = db.prepare(&format!("SELECT * FROM {table} LIMIT 0")).unwrap().column_names().into_iter().map(str::to_string).collect();
            for c in cols.iter().filter(|c| matches!(c.as_str(), "cad_vorm" | "teksthoogte" | "teksthoek" | "cad_kleur" | "cad_lijntype")) {
                db.execute_batch(&format!("ALTER TABLE {table} DROP COLUMN {c}")).unwrap();
            }
        }
    });
    assert!(message.contains("(versie 0)") || message.contains("(version 0)"), "{message}");
    let all = drawing.entities.lock().unwrap().clone();
    assert_eq!(all.len(), 9);
    // NLCS styles from the layer names.
    let configs = drawing.layer_configs.lock().unwrap().clone();
    assert_eq!(configs.iter().find(|c| c.name == DUIKER).unwrap().color, Some(Color::Index(170)));
    let EntityType::Text(t) = find(&all, |e| matches!(e, EntityType::Text(_))) else { unreachable!() };
    assert_eq!(t.value, "Duiker D1");
    assert_eq!((t.horizontal_alignment, t.vertical_alignment), (TextHorizontalAlignment::Center, TextVerticalAlignment::Middle));
    // Circle and arc from their points.
    let EntityType::Circle(c) = find(&all, |e| matches!(e, EntityType::Circle(c) if data(e).contains_key("diameter"))) else { unreachable!() };
    assert!(close(c.center.x, 30.0, 1e-6) && close(c.radius, 2.5, 1e-3), "{c:?}");
    let EntityType::Arc(r) = find(&all, |e| matches!(e, EntityType::Arc(_))) else { unreachable!() };
    assert!(close(r.radius, 4.0, 1e-6) && close(r.start_angle, 0.25, 1e-6) && close(r.end_angle, 2.0, 1e-6), "{r:?}");
    let EntityType::LwPolyline(p) = find(&all, |e| matches!(e, EntityType::LwPolyline(p) if p.common.layer == ASFALT)) else { unreachable!() };
    assert!(p.is_closed);
    assert_eq!(data(&all[0]).get("cad_type"), None);
}

#[test]
fn geojson_export_from_before_the_marker_is_recognised() {
    let (drawing, message) = round_trip("geojson", |path| {
        let mut v: serde_json::Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        v.as_object_mut().unwrap().remove("openinfra");
        for f in v["features"].as_array_mut().unwrap() {
            let p = f["properties"].as_object_mut().unwrap();
            for k in ["cad_vorm", "teksthoogte", "teksthoek", "cad_kleur", "cad_lijntype"] {
                p.remove(k);
            }
        }
        std::fs::write(path, v.to_string()).unwrap();
    });
    assert!(message.contains("(versie 0)") || message.contains("(version 0)"), "{message}");
    let all = drawing.entities.lock().unwrap().clone();
    assert_eq!(all.len(), 9);
    assert!(all.iter().any(|e| matches!(e, EntityType::Text(t) if t.value == "Duiker D1" && t.common.layer == DUIKER_TEKST)));
}

/// A GeoPackage that is not ours, with several tables: all of them, one
/// layer each.
#[test]
fn foreign_geopackage_imports_all_its_tables() {
    let dir = temp("vreemd");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("vreemd.gpkg");
    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute_batch(include_str!("fixtures/geopackage/partial.sql")).unwrap();
    drop(db);
    let data = open_infra::gis::files::read(&path, None).unwrap();
    assert_eq!(data.features.len(), 3, "both tables");
    let s = Site { crs: "EPSG:2056".into(), origin_e: 2600000.0, origin_n: 1200000.0, ..Site::default() };
    let drawing = Arc::new(Drawing::default());
    let target = bridge::Target { sender: drawing.clone(), tab_id: 191100, unit_factor: 1.0, doc_path: None };
    bridge::with_command_context(target, Some(s.clone()), None, || bestand::import_path(&s, &path, None, &|_| {})).unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    let mut layers = drawing.layers.lock().unwrap().clone();
    layers.sort();
    assert_eq!(layers, ["GIS-VREEMD-A_MIX", "GIS-VREEMD-B_GOOD"]);
    assert!(drawing.entities.lock().unwrap().iter().all(|e| !data_has_table(e)), "the table is a layer, not object data");
}

fn data_has_table(e: &EntityType) -> bool {
    data(e).keys().any(|k| k.starts_with("__"))
}
