//! Een eigen GeoPackage- of GeoJSON-export komt via de echte bestandsimport
//! terug als de tekening: lagen met hun stijl, soorten elementen, teksten en
//! objectgegevens.
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use ocs_plugin_api::host::codec::entities::hatch::PolylineEdge;
use ocs_plugin_api::host::codec::entities::{
    Arc as CadArc, BoundaryEdge, BoundaryPath, Circle, Hatch, HatchPattern, HatchPatternLine, HatchStyleType, Insert, LwPolyline, MText, Point, Text, TextHorizontalAlignment, TextVerticalAlignment,
};
use ocs_plugin_api::host::codec::tables::{Layer, LineType, LineTypeElement};
use ocs_plugin_api::host::codec::objects::{ObjectType, SortEntitiesTable};
use ocs_plugin_api::host::codec::{CadDocument, Color, EntityType, Handle, Line, LineWeight, Vector2, Vector3};
use open_infra::{bestand, bridge, geoexport, gis::site::Site, library::infra::host::data};

#[path = "support/import_drawing.rs"]
mod import_drawing;
use import_drawing::Drawing;

#[path = "support/dwg.rs"]
mod dwg;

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

/// Export `doc` to a file `ext` as the export command does.
fn export(doc: &CadDocument, ext: &str) -> PathBuf {
    export_in(doc, ext, &site(), 1.0)
}

/// [`export`] of a drawing at `site` in units of `unit_factor` a metre.
fn export_in(doc: &CadDocument, ext: &str, s: &Site, unit_factor: f64) -> PathBuf {
    let feats = geoexport::features(doc, s, unit_factor, &geoexport::Options { round_trip: true, ..Default::default() });
    let styles = geoexport::styles(doc, &feats, unit_factor);
    let path = temp(&format!("export.{ext}"));
    if ext == "gpkg" {
        geoexport::geopackage(&feats, s, &path, &styles).unwrap();
    } else {
        std::fs::write(&path, geoexport::geojson(&feats, s, &styles).unwrap()).unwrap();
    }
    path
}

/// Import `path` into `drawing` (tab `tab_id`) through the real file import.
fn import(path: &Path, drawing: &Arc<Drawing>, tab_id: u64) -> String {
    import_in(path, drawing, tab_id, &site(), 1.0)
}

/// [`import`] into a drawing at `s` in units of `unit_factor` a metre.
fn import_in(path: &Path, drawing: &Arc<Drawing>, tab_id: u64, s: &Site, unit_factor: f64) -> String {
    let target = bridge::Target { sender: drawing.clone(), tab_id, unit_factor, doc_path: None, writes: Default::default() };
    let message = bridge::with_command_context(target, Some(s.clone()), None, || bestand::import_path(s, path, None, &|_| {})).unwrap();
    assert!(drawing.unexpected.lock().unwrap().is_empty(), "{:?}", drawing.unexpected.lock().unwrap());
    assert!(drawing.outside_group.lock().unwrap().is_empty(), "outside the undo step: {:?}", drawing.outside_group.lock().unwrap());
    message
}

/// Export the drawing to `ext` and import it back through the real file import.
fn round_trip(ext: &str, edit: impl FnOnce(&Path)) -> (Arc<Drawing>, String) {
    let path = export(&drawing(), ext);
    edit(&path);
    let drawing = Arc::new(Drawing::default());
    drawing.blocks.lock().unwrap().push("OI_SYMBOOL_BOOM".into());
    let message = import(&path, &drawing, 191000 + ext.len() as u64);
    let _ = std::fs::remove_file(&path);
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
    // The positions at full precision beside the rounded geometry.
    assert_restored(&drawing, &message, 1e-6);
}

/// Three observations in a millimetre drawing. The supplier already owns
/// a field called openaec:project_z. Only B and C have measured heights.
fn survey_heights(ext: &str) {
    let mut doc = CadDocument::new();
    for (number, x, z, recorded) in [("A", 1000.0, 0.0, None), ("B", 2000.0, 0.0, Some("0.000")), ("C", 3000.0, 304.8, Some("0.305"))] {
        let east = (104885.0 + x / 1000.0).to_string();
        let mut fields = vec![("puntnummer", number), ("x", east.as_str()), ("y", "425330"), ("openaec:project_z", "source")];
        if let Some(h) = recorded {
            fields.push(("z", h));
        }
        doc.add_entity(on(EntityType::Point(Point::from_coords(x, 0.0, z)), EIGEN, &fields)).unwrap();
    }
    let other = [("puntnummer", "D"), ("z", "supplier"), ("openaec:project_z", "source")];
    doc.add_entity(on(EntityType::Point(Point::from_coords(4000.0, 0.0, 0.0)), EIGEN, &other)).unwrap();
    let path = export_in(&doc, ext, &site(), 1000.0);
    if ext == "geojson" {
        let json: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        let height = json["openaec:project_z_property"].as_str().unwrap();
        let feature = |id: &str| json["features"].as_array().unwrap().iter().find(|f| f["properties"]["puntnummer"] == id).unwrap();
        assert_eq!(feature("A")["geometry"]["coordinates"].as_array().unwrap().len(), 2);
        assert!(feature("A")["properties"][height].is_null(), "A has no project height");
        assert_eq!(feature("B")["properties"][height], 0.0);
        assert_eq!(feature("C")["properties"][height], 0.3048);
    } else {
        let db = rusqlite::Connection::open(&path).unwrap();
        let z: i32 = db.query_row("SELECT z FROM gpkg_geometry_columns WHERE table_name='punten'", [], |r| r.get(0)).unwrap();
        assert_eq!(z, 2, "mixed XY and XYZ points need optional Z");
        for (number, expected) in [("A", None), ("B", Some(0.0)), ("C", Some(0.3048))] {
            let blob: Vec<u8> = db.query_row("SELECT geom FROM punten WHERE puntnummer=?1", [number], |r| r.get(0)).unwrap();
            let kind = u32::from_le_bytes(blob[9..13].try_into().unwrap());
            if let Some(height) = expected {
                assert_eq!(kind, 1001, "Point Z for {number}");
                assert_eq!(f64::from_le_bytes(blob[29..].try_into().unwrap()), height);
            } else {
                assert_eq!((kind, blob.len()), (1, 29), "2D Point for A");
            }
        }
    }
    // Export only A from the file again, without a CAD display Z in between.
    let read = open_infra::geoimport::read(&path, &site().crs).unwrap().unwrap();
    let a = read.features.iter().find(|f| f.props["puntnummer"] == "A").unwrap();
    let xy = path.with_extension("xy.gpkg");
    geoexport::geopackage(std::slice::from_ref(a), &site(), &xy, &geoexport::Styles::default()).unwrap();
    let db = rusqlite::Connection::open(&xy).unwrap();
    let z: i32 = db.query_row("SELECT z FROM gpkg_geometry_columns WHERE table_name='punten'", [], |r| r.get(0)).unwrap();
    assert_eq!(z, 0, "A alone has no Z");
    drop(db);
    std::fs::remove_file(xy).unwrap();

    let restore = |tab: u64, edited: bool| {
        let drawing = Arc::new(Drawing::default());
        let message = import_in(&path, &drawing, tab + ext.len() as u64, &site(), 1000.0);
        assert!(message.contains("Open Infra"), "{message}");
        let mut back = CadDocument::new();
        let mut selection = std::collections::HashSet::new();
        for e in drawing.entities.lock().unwrap().drain(..) {
            assert_eq!(e.common().layer, EIGEN);
            let attrs = data(&e);
            assert_eq!(attrs["openaec:project_z"], "source");
            let id = attrs["puntnummer"].as_str();
            let handle = back.add_entity(e).unwrap();
            if id == "D" {
                assert_eq!(attrs["z"], "supplier", "unrelated object data");
                continue;
            }
            if id == "C" && !edited {
                assert_eq!(attrs["z"], "0.305", "original rounded attribute");
            }
            if id == "B" && edited {
                assert_eq!(attrs["z"].parse::<f64>().unwrap(), 1.125, "updated survey attribute");
            }
            selection.insert(handle);
        }
        assert_eq!(back.model_space_entities().count(), 4);
        open_infra::civiel::terrein::points_from(&back, &selection)
    };
    let heights = restore(195_300, false);
    assert_eq!(heights.len(), 2);
    assert!(heights.iter().any(|p| close(p[0], 2000.0, 1e-5) && p[2] == 0.0));
    assert!(heights.iter().any(|p| close(p[0], 3000.0, 1e-5) && close(p[2], 304.8, 1e-9)));

    // A GIS editor supplies an explicit zero for A, changes B and drops
    // C's height, leaving the old survey attributes untouched.
    if ext == "geojson" {
        let mut json: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        let height = json["openaec:project_z_property"].as_str().unwrap().to_string();
        for f in json["features"].as_array_mut().unwrap() {
            f["properties"][&height] = match f["properties"]["puntnummer"].as_str() {
                Some("A") => 0.0.into(),
                Some("B") => 1.125.into(),
                Some("C") => serde_json::Value::Null,
                _ => continue,
            };
        }
        std::fs::write(&path, serde_json::to_vec(&json).unwrap()).unwrap();
    } else {
        let db = rusqlite::Connection::open(&path).unwrap();
        for id in ["A", "B", "C"] {
            let mut blob: Vec<u8> = db.query_row("SELECT geom FROM punten WHERE puntnummer=?1", [id], |r| r.get(0)).unwrap();
            if id == "A" {
                blob[9..13].copy_from_slice(&1001u32.to_le_bytes());
                blob.extend_from_slice(&0.0f64.to_le_bytes());
            } else if id == "C" {
                blob[9..13].copy_from_slice(&1u32.to_le_bytes());
                blob.truncate(29);
            } else {
                blob[29..].copy_from_slice(&1.125f64.to_le_bytes());
            }
            db.execute("UPDATE punten SET geom=?1 WHERE puntnummer=?2", rusqlite::params![blob, id]).unwrap();
        }
    }
    let heights = restore(195_400, true);
    assert_eq!(heights.len(), 2, "A gained a measured zero, C lost its height");
    assert!(heights.iter().any(|p| close(p[0], 1000.0, 1e-5) && p[2] == 0.0));
    assert!(heights.iter().any(|p| close(p[0], 2000.0, 1e-5) && close(p[2], 1125.0, 1e-9)));

    // Earlier v1 files used this same zero for an unknown observation.
    if ext == "geojson" {
        let mut json: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        json["openinfra"].as_object_mut().unwrap().remove("punt_z_optioneel");
        std::fs::write(&path, serde_json::to_vec(&json).unwrap()).unwrap();
    } else {
        let db = rusqlite::Connection::open(&path).unwrap();
        db.execute("UPDATE gpkg_metadata SET metadata=json_remove(metadata, '$.punt_z_optioneel')", []).unwrap();
    }
    let legacy = restore(195_500, true);
    std::fs::remove_file(path).unwrap();
    assert_eq!(legacy.len(), 1);
    assert!(close(legacy[0][0], 2000.0, 1e-5) && close(legacy[0][2], 1125.0, 1e-9));
}

#[test]
fn geojson_survey_heights_distinguish_zero_and_unknown() {
    survey_heights("geojson");
}

#[test]
fn geopackage_survey_heights_distinguish_zero_and_unknown() {
    survey_heights("gpkg");
}

#[test]
fn legacy_survey_heights_survive_dwg_except_when_replaced_by_an_explicit_gis_zero() {
    // Older drawings could keep a point's only elevation in the record.
    let mut doc = CadDocument::new();
    let a = EntityType::Point(Point::from_coords(115.0, -330.0, 0.0));
    let b = EntityType::Point(Point::from_coords(116.0, -330.0, 0.0));
    doc.add_entity(on(a, "B-XX-OG-HOOGTEPUNT-S", &[("x", "105000"), ("y", "425000"), ("z", "1.25")])).unwrap();
    doc.add_entity(on(b, "N-XX-MEETPUNT-S", &[("puntnummer", "12"), ("z", "0.0004")])).unwrap();

    let path = export(&dwg::reopen(doc), "geojson");
    let mut json: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    let height = json["openaec:project_z_property"].as_str().unwrap().to_string();
    let read = |file: &serde_json::Value| {
        let features = file["features"].as_array().unwrap();
        let z = |id: Option<&str>| {
            let f = features.iter().find(|f| f["properties"]["puntnummer"].as_str() == id).unwrap();
            f["properties"][&height].as_f64()
        };
        (z(None), z(Some("12")))
    };
    let before = read(&json);
    for f in json["features"].as_array_mut().unwrap() {
        if f["properties"]["puntnummer"] == "12" {
            f["properties"][&height] = 0.0.into();
        }
    }
    std::fs::write(&path, serde_json::to_vec(&json).unwrap()).unwrap();
    let drawing = Arc::new(Drawing::default());
    import(&path, &drawing, 195_620);
    std::fs::remove_file(path).unwrap();
    let mut doc = CadDocument::new();
    for e in drawing.entities.lock().unwrap().drain(..) {
        doc.add_entity(e).unwrap();
    }
    let path = export(&dwg::reopen(doc), "geojson");
    let after = read(&serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap());
    std::fs::remove_file(path).unwrap();
    assert_eq!((before, after), ((Some(1.25), Some(0.0004)), (Some(1.25), Some(0.0))));
}

/// An export from before the marker and the `cad_extra`, `teksthoogte` and
/// `teksthoek` fields: recognised by its fields, shapes from the geometry.
#[test]
fn geopackage_export_from_before_the_marker_is_recognised() {
    let (drawing, message) = round_trip("gpkg", |path| {
        let db = rusqlite::Connection::open(path).unwrap();
        db.execute_batch("DROP TABLE gpkg_metadata_reference; DROP TABLE gpkg_metadata; DELETE FROM gpkg_extensions;").unwrap();
        for table in ["punten", "lijnen", "vlakken"] {
            let cols: Vec<String> = db.prepare(&format!("SELECT * FROM {table} LIMIT 0")).unwrap().column_names().into_iter().map(str::to_string).collect();
            for c in cols.iter().filter(|c| matches!(c.as_str(), "cad_extra" | "teksthoogte" | "teksthoek")) {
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
            for k in ["cad_extra", "teksthoogte", "teksthoek"] {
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
    let target = bridge::Target { sender: drawing.clone(), tab_id: 191100, unit_factor: 1.0, doc_path: None, writes: Default::default() };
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

/// The layer `name` of `doc`, made when it lacks it.
fn layer<'a>(doc: &'a mut CadDocument, name: &str) -> &'a mut Layer {
    if doc.layers.get(name).is_none() {
        let _ = doc.layers.add(Layer::new(name));
    }
    doc.layers.get_mut(name).unwrap()
}

/// Object data named like a field the export makes, or with its `cad_`
/// prefix, comes back as it was, next to the element's own colour (#194).
#[test]
fn object_data_named_like_export_fields_comes_back() {
    let mut doc = CadDocument::new();
    let mut p = on(EntityType::Point(Point::at(Vector3::new(1.0, 2.0, 0.0))), EIGEN, &[("cad_inspectie", "2026"), ("cad_kleur", "rood"), ("laag", "eigen waarde")]);
    p.common_mut().color = Color::Index(3);
    doc.add_entity(p).unwrap();
    for ext in ["gpkg", "geojson"] {
        let path = export(&doc, ext);
        let drawing = Arc::new(Drawing::default());
        import(&path, &drawing, 194_100 + ext.len() as u64);
        let _ = std::fs::remove_file(&path);
        let all = drawing.entities.lock().unwrap().clone();
        assert_eq!(all.len(), 1, "{ext}");
        assert_eq!((all[0].common().layer.as_str(), all[0].common().color), (EIGEN, Color::Index(3)), "{ext}");
        let expected = BTreeMap::from([
            ("cad_inspectie".to_string(), "2026".to_string()),
            ("cad_kleur".to_string(), "rood".to_string()),
            ("laag".to_string(), "eigen waarde".to_string()),
        ]);
        assert_eq!(data(&all[0]), expected, "{ext}");
    }
}

/// A drawing that already has layer 0 (white) and a layer in another
/// linetype keeps those layers as they are; the restored elements look as
/// exported by carrying that style themselves (#194).
#[test]
fn existing_layers_keep_their_style_and_restored_elements_look_as_exported() {
    let mut source = CadDocument::new();
    layer(&mut source, "0").color = Color::Index(1);
    let own = layer(&mut source, EIGEN);
    own.color = Color::Index(5);
    own.line_type = "DASHED".into();
    source.add_entity(on(EntityType::Line(Line::from_points(Vector3::new(0.0, 0.0, 0.0), Vector3::new(10.0, 0.0, 0.0))), "0", &[])).unwrap();
    source.add_entity(on(EntityType::Line(Line::from_points(Vector3::new(0.0, 5.0, 0.0), Vector3::new(10.0, 5.0, 0.0))), EIGEN, &[])).unwrap();
    let mut green = on(EntityType::Line(Line::from_points(Vector3::new(0.0, 9.0, 0.0), Vector3::new(10.0, 9.0, 0.0))), EIGEN, &[]);
    green.common_mut().color = Color::Index(3);
    source.add_entity(green).unwrap();
    let path = export(&source, "gpkg");

    let mut target = CadDocument::new();
    layer(&mut target, "0").color = Color::Index(7);
    let theirs = layer(&mut target, EIGEN);
    theirs.color = Color::Index(5);
    theirs.line_type = "Continuous".into();
    let drawing = Arc::new(Drawing::with_tables(194_200, target));
    let message = import(&path, &drawing, 194_200);
    let _ = std::fs::remove_file(&path);

    let configs = drawing.layer_configs.lock().unwrap().clone();
    assert!(configs.iter().all(|c| c.name != "0" && c.name != EIGEN), "existing layers are not made again: {configs:#?}");
    let all = drawing.entities.lock().unwrap().clone();
    let on_y = |y: f64| find(&all, |e| matches!(e, EntityType::Line(l) if close(l.start.y, y, 1e-6))).common().clone();
    let zero = on_y(0.0);
    assert_eq!(zero.color, Color::Index(1), "red as exported, the layer stays white: {message}");
    assert!(zero.linetype.is_empty() || zero.linetype.eq_ignore_ascii_case("ByLayer"), "{zero:?}");
    let by_layer = on_y(5.0);
    assert_eq!((by_layer.color, by_layer.linetype.as_str()), (Color::ByLayer, "DASHED"), "the same colour stays ByLayer");
    let green = on_y(9.0);
    assert_eq!((green.color, green.linetype.as_str()), (Color::Index(3), "DASHED"), "an own colour stays");
    assert!(message.contains(EIGEN) && message.contains("0 "), "the message names the layers: {message}");
}

/// Linetypes a layer or an element uses come with the export and are
/// defined before they are used (#194).
#[test]
fn custom_linetypes_come_back_with_their_pattern() {
    let mut doc = CadDocument::new();
    let mut dash = LineType::new("PROJECT_DASH_7");
    dash.add_element(LineTypeElement::dash(2.0));
    dash.add_element(LineTypeElement::space(1.0));
    let _ = doc.line_types.add(dash);
    let mut dot = LineType::new("PROJECT_DOT_3");
    dot.add_element(LineTypeElement::dash(0.5));
    dot.add_element(LineTypeElement::space(0.25));
    dot.add_element(LineTypeElement::dot());
    dot.add_element(LineTypeElement::space(0.25));
    let _ = doc.line_types.add(dot);
    layer(&mut doc, "MIJN-STREEP").line_type = "PROJECT_DASH_7".into();
    doc.add_entity(on(EntityType::Line(Line::from_points(Vector3::new(0.0, 0.0, 0.0), Vector3::new(10.0, 0.0, 0.0))), "MIJN-STREEP", &[])).unwrap();
    let mut dotted = on(EntityType::Line(Line::from_points(Vector3::new(0.0, 5.0, 0.0), Vector3::new(10.0, 5.0, 0.0))), EIGEN, &[]);
    dotted.common_mut().linetype = "PROJECT_DOT_3".into();
    doc.add_entity(dotted).unwrap();
    for ext in ["gpkg", "geojson"] {
        let path = export(&doc, ext);
        let drawing = Arc::new(Drawing::default());
        import(&path, &drawing, 194_250 + ext.len() as u64);
        let _ = std::fs::remove_file(&path);
        let linetypes = drawing.linetypes.lock().unwrap().clone();
        assert_eq!(linetypes, vec![("PROJECT_DASH_7".to_string(), vec![2.0, -1.0]), ("PROJECT_DOT_3".to_string(), vec![0.5, -0.25, 0.0, -0.25])], "{ext}");
        let configs = drawing.layer_configs.lock().unwrap().clone();
        assert_eq!(configs.iter().find(|c| c.name == "MIJN-STREEP").unwrap().linetype.as_deref(), Some("PROJECT_DASH_7"), "{ext}");
        let all = drawing.entities.lock().unwrap().clone();
        assert!(all.iter().any(|e| e.common().linetype == "PROJECT_DOT_3"), "{ext}");
    }
}

/// A survey symbol the drawing lacks is made inside the restore's undo
/// step, and made again when an undo took it away (#194).
#[test]
fn missing_survey_symbol_is_made_inside_the_restore_and_again_after_undo() {
    let mut doc = CadDocument::new();
    doc.add_entity(on(EntityType::Insert(Insert::new("OI_SYMBOOL_BOOM", Vector3::new(1.0, 1.0, 0.0))), DUIKER, &[("soort", "eik")])).unwrap();
    let path = export(&doc, "gpkg");
    let drawing = Arc::new(Drawing::default());
    let check = |drawing: &Drawing| {
        assert_eq!(drawing.blocks.lock().unwrap().clone(), ["OI_SYMBOOL_BOOM"]);
        assert_eq!(drawing.undo.lock().unwrap().len(), 1, "one undo step");
        let all = drawing.entities.lock().unwrap().clone();
        assert_eq!(all.len(), 1, "the block's own elements went into it: {all:#?}");
        assert!(matches!(&all[0], EntityType::Insert(i) if i.block_name == "OI_SYMBOOL_BOOM"));
    };
    import(&path, &drawing, 194_300);
    check(drawing.as_ref());
    // Undo takes the step away, block and all; a second restore makes it again.
    drawing.blocks.lock().unwrap().clear();
    drawing.entities.lock().unwrap().clear();
    drawing.undo.lock().unwrap().clear();
    import(&path, &drawing, 194_300);
    let _ = std::fs::remove_file(&path);
    check(drawing.as_ref());
}

/// A drawing that already defines a linetype by the exported name with
/// another pattern keeps it; the exported pattern comes back under a free
/// name, which the restored layer and element use, and the message says
/// so. The same pattern is used as it is (#194).
#[test]
fn existing_linetype_with_another_pattern_is_not_substituted() {
    let mut source = CadDocument::new();
    let mut dash = LineType::new("PROJECT_DASH_7");
    dash.add_element(LineTypeElement::dash(2.0));
    dash.add_element(LineTypeElement::space(1.0));
    let _ = source.line_types.add(dash);
    layer(&mut source, "MIJN-STREEP").line_type = "PROJECT_DASH_7".into();
    source.add_entity(on(EntityType::Line(Line::from_points(Vector3::new(0.0, 0.0, 0.0), Vector3::new(10.0, 0.0, 0.0))), "MIJN-STREEP", &[])).unwrap();
    let mut own = on(EntityType::Line(Line::from_points(Vector3::new(0.0, 5.0, 0.0), Vector3::new(10.0, 5.0, 0.0))), EIGEN, &[]);
    own.common_mut().linetype = "PROJECT_DASH_7".into();
    source.add_entity(own).unwrap();
    let path = export(&source, "gpkg");
    let template = |pattern: [f64; 2]| {
        let mut doc = CadDocument::new();
        let mut lt = LineType::new("PROJECT_DASH_7");
        lt.add_element(LineTypeElement::dash(pattern[0]));
        lt.add_element(LineTypeElement::space(pattern[1]));
        let _ = doc.line_types.add(lt);
        doc
    };

    let drawing = Arc::new(Drawing::with_tables(194_400, template([5.0, 5.0])));
    let message = import(&path, &drawing, 194_400);
    assert_eq!(drawing.linetypes.lock().unwrap().clone(), vec![("PROJECT_DASH_7~2".to_string(), vec![2.0, -1.0])], "{message}");
    let configs = drawing.layer_configs.lock().unwrap().clone();
    assert_eq!(configs.iter().find(|c| c.name == "MIJN-STREEP").unwrap().linetype.as_deref(), Some("PROJECT_DASH_7~2"));
    let all = drawing.entities.lock().unwrap().clone();
    assert!(all.iter().any(|e| e.common().layer == EIGEN && e.common().linetype == "PROJECT_DASH_7~2"), "{all:#?}");
    assert!(all.iter().all(|e| e.common().linetype != "PROJECT_DASH_7"));
    assert!(message.contains("PROJECT_DASH_7~2"), "{message}");

    let same = Arc::new(Drawing::with_tables(194_401, template([2.0, 1.0])));
    let message = import(&path, &same, 194_401);
    let _ = std::fs::remove_file(&path);
    assert!(same.linetypes.lock().unwrap().is_empty(), "{message}");
    assert_eq!(same.layer_configs.lock().unwrap().iter().find(|c| c.name == "MIJN-STREEP").unwrap().linetype.as_deref(), Some("PROJECT_DASH_7"));
    assert!(!message.contains("~2"), "{message}");
}

/// Undo of a restore takes away the survey symbol block it made; the next
/// coded survey import (`CIV_POINTS_IMPORT CODES=JA`) asks the drawing and
/// makes it again (#194).
#[test]
fn survey_import_after_an_undone_restore_makes_its_symbol_again() {
    let mut doc = CadDocument::new();
    doc.add_entity(on(EntityType::Insert(Insert::new("OI_SYMBOOL_BOOM", Vector3::new(1.0, 1.0, 0.0))), DUIKER, &[])).unwrap();
    let path = export(&doc, "gpkg");
    let drawing = Arc::new(Drawing::default());
    import(&path, &drawing, 194_500);
    let _ = std::fs::remove_file(&path);
    assert_eq!(drawing.blocks.lock().unwrap().clone(), ["OI_SYMBOOL_BOOM"]);
    // Undo: the step goes, block and all.
    drawing.blocks.lock().unwrap().clear();
    drawing.entities.lock().unwrap().clear();

    let dir = temp("meting");
    std::fs::create_dir_all(&dir).unwrap();
    let points = dir.join("punten.csv");
    let codes = dir.join("codes.json");
    std::fs::write(&points, "1,105000,425000,1,BM\n").unwrap();
    std::fs::write(&codes, r#"{"versie":1,"stuurcodes":{},"codes":[{"code":"BM","soort":"punt","laag":"OI-BOMEN","symbool":"boom"}]}"#).unwrap();
    let s = site();
    let survey = || {
        let target = bridge::Target { sender: drawing.clone(), tab_id: 194_500, unit_factor: 1.0, doc_path: None, writes: Default::default() };
        bridge::with_command_context(target, Some(s.clone()), None, || {
            open_infra::civiel::landmeten::import_coded(&points, &open_infra::civiel::CivielOptions::default(), Some(open_infra::civiel::landmeten::CodeOptions { table: Some(codes.clone()) }))
        })
    };
    let result = survey();
    let message = result.unwrap();
    assert!(drawing.unexpected.lock().unwrap().is_empty(), "{:?}", drawing.unexpected.lock().unwrap());
    assert_eq!(drawing.blocks.lock().unwrap().clone(), ["OI_SYMBOOL_BOOM"], "the block is made again: {message}");
    let all = drawing.entities.lock().unwrap().clone();
    assert!(all.iter().any(|e| matches!(e, EntityType::Insert(i) if i.block_name == "OI_SYMBOOL_BOOM")), "{all:#?}");
    // The user changes the block's description or explodability; the next
    // survey import only asks whether the block is there and leaves its
    // settings as they are (a new block is made to scale uniformly).
    drawing.block_changes.lock().unwrap().clear();
    let again = survey();
    let _ = std::fs::remove_dir_all(&dir);
    again.unwrap();
    assert!(drawing.unexpected.lock().unwrap().is_empty(), "{:?}", drawing.unexpected.lock().unwrap());
    assert_eq!(drawing.blocks.lock().unwrap().clone(), ["OI_SYMBOOL_BOOM"]);
    assert!(drawing.block_changes.lock().unwrap().is_empty(), "settings of the existing block changed: {:?}", drawing.block_changes.lock().unwrap());
}

/// A survey symbol keeps its size on paper: 1:500 in a metre drawing
/// (scale 0.5) comes back as 500 in a millimetre drawing (#194).
#[test]
fn survey_symbol_from_a_metre_drawing_restores_at_scale_in_millimetres() {
    let mut doc = CadDocument::new();
    doc.add_entity(on(EntityType::Insert(Insert::new("OI_SYMBOOL_BOOM", Vector3::new(1.0, 1.0, 0.0)).with_scale(0.5, 0.5, 0.5)), DUIKER, &[])).unwrap();
    let path = export(&doc, "gpkg");
    let drawing = Arc::new(Drawing::default());
    drawing.blocks.lock().unwrap().push("OI_SYMBOOL_BOOM".into());
    import_in(&path, &drawing, 194_600, &site(), 1000.0);
    let _ = std::fs::remove_file(&path);
    let all = drawing.entities.lock().unwrap().clone();
    let EntityType::Insert(i) = &all[0] else { panic!("{all:#?}") };
    assert_eq!((i.x_scale(), i.y_scale()), (500.0, 500.0));
    assert!(close(i.insert_point.x, 1000.0, 1e-6), "{:?}", i.insert_point);
}

/// A line and a bulged polyline that share an end in a Web Mercator
/// drawing still share it after a GeoJSON export and restore: both come
/// from the full-precision positions, not one from the rounded longitude
/// and latitude (#194).
#[test]
fn geojson_restore_keeps_shared_ends_together() {
    let mercator = Site { crs: "EPSG:3857".into(), absolute: true, ..Site::default() };
    let shared = Vector3::new(500000.123456, 6800000.654321, 0.0);
    let mut doc = CadDocument::new();
    doc.add_entity(on(EntityType::Line(Line::from_points(Vector3::new(499990.0, 6800000.0, 0.0), shared)), EIGEN, &[])).unwrap();
    let mut bulge = LwPolyline::new();
    bulge.add_point_with_bulge(Vector2::new(shared.x, shared.y), 0.5);
    bulge.add_point_with_bulge(Vector2::new(500010.0, 6800000.0), 0.0);
    doc.add_entity(on(EntityType::LwPolyline(bulge), EIGEN, &[])).unwrap();
    let path = export_in(&doc, "geojson", &mercator, 1.0);
    let drawing = Arc::new(Drawing::default());
    import_in(&path, &drawing, 194_700, &mercator, 1.0);
    let _ = std::fs::remove_file(&path);
    let all = drawing.entities.lock().unwrap().clone();
    let EntityType::Line(l) = find(&all, |e| matches!(e, EntityType::Line(_))) else { unreachable!() };
    let EntityType::LwPolyline(p) = find(&all, |e| matches!(e, EntityType::LwPolyline(_))) else { unreachable!() };
    let v = p.vertices[0].location;
    assert!(close(l.end.x, v.x, 1e-9) && close(l.end.y, v.y, 1e-9), "{:?} {v:?}", l.end);
    assert!(close(l.end.x, shared.x, 1e-6) && close(l.end.y, shared.y, 1e-6), "{:?}", l.end);
}

/// A GeoPackage the released exporter wrote (before the marker) for a
/// point with object data `Cad_Type=inspection`: that took the `cad_type`
/// column, so the file is not put back as a drawing but read as GIS data,
/// with every element and its attributes, as before (#194).
#[test]
fn released_geopackage_with_a_column_collision_reads_as_gis_data() {
    let dir = temp("legacy-collision");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("export.gpkg");
    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute_batch(include_str!("fixtures/geopackage/released_export_collision.sql")).unwrap();
    drop(db);
    let drawing = Arc::new(Drawing::default());
    let message = import(&path, &drawing, 194_800);
    let _ = std::fs::remove_dir_all(&dir);
    assert!(!message.contains("Open Infra"), "{message}");
    let all = drawing.entities.lock().unwrap().clone();
    let inspection = all.iter().filter(|e| data(e).get("cad_type").map(String::as_str) == Some("inspection")).count();
    assert!(inspection >= 1, "the point and its attributes are there: {all:#?}");
    assert!(all.iter().any(|e| data(e).get("put").map(String::as_str) == Some("P-12")));
    assert!(all.iter().any(|e| data(e).get("bron").map(String::as_str) == Some("BGT")), "the line too");
}

/// A GeoPackage the released exporter wrote for a single point whose
/// object data `Cad_Type=tekst` took the `cad_type` column: a valid kind,
/// but the point has no `tekst`, so it is no text of the export. The file
/// is read as GIS data, as before, the point and its attributes kept
/// (#194).
#[test]
fn released_geopackage_whose_collision_names_a_kind_reads_as_gis_data() {
    let dir = temp("legacy-collision-kind");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("export.gpkg");
    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute_batch(include_str!("fixtures/geopackage/released_export_collision_kind.sql")).unwrap();
    drop(db);
    let drawing = Arc::new(Drawing::default());
    let message = import(&path, &drawing, 194_850);
    let _ = std::fs::remove_dir_all(&dir);
    assert!(!message.contains("Open Infra"), "{message}");
    let all = drawing.entities.lock().unwrap().clone();
    assert!(all.iter().all(|e| !matches!(e, EntityType::Text(_) | EntityType::MText(_))), "no empty text: {all:#?}");
    let point = find(&all, |e| data(e).get("put").map(String::as_str) == Some("P-12"));
    assert_eq!(data(point).get("cad_type").map(String::as_str), Some("tekst"), "the attribute stays: {all:#?}");
    assert!(all.iter().any(|e| data(e).get("bron").map(String::as_str) == Some("BGT")), "the line too");
}

/// An RD drawing exported to GeoJSON with one RD transformation (say,
/// before the NSGI correction grid was there) and reopened with another
/// (the grid installed): its longitudes and latitudes differ some
/// centimetres from what the reopening computes from the full-precision
/// positions. The positions still hold, so a line and a bulged polyline
/// that shared an end still share it; an edit elsewhere is still seen
/// (#194).
#[test]
fn geojson_restore_in_rd_keeps_shared_ends_whatever_the_grid() {
    let shared = Vector3::new(123.456789, 45.678912, 0.0);
    let mut doc = CadDocument::new();
    doc.add_entity(on(EntityType::Line(Line::from_points(Vector3::new(100.0, 40.0, 0.0), shared)), EIGEN, &[])).unwrap();
    let mut bulge = LwPolyline::new();
    bulge.add_point_with_bulge(Vector2::new(shared.x, shared.y), 0.5);
    bulge.add_point_with_bulge(Vector2::new(140.0, 40.0), 0.0);
    doc.add_entity(on(EntityType::LwPolyline(bulge), EIGEN, &[])).unwrap();
    let path = export(&doc, "geojson");
    let written: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    let _ = std::fs::remove_file(&path);
    // Another transformation at export: every longitude and latitude some
    // centimetres off (5e-7 degrees: about 3 cm east, 6 cm north), as the
    // correction grid makes them, the file otherwise as that export wrote it.
    let shifted = |v: &serde_json::Value, check: bool| -> serde_json::Value {
        let mut v = v.clone();
        for f in v["features"].as_array_mut().unwrap() {
            fn shift(c: &mut serde_json::Value) {
                match c.as_array_mut() {
                    Some(a) if a.first().is_some_and(serde_json::Value::is_number) => {
                        for x in a.iter_mut().take(2) {
                            *x = serde_json::json!(((x.as_f64().unwrap() + 5e-7) * 1e8).round() / 1e8);
                        }
                    }
                    Some(a) => a.iter_mut().for_each(shift),
                    None => {}
                }
            }
            shift(&mut f["geometry"]["coordinates"]);
            if check {
                let mut extra: serde_json::Value = serde_json::from_str(f["properties"]["cad_extra"].as_str().unwrap()).unwrap();
                extra["xy_controle"] = geoexport::geometry_check(&f["geometry"]).into();
                f["properties"]["cad_extra"] = extra.to_string().into();
            }
        }
        v
    };
    let reopen = |file: &serde_json::Value, tab: u64| {
        let path = temp("rd-grid.geojson");
        std::fs::write(&path, file.to_string()).unwrap();
        let drawing = Arc::new(Drawing::default());
        import(&path, &drawing, tab);
        let _ = std::fs::remove_file(&path);
        let all = drawing.entities.lock().unwrap().clone();
        let EntityType::Line(l) = find(&all, |e| matches!(e, EntityType::Line(_))).clone() else { unreachable!() };
        let EntityType::LwPolyline(p) = find(&all, |e| matches!(e, EntityType::LwPolyline(_))).clone() else { unreachable!() };
        (l, p)
    };
    let (l, p) = reopen(&shifted(&written, true), 194_900);
    let v = p.vertices[0].location;
    assert!(close(l.end.x, v.x, 1e-9) && close(l.end.y, v.y, 1e-9), "{:?} {v:?}", l.end);
    assert!(close(l.end.x, shared.x, 1e-6) && close(l.end.y, shared.y, 1e-6), "{:?}", l.end);
    // Moved elsewhere (the geometry no longer the one written): the moved
    // geometry holds, for the line and for the bulged polyline, which is
    // rebuilt from its moved points instead of its old exact shape; they
    // still share their end.
    let (l, p) = reopen(&shifted(&written, false), 194_901);
    assert!((l.end.x - shared.x).hypot(l.end.y - shared.y) > 0.01, "{:?}", l.end);
    let v = p.vertices[0].location;
    assert!((v.x - shared.x).hypot(v.y - shared.y) > 0.01, "the polyline moved too: {v:?}");
    let last = p.vertices.last().unwrap().location;
    assert!((last.x - 140.0).hypot(last.y - 40.0) > 0.01, "{last:?}");
    assert!(close(l.end.x, v.x, 1e-6) && close(l.end.y, v.y, 1e-6), "{:?} {v:?}", l.end);
}

/// An export that has both `PROJECT_DASH_7` and `PROJECT_DASH_7~2` (a
/// drawing restored before), with different patterns, into a drawing that
/// has `PROJECT_DASH_7` with a third: the exported `PROJECT_DASH_7` comes
/// under a name the export does not use, and `PROJECT_DASH_7~2` under its
/// own, each with its own pattern (#194).
#[test]
fn linetype_alias_leaves_the_exports_own_names_free() {
    let mut source = CadDocument::new();
    for (name, dash) in [("PROJECT_DASH_7", 2.0), ("PROJECT_DASH_7~2", 3.0)] {
        let mut lt = LineType::new(name);
        lt.add_element(LineTypeElement::dash(dash));
        lt.add_element(LineTypeElement::space(1.0));
        let _ = source.line_types.add(lt);
    }
    for (y, name) in [(0.0, "PROJECT_DASH_7"), (5.0, "PROJECT_DASH_7~2")] {
        let mut l = on(EntityType::Line(Line::from_points(Vector3::new(0.0, y, 0.0), Vector3::new(10.0, y, 0.0))), EIGEN, &[]);
        l.common_mut().linetype = name.into();
        source.add_entity(l).unwrap();
    }
    let path = export(&source, "gpkg");
    let mut template = CadDocument::new();
    let mut lt = LineType::new("PROJECT_DASH_7");
    lt.add_element(LineTypeElement::dash(5.0));
    lt.add_element(LineTypeElement::space(5.0));
    let _ = template.line_types.add(lt);
    let drawing = Arc::new(Drawing::with_tables(194_950, template));
    let message = import(&path, &drawing, 194_950);
    let _ = std::fs::remove_file(&path);
    let mut made = drawing.linetypes.lock().unwrap().clone();
    made.sort_by(|a, b| a.0.cmp(&b.0));
    assert_eq!(made, vec![("PROJECT_DASH_7~2".to_string(), vec![3.0, -1.0]), ("PROJECT_DASH_7~3".to_string(), vec![2.0, -1.0])], "{message}");
    let all = drawing.entities.lock().unwrap().clone();
    let on_y = |y: f64| find(&all, |e| matches!(e, EntityType::Line(l) if close(l.start.y, y, 1e-6))).common().linetype.clone();
    assert_eq!((on_y(0.0).as_str(), on_y(5.0).as_str()), ("PROJECT_DASH_7~3", "PROJECT_DASH_7~2"), "{message}");
}

/// A hatch with an island, filled through it (style Ignore), and a crossed
/// (double) pattern comes back as it was, not with the default fill that
/// cuts a hole and one family of lines (#194).
#[test]
fn hatch_style_and_double_pattern_come_back() {
    let square = |a: f64, b: f64| vec![Vector2::new(a, a), Vector2::new(b, a), Vector2::new(b, b), Vector2::new(a, b)];
    let mut pattern = HatchPattern::new("ANSI31");
    pattern.add_line(HatchPatternLine { angle: 45f64.to_radians(), base_point: Vector2::new(0.0, 0.0), offset: Vector2::new(-0.5, 0.5), dash_lengths: Vec::new() });
    let mut hatch = Hatch::with_pattern(pattern);
    hatch.style = HatchStyleType::Ignore;
    hatch.is_double = true;
    let mut outer = BoundaryPath::external();
    outer.add_edge(BoundaryEdge::Polyline(PolylineEdge::new(square(0.0, 10.0), true)));
    let mut inner = BoundaryPath::new();
    inner.add_edge(BoundaryEdge::Polyline(PolylineEdge::new(square(3.0, 7.0), true)));
    hatch.paths = vec![outer, inner];
    let mut solid = Hatch::solid();
    solid.style = HatchStyleType::Outer;
    let mut ring = BoundaryPath::external();
    ring.add_edge(BoundaryEdge::Polyline(PolylineEdge::new(square(20.0, 30.0), true)));
    solid.paths = vec![ring];
    let mut doc = CadDocument::new();
    doc.add_entity(on(EntityType::Hatch(Box::new(hatch)), EIGEN, &[])).unwrap();
    doc.add_entity(on(EntityType::Hatch(Box::new(solid)), EIGEN, &[])).unwrap();
    for ext in ["gpkg", "geojson"] {
        let path = export(&doc, ext);
        let drawing = Arc::new(Drawing::default());
        import(&path, &drawing, 194_960 + ext.len() as u64);
        let _ = std::fs::remove_file(&path);
        let all = drawing.entities.lock().unwrap().clone();
        let EntityType::Hatch(h) = find(&all, |e| matches!(e, EntityType::Hatch(h) if !h.is_solid)) else { unreachable!() };
        assert_eq!((h.style, h.is_double, h.paths.len()), (HatchStyleType::Ignore, true, 2), "{ext}");
        let EntityType::Hatch(s) = find(&all, |e| matches!(e, EntityType::Hatch(h) if h.is_solid)) else { unreachable!() };
        assert_eq!((s.style, s.is_double), (HatchStyleType::Outer, false), "{ext}");
    }
}

/// A GeoJSON the export wrote before the marker kept every name as it was
/// and its own fields over object data of the same name: a survey point
/// with a note `tekst` is a point with that note, not a reason to read the
/// file as plain GIS data, and the arc beside it comes back as an arc on
/// its own layer (#194).
#[test]
fn legacy_geojson_point_with_a_tekst_attribute_comes_back() {
    let mut doc = CadDocument::new();
    doc.add_entity(on(EntityType::Point(Point::at(Vector3::new(3.0, 4.0, 0.0))), EIGEN, &[("tekst", "Duiker gecontroleerd")])).unwrap();
    let mut arc = CadArc::new();
    arc.center = Vector3::new(60.0, 0.0, 0.0);
    arc.radius = 4.0;
    arc.start_angle = 0.25;
    arc.end_angle = 2.0;
    doc.add_entity(on(EntityType::Arc(arc), DUIKER, &[])).unwrap();
    let path = export(&doc, "geojson");
    // As that export wrote it: no marker, no restore fields.
    let mut v: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    v.as_object_mut().unwrap().remove("openinfra");
    for f in v["features"].as_array_mut().unwrap() {
        f["properties"].as_object_mut().unwrap().remove("cad_extra");
    }
    let point = v["features"].as_array().unwrap().iter().find(|f| f["properties"]["cad_type"] == "punt").unwrap();
    assert_eq!(point["properties"]["tekst"], "Duiker gecontroleerd", "the fixture: a point with a note tekst");
    std::fs::write(&path, v.to_string()).unwrap();
    let drawing = Arc::new(Drawing::default());
    let message = import(&path, &drawing, 194_970);
    let _ = std::fs::remove_file(&path);
    assert!(message.contains("(versie 0)") || message.contains("(version 0)"), "{message}");
    let all = drawing.entities.lock().unwrap().clone();
    let p = find(&all, |e| matches!(e, EntityType::Point(_)));
    assert_eq!(p.common().layer, EIGEN);
    assert_eq!(data(p), BTreeMap::from([("tekst".to_string(), "Duiker gecontroleerd".to_string())]));
    let EntityType::Arc(r) = find(&all, |e| matches!(e, EntityType::Arc(_))) else { unreachable!() };
    assert_eq!(r.common.layer, DUIKER);
    assert!(close(r.radius, 4.0, 1e-2) && close(r.center.x, 60.0, 1e-2), "{r:?}");
}

/// A GeoPackage the released exporter wrote for a straight polyline of
/// three points with object data `Cad_Type=boog`: that took the
/// `cad_type` column. No arc goes through those points, so the file is no
/// drawing to put back: it is read as GIS data, the polyline with its
/// points and attributes (#194).
#[test]
fn released_geopackage_whose_collision_names_an_arc_keeps_the_polyline() {
    let dir = temp("legacy-collision-arc");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("export.gpkg");
    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute_batch(include_str!("fixtures/geopackage/released_export_collision_kind.sql")).unwrap();
    // The point as that export made it, so only the line can tell.
    db.execute_batch("UPDATE punten SET cad_type = 'punt'").unwrap();
    // GeoPackage header (little endian, no envelope, EPSG:28992) and a
    // LINESTRING Z of three points on one straight line.
    let mut blob = vec![0x47, 0x50, 0, 1];
    blob.extend(28992i32.to_le_bytes());
    blob.push(1);
    blob.extend(1002u32.to_le_bytes());
    blob.extend(3u32.to_le_bytes());
    for x in [104885.0f64, 104890.0, 104895.0] {
        for v in [x, 425330.0, 0.0] {
            blob.extend(v.to_le_bytes());
        }
    }
    db.execute("UPDATE lijnen SET cad_type = 'boog', geom = ?1", rusqlite::params![blob]).unwrap();
    drop(db);
    let drawing = Arc::new(Drawing::default());
    let message = import(&path, &drawing, 194_980);
    let _ = std::fs::remove_dir_all(&dir);
    assert!(!message.contains("Open Infra"), "{message}");
    let all = drawing.entities.lock().unwrap().clone();
    assert!(all.iter().all(|e| !matches!(e, EntityType::Arc(_))), "{all:#?}");
    let line = find(&all, |e| data(e).get("bron").map(String::as_str) == Some("BGT"));
    assert_eq!(data(line).get("cad_type").map(String::as_str), Some("boog"), "the attribute stays");
    let EntityType::LwPolyline(p) = line else { panic!("{line:?}") };
    assert_eq!(p.vertices.len(), 3);
    assert!(close(p.vertices[2].location.x, 10.0, 1e-6) && close(p.vertices[2].location.y, 0.0, 1e-6), "{p:?}");
    assert!(all.iter().any(|e| data(e).get("put").map(String::as_str) == Some("P-12")), "the point too");
}

/// `GIS_FILE_IMPORT` with an explicit CRS uses it, also for an export: a
/// GeoPackage of RD coordinates labelled Web Mercator is read as GIS data
/// in RD and lands where it belongs, not restored from the wrong label
/// (#194).
#[test]
fn explicit_crs_overrides_the_label_of_an_export() {
    let path = export(&drawing(), "gpkg");
    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute_batch("UPDATE gpkg_geometry_columns SET srs_id = 3857; UPDATE gpkg_contents SET srs_id = 3857;").unwrap();
    drop(db);
    let s = site();
    let drawing = Arc::new(Drawing::default());
    let target = bridge::Target { sender: drawing.clone(), tab_id: 194_990, unit_factor: 1.0, doc_path: None, writes: Default::default() };
    let message = bridge::with_command_context(target, Some(s.clone()), None, || bestand::import_path(&s, &path, Some("EPSG:28992"), &|_| {})).unwrap();
    let _ = std::fs::remove_file(&path);
    assert!(!message.contains("Open Infra"), "a plain GIS import: {message}");
    let all = drawing.entities.lock().unwrap().clone();
    // The line from (0, 0) to (10, 0), where the drawing had it.
    assert!(
        all.iter().any(|e| matches!(e, EntityType::LwPolyline(p) if data(e).get("bron").map(String::as_str) == Some("BGT")
            && p.vertices.iter().any(|v| close(v.location.x, 10.0, 1e-6) && close(v.location.y, 0.0, 1e-6)))),
        "{all:#?}"
    );
}

/// A GeoPackage geometry blob as the export writes it (no envelope, one
/// little-endian polygon, line or point with heights), each position `i`
/// (x, y) through `edit`.
fn edited_blob(blob: &[u8], edit: impl Fn(usize, [f64; 2]) -> [f64; 2]) -> Vec<u8> {
    let mut b = blob.to_vec();
    let kind = u32::from_le_bytes(b[9..13].try_into().unwrap());
    let starts: Vec<usize> = match kind {
        1001 => vec![13],
        1002 => (0..u32::from_le_bytes(b[13..17].try_into().unwrap()) as usize).map(|i| 17 + 24 * i).collect(),
        1003 => {
            let (rings, mut at, mut out) = (u32::from_le_bytes(b[13..17].try_into().unwrap()), 17, Vec::new());
            for _ in 0..rings {
                let n = u32::from_le_bytes(b[at..at + 4].try_into().unwrap()) as usize;
                out.extend((0..n).map(|i| at + 4 + 24 * i));
                at += 4 + 24 * n;
            }
            out
        }
        k => panic!("geometry type {k}"),
    };
    for (i, s) in starts.into_iter().enumerate() {
        let get = |o: usize| f64::from_le_bytes(b[s + o..s + o + 8].try_into().unwrap());
        let q = edit(i, [get(0), get(8)]);
        b[s..s + 8].copy_from_slice(&q[0].to_le_bytes());
        b[s + 8..s + 16].copy_from_slice(&q[1].to_le_bytes());
    }
    b
}

fn moved_blob(blob: &[u8], dx: f64) -> Vec<u8> {
    edited_blob(blob, |_, p| [p[0] + dx, p[1]])
}

/// Edit the geometry of the one element of kind `kind` in `table`.
fn edit_geometry(path: &Path, table: &str, kind: &str, edit: impl FnOnce(&[u8]) -> Vec<u8>) {
    let db = rusqlite::Connection::open(path).unwrap();
    let (fid, blob): (i64, Vec<u8>) = db.query_row(&format!("SELECT fid, geom FROM {table} WHERE cad_type = ?1"), [kind], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
    db.execute(&format!("UPDATE {table} SET geom = ?1 WHERE fid = ?2"), rusqlite::params![edit(&blob), fid]).unwrap();
}

/// A circle moved in a GIS editor and saved in the same GeoPackage comes
/// back where it was moved to, not where the export had it; the elements
/// left alone keep their exact shape (#194).
#[test]
fn circle_moved_in_the_geopackage_comes_back_where_it_was_moved() {
    let (drawing, message) = round_trip("gpkg", |path| edit_geometry(path, "vlakken", "cirkel", |b| moved_blob(b, 5.0)));
    let all = drawing.entities.lock().unwrap().clone();
    let EntityType::Circle(c) = find(&all, |e| matches!(e, EntityType::Circle(_) if data(e).contains_key("diameter"))) else { unreachable!() };
    assert!(close(c.center.x, 35.0, 1e-6) && close(c.center.y, 30.0, 1e-6) && close(c.radius, 2.5, 1e-3), "{c:?} {message}");
    let EntityType::Arc(r) = find(&all, |e| matches!(e, EntityType::Arc(_))) else { unreachable!() };
    assert!(close(r.radius, 4.0, 1e-12) && close(r.start_angle, 0.25, 1e-12), "{r:?}");
}

/// A GeoPackage from before the marker, in RD, opened in a drawing in Web
/// Mercator is still recognised: its arcs and circles are checked as the
/// export sampled them, in the file's CRS (#194).
#[test]
fn geopackage_from_before_the_marker_is_recognised_in_another_crs() {
    let mut doc = CadDocument::new();
    doc.add_entity(on(EntityType::Circle(Circle::from_center_radius(Vector3::new(50000.0, 38000.0, 0.0), 10.0)), EIGEN, &[])).unwrap();
    doc.add_entity(on(EntityType::Text(Text::with_value("Put 1", Vector3::new(50000.0, 38000.0, 0.0))), EIGEN, &[])).unwrap();
    // A 10 m arc from 0 to 90 degrees around RD (155000, 463000).
    let mut arc = CadArc::new();
    arc.center = Vector3::new(50115.0, 37670.0, 0.0);
    arc.radius = 10.0;
    arc.end_angle = std::f64::consts::FRAC_PI_2;
    doc.add_entity(on(EntityType::Arc(arc), EIGEN, &[])).unwrap();
    let path = export(&doc, "gpkg");
    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute_batch("DROP TABLE gpkg_metadata_reference; DROP TABLE gpkg_metadata; DELETE FROM gpkg_extensions;").unwrap();
    for table in ["punten", "lijnen", "vlakken"] {
        for c in ["cad_extra", "teksthoogte", "teksthoek"] {
            let _ = db.execute_batch(&format!("ALTER TABLE {table} DROP COLUMN {c}"));
        }
    }
    drop(db);
    let x = open_infra::geoimport::read(&path, "EPSG:3857").unwrap();
    let _ = std::fs::remove_file(&path);
    let x = x.expect("recognised as an export");
    assert_eq!((x.version, x.features.len()), (0, 3));
    // The arc comes back as an arc, through its transformed points.
    let mercator = Site { crs: "EPSG:3857".into(), absolute: true, ..Site::default() };
    let rebuilt = open_infra::geoimport::entities(&x, &mercator, 1.0, "GIS", 1.0, &mut |_: &str| false).unwrap();
    assert!(rebuilt.entities.iter().any(|e| matches!(e, EntityType::Arc(_))), "{:#?}", rebuilt.entities);
}

/// A solid hatch with a text on it: the text comes back after the hatch,
/// so it is drawn over it, though the GeoPackage keeps them in separate
/// tables (#194).
#[test]
fn text_on_a_hatch_stays_over_it() {
    let square = vec![Vector2::new(0.0, 0.0), Vector2::new(10.0, 0.0), Vector2::new(10.0, 10.0), Vector2::new(0.0, 10.0)];
    let mut solid = Hatch::solid();
    let mut ring = BoundaryPath::external();
    ring.add_edge(BoundaryEdge::Polyline(PolylineEdge::new(square, true)));
    solid.paths = vec![ring];
    let mut doc = CadDocument::new();
    doc.add_entity(on(EntityType::Hatch(Box::new(solid)), EIGEN, &[])).unwrap();
    doc.add_entity(on(EntityType::Text(Text::with_value("Vak A", Vector3::new(5.0, 5.0, 0.0))), EIGEN, &[])).unwrap();
    let path = export(&doc, "gpkg");
    let drawing = Arc::new(Drawing::default());
    import(&path, &drawing, 194_995);
    let _ = std::fs::remove_file(&path);
    let all = drawing.entities.lock().unwrap().clone();
    let at = |f: fn(&EntityType) -> bool| all.iter().position(f).unwrap();
    assert!(at(|e| matches!(e, EntityType::Hatch(_))) < at(|e| matches!(e, EntityType::Text(_))), "{all:#?}");
}

/// The background mask of an MTEXT comes back (#194).
#[test]
fn mtext_background_mask_comes_back() {
    let mut m = MText::with_value("Put 1", Vector3::new(5.0, 5.0, 0.0)).with_height(0.5);
    m.background_fill_flags = 1;
    m.background_scale = 1.25;
    m.background_color = Color::Index(2);
    let mut doc = CadDocument::new();
    doc.add_entity(on(EntityType::MText(Box::new(m)), EIGEN, &[])).unwrap();
    for ext in ["gpkg", "geojson"] {
        let path = export(&doc, ext);
        let drawing = Arc::new(Drawing::default());
        import(&path, &drawing, 194_996 + ext.len() as u64);
        let _ = std::fs::remove_file(&path);
        let all = drawing.entities.lock().unwrap().clone();
        let EntityType::MText(t) = find(&all, |e| matches!(e, EntityType::MText(_))) else { unreachable!() };
        assert_eq!((t.background_fill_flags, t.background_scale, t.background_color), (1, 1.25, Color::Index(2)), "{ext}");
    }
}

/// An arc whose second vertex was dragged outwards elsewhere comes back as
/// the polyline through its edited points, not as the old arc (#194).
#[test]
fn arc_with_a_moved_vertex_comes_back_as_its_points() {
    let (drawing, _) = round_trip("gpkg", |path| {
        edit_geometry(path, "lijnen", "boog", |b| {
            edited_blob(b, |i, p| {
                // Origin of the drawing (104885, 425330); the arc's centre (60, 0), radius 4.
                let (cx, cy) = (104945.0, 425330.0);
                if i == 1 { [cx + (p[0] - cx) * 1.25, cy + (p[1] - cy) * 1.25] } else { p }
            })
        })
    });
    let all = drawing.entities.lock().unwrap().clone();
    assert!(!all.iter().any(|e| matches!(e, EntityType::Arc(_))), "{all:#?}");
    let EntityType::LwPolyline(p) = find(&all, |e| matches!(e, EntityType::LwPolyline(p) if p.common.layer == DUIKER)) else { unreachable!() };
    assert!(close((p.vertices[1].location.x - 60.0).hypot(p.vertices[1].location.y), 5.0, 1e-6), "{p:?}");
}

/// A hole drawn elsewhere into a circle stays: the circle and its hole each
/// come back (#194).
#[test]
fn hole_added_to_a_circle_stays() {
    let (drawing, _) = round_trip("gpkg", |path| {
        edit_geometry(path, "vlakken", "cirkel", |b| {
            let mut out = b[..13].to_vec();
            let n = u32::from_le_bytes(b[17..21].try_into().unwrap()) as usize;
            out.extend(2u32.to_le_bytes());
            out.extend(&b[17..21 + 24 * n]);
            // A hole around the centre (30, 30), its corners on no circle.
            let (x0, y0) = (104915.0, 425360.0);
            let hole = [(-1.0, -1.0), (-1.0, 1.0), (0.5, 1.5), (1.0, -1.0), (-1.0, -1.0)];
            out.extend((hole.len() as u32).to_le_bytes());
            for (dx, dy) in hole {
                for v in [x0 + dx, y0 + dy, 0.0f64] {
                    out.extend(v.to_le_bytes());
                }
            }
            out
        })
    });
    let all = drawing.entities.lock().unwrap().clone();
    let EntityType::Circle(c) = find(&all, |e| matches!(e, EntityType::Circle(_) if data(e).contains_key("diameter"))) else { unreachable!() };
    assert!(close(c.radius, 2.5, 1e-6), "{c:?}");
    let EntityType::LwPolyline(h) = find(&all, |e| matches!(e, EntityType::LwPolyline(_) if data(e).contains_key("diameter"))) else { unreachable!() };
    assert!(h.is_closed && h.vertices.len() == 4 && close(h.vertices[0].location.x, 29.0, 1e-6), "{h:?}");
}

/// A fitted text moved elsewhere keeps its fit: its alignment point moves
/// with its insertion point (#194).
#[test]
fn fitted_text_moved_elsewhere_keeps_its_fit() {
    let mut t = Text::with_value("Duiker", Vector3::new(0.0, 0.0, 0.0)).with_height(0.5);
    t.horizontal_alignment = TextHorizontalAlignment::Fit;
    t.vertical_alignment = TextVerticalAlignment::Baseline;
    t.alignment_point = Some(Vector3::new(12.0, 0.0, 0.0));
    let mut doc = CadDocument::new();
    doc.add_entity(on(EntityType::Text(t), EIGEN, &[])).unwrap();
    let path = export(&doc, "gpkg");
    edit_geometry(&path, "punten", "tekst", |b| moved_blob(b, 5.0));
    let drawing = Arc::new(Drawing::default());
    import(&path, &drawing, 194_997);
    let _ = std::fs::remove_file(&path);
    let all = drawing.entities.lock().unwrap().clone();
    let EntityType::Text(t) = find(&all, |e| matches!(e, EntityType::Text(_))) else { unreachable!() };
    assert_eq!(t.horizontal_alignment, TextHorizontalAlignment::Fit);
    assert!(close(t.insertion_point.x, 5.0, 1e-6), "{t:?}");
    let a = t.alignment_point.unwrap();
    assert!(close(a.x, 17.0, 1e-6) && close(a.y, 0.0, 1e-6), "{t:?}");
}

/// A hatch sent behind the text it covers (HATCHTOBACK) stays behind it,
/// though it was made after the text (#194).
#[test]
fn hatch_sent_to_the_back_stays_behind_the_text() {
    let square = vec![Vector2::new(0.0, 0.0), Vector2::new(10.0, 0.0), Vector2::new(10.0, 10.0), Vector2::new(0.0, 10.0)];
    let mut solid = Hatch::solid();
    let mut ring = BoundaryPath::external();
    ring.add_edge(BoundaryEdge::Polyline(PolylineEdge::new(square, true)));
    solid.paths = vec![ring];
    let mut doc = CadDocument::new();
    doc.add_entity(on(EntityType::Text(Text::with_value("Vak A", Vector3::new(5.0, 5.0, 0.0))), EIGEN, &[])).unwrap();
    let hatch = doc.add_entity(on(EntityType::Hatch(Box::new(solid)), EIGEN, &[])).unwrap();
    let mut order = SortEntitiesTable::new();
    order.add_entry(hatch, Handle::new(1));
    doc.objects.insert(Handle::new(0xFFFF0), ObjectType::SortEntitiesTable(order));
    for ext in ["gpkg", "geojson"] {
        let path = export(&doc, ext);
        let drawing = Arc::new(Drawing::default());
        import(&path, &drawing, 194_998 + ext.len() as u64);
        let _ = std::fs::remove_file(&path);
        let all = drawing.entities.lock().unwrap().clone();
        let at = |f: fn(&EntityType) -> bool| all.iter().position(f).unwrap();
        assert!(at(|e| matches!(e, EntityType::Hatch(_))) < at(|e| matches!(e, EntityType::Text(_))), "{ext}: {all:#?}");
    }
}

/// An arc reversed elsewhere comes back as the same arc, not as the rest
/// of its circle (#194).
#[test]
fn arc_reversed_elsewhere_comes_back_as_the_same_arc() {
    let (drawing, _) = round_trip("gpkg", |path| {
        edit_geometry(path, "lijnen", "boog", |b| {
            let pts = std::cell::RefCell::new(Vec::new());
            edited_blob(b, |_, p| {
                pts.borrow_mut().push(p);
                p
            });
            let pts = pts.into_inner();
            edited_blob(b, |i, _| pts[pts.len() - 1 - i])
        })
    });
    let all = drawing.entities.lock().unwrap().clone();
    let EntityType::Arc(r) = find(&all, |e| matches!(e, EntityType::Arc(_))) else { unreachable!() };
    assert!(close(r.radius, 4.0, 1e-6) && close(r.start_angle, 0.25, 1e-6) && close(r.end_angle, 2.0, 1e-6), "{r:?}");
}
