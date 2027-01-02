use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;

use ocs_plugin_api::host::codec::{tables::AppId, CadDocument, DwgReader, DwgWriter, DxfVersion, EntityType, Handle};
use ocs_plugin_api::host::XDataValue;
use serde_json::{json, Map};
use uuid::Uuid;

use open_infra::datum::Datum;
use open_infra::things::journal::{self, Cause, Change, Checkpoint, Patch, ThingChange};
use open_infra::things::kinds::{Kind, Kinds};
use open_infra::things::originals;
use open_infra::things::reconcile::{reconcile, Binding};
use open_infra::things::record::{Cell, Elevation, Kept, Layer, Origin, Read, Reason, Record, Status, Target, Value};
use open_infra::things::shape::{self, Geometry};

pub(crate) const VERSIONS: &[DxfVersion] = &[DxfVersion::AC1015, DxfVersion::AC1018, DxfVersion::AC1021, DxfVersion::AC1024, DxfVersion::AC1027, DxfVersion::AC1032];

pub(crate) struct Placed {
    pub(crate) id: Uuid,
    pub(crate) record: Record,
    handles: Vec<Handle>,
}

fn register(doc: &mut CadDocument, app: &str) {
    if doc.app_ids.iter().any(|a| a.name.eq_ignore_ascii_case(app)) {
        return;
    }
    let mut a = AppId::new(app);
    a.handle = doc.allocate_handle();
    doc.app_ids.add(a).unwrap();
}

fn layer(doc: &mut CadDocument, name: &str) {
    if doc.layers.get(name).is_none() {
        let mut l = ocs_plugin_api::host::codec::tables::Layer::new(name);
        l.handle = doc.allocate_handle();
        doc.layers.add(l).unwrap();
    }
}

fn kind_of(record: &Record) -> Kind {
    Kinds::shipped().unwrap().get(&record.kind).unwrap().clone()
}

fn with_the_class_of_its_kind(mut record: Record) -> Record {
    let ifc = kind_of(&record).ifc.unwrap();
    (record.class, record.predefined) = (Some(ifc.class), ifc.predefined);
    record
}

fn put(doc: &mut CadDocument, geometry: &Geometry, mut record: Record, radius: Option<f64>, label: Option<&str>) -> Placed {
    let id = Uuid::new_v4();
    layer(doc, "OIS-THINGS");
    let parts = shape::parts(geometry, "OIS-THINGS", radius);
    record.fp = shape::fingerprint(parts.iter().map(|p| &p.entity));
    let node = record.node(id, &kind_of(&record)).expect("record fits");
    let mut handles = Vec::new();
    for p in parts {
        let mut e = p.entity;
        e.common_mut().extended_data.add_record(open_infra::identity::thing_part(id, p.part, p.ring, p.path));
        node.onto(&mut e).unwrap();
        handles.push(doc.add_entity(e).unwrap());
    }
    if let Some(text) = label {
        let mut t = open_infra::emit::text(shape::anchor(geometry), text, 1.0, 0.0, "OIS-THINGS", None);
        t.common_mut().extended_data.add_record(open_infra::identity::thing_view(id, "label", uuid::Uuid::nil()));
        handles.push(doc.add_entity(t).unwrap());
    }
    Placed { id, record: with_the_class_of_its_kind(record), handles }
}

fn with_what_a_later_version_says(mut r: Record) -> Record {
    let fields = |json| serde_json::from_value(json).unwrap();
    r.origin.as_mut().unwrap().more = fields(json!({"heightOrder": "-1"}));
    r.others = fields(json!({
        "openaec::infra::vertical_position": "on_ground_surface",
        "openaec::infra::statements": [
            {"property": "openaec::infra::vertical_position", "layer": "supplied", "text": "underground"},
            {"property": "openaec::infra::vertical_position", "layer": "corrected", "by": "survey"}
        ]
    }));
    let surveyed = fields(json!({"by": "survey"}));
    r.set("protected", Layer::Supplied, Kept::UNREAD);
    r.set("protected", Layer::Corrected, Kept::UNREAD);
    r.kept = BTreeMap::from([
        (("protected".into(), Layer::Supplied), Kept { more: fields(json!({"flag": false})), ..Kept::default() }),
        (("protected".into(), Layer::Corrected), Kept { more: surveyed.clone(), attribute: Some(json!(true)), ..Kept::default() }),
        (("height".into(), Layer::Corrected), Kept { read_as: Some(Value::Number(6.5)), more: surveyed, ..Kept::default() }),
    ]);
    r
}

fn every_kind_of_value(delivery: Uuid) -> Record {
    let mut r = Record::new("tree@1");
    r.status = vec![(Layer::Supplied, Status::Existing), (Layer::Designed, Status::Removed)];
    r.origin = Some(Origin { form: "lyon-trees@9".into(), layer: "metropole-de-lyon:abr_arbres_alignement.abrarbre".into(), delivery, row: 0, content: 0x0123_4567_89ab_cdef, source: Some("209181".into()), version: Some("2017-02-01".into()), quality: Some("Survey Accurate Z and Accurate XY".into()), more: Map::new() });
    r.set("height", Layer::Supplied, Value::Number(6.0));
    r.set("height", Layer::Corrected, Value::Number(6.5));
    r.set("height", Layer::Designed, Value::Number(0.0));
    r.set("crown_diameter", Layer::Supplied, Value::Number(3.0));
    r.set("trunk_circumference", Layer::Supplied, Value::Number(0.42));
    r.set("species", Layer::Supplied, Value::Text("Poirier à fleurs 'Chanticleer'".into()));
    r.set("health", Layer::Supplied, Value::Text("good".into()));
    r.set("planted", Layer::Supplied, Value::Unknown(Reason::Sentinel));
    r.set("pit", Layer::Supplied, Value::Unknown(Reason::DeclaredEmpty));
    r.set("roots", Layer::Supplied, Value::Unknown(Reason::Conflict));
    r.set("guard", Layer::Supplied, Value::Unknown(Reason::Absent));
    r.set("layers", Layer::Corrected, Value::Table(vec![vec![Cell::Number(0.0), Cell::Number(-1.2), Cell::Text("zand".into())], vec![Cell::Number(-1.2), Cell::Number(-3.5), Cell::Text("klei".into())]]));
    r.relations = vec![("pit".into(), Target::Thing(Uuid::new_v4())), ("manhole".into(), Target::Source("src:S0037321".into()))];
    r
}

fn plain(kind: &str, delivery: Uuid, source: &str) -> Record {
    let mut r = Record::new(kind);
    r.status = vec![(Layer::Supplied, Status::Existing)];
    r.origin = Some(Origin { form: "recorded@0".into(), layer: "0".into(), delivery, row: 0, content: 7, source: Some(source.into()), version: None, quality: None, more: Map::new() });
    r
}

pub(crate) struct Drawn {
    pub(crate) things: Vec<Placed>,
    journal: journal::Journal,
    rows: Vec<(Option<String>, String)>,
    delivery: Uuid,
}

pub(crate) fn draw(doc: &mut CadDocument) -> Drawn {
    for app in [open_infra::identity::APP, open_infra::identity::VIEW_APP, open_infra::things::record::APP] {
        register(doc, app);
    }
    let delivery = Uuid::new_v4();
    let mut things = Vec::new();
    let tree = with_what_a_later_version_says(every_kind_of_value(delivery));
    things.push(put(doc, &Geometry::Point([852128.17193845, 6514386.46496959, 0.0]), tree, Some(1.5), Some("Pirus calleryana")));
    let mut placeholder = plain("tree@1", delivery, "87762");
    placeholder.set("crown_diameter", Layer::Supplied, Value::Unknown(Reason::Placeholder));
    things.push(put(doc, &Geometry::Point([852246.23766377, 6514353.94678998, 0.0]), placeholder, Some(1.0), None));
    let courtyard = vec![vec![[0.0, 0.0], [40.0, 0.0], [40.0, 30.0], [0.0, 30.0], [0.0, 0.0]], vec![[10.0, 10.0], [20.0, 10.0], [20.0, 20.0], [10.0, 20.0], [10.0, 10.0]]];
    let mut building = plain("building@1", delivery, "700101");
    building.set("roof_height", Layer::Supplied, Value::Number(42.5));
    things.push(put(doc, &Geometry::Areas(vec![courtyard.clone(), vec![vec![[100.0, 0.0], [110.0, 0.0], [110.0, 5.0], [100.0, 0.0]]]]), building, None, Some("B1")));
    let mut pipe = plain("sewer_pipe@1", delivery, "P01011");
    pipe.set("diameter", Layer::Supplied, Value::Number(0.15));
    pipe.set("invert_start", Layer::Supplied, Value::Unknown(Reason::Sentinel));
    let town = Datum::named("EPSG: none, town datum (Invented)");
    pipe.set("invert_end", Layer::Supplied, Value::Elevation(Elevation::new(2.75, Datum::named("unknown"))));
    pipe.set("invert_end", Layer::Corrected, Value::Elevation(Elevation::new(2.5, None)));
    pipe.set("invert_end", Layer::Designed, Value::Elevation(Elevation::new(2.25, town)));
    things.push(put(doc, &Geometry::Lines(vec![vec![[391882.14, 6464250.41, 0.0], [391870.0, 6464252.0, 0.0]]]), pipe, None, None));
    let mut bent = plain("sewer_pipe@1", delivery, "P01012");
    bent.set("diameter", Layer::Supplied, Value::Number(0.15));
    things.push(put(doc, &Geometry::Lines(vec![vec![[0.0, 50.0, 0.0], [5.0, 52.0, 0.0], [9.0, 51.0, 0.0], [14.0, 55.0, 0.0]]]), bent, None, Some("150 VC")));
    let mut cp = Checkpoint::default();
    for t in &things {
        cp.set(t.id, t.record.rev, &t.record.kind);
    }
    let import = Change { seq: 0, time: "2026-12-15T10:00:00+0100".into(), cause: Cause::Import(delivery), count: things.len() as u32, things: Vec::new() };
    let edit = Change {
        seq: 1,
        time: "2026-12-15T10:05:00+0100".into(),
        cause: Cause::Edit,
        count: 1,
        things: vec![ThingChange {
            id: things[0].id,
            base_rev: 1,
            rev: 1,
            patch: vec![
                Patch { property: "height".into(), layer: Layer::Designed, old: None, new: Some(Value::Number(0.0)) },
                Patch { property: "layers".into(), layer: Layer::Corrected, old: Some(Value::Unknown(Reason::Absent)), new: things[0].record.effective("layers").cloned() },
                Patch { property: "species".into(), layer: Layer::Supplied, old: Some(Value::Text("x".into())), new: Some(Value::Text("y".into())) },
            ],
        }],
    };
    let mut records = journal::all_buckets(&cp);
    records.push(journal::kinds(&cp));
    records.push(journal::change_record(&import).unwrap());
    records.push(journal::change_record(&edit).unwrap());
    records.push(journal::head(2, 1));
    journal::put_in(doc, journal::PATH, records).unwrap();
    let rows: Vec<(Option<String>, String)> = things.iter().map(|t| (t.record.origin.as_ref().unwrap().source.clone(), format!("{{\"identifiant\":{},\"essence\":\"Pirus calleryana\",\"hauteurtotale_m\":6,\"dateplantation\":\"9999-12-31\",\"naturerevetement\":null}}", serde_json::to_string(&t.record.origin.as_ref().unwrap().source).unwrap()))).collect();
    let header = originals::Header { form: "lyon-trees@9".into(), address: "https://data.grandlyon.com/geoserver/ogc/features/v1".into(), area: "852000,6514300,852260,6514480".into(), time: "2026-12-15T10:00:00+0100".into(), count: rows.len() as u32, licence: "Licence Ouverte".into(), attribution: "Métropole de Lyon".into(), complete: true, fields: vec![("identifiant".into(), "number".into()), ("essence".into(), "text".into())], crs: "EPSG:2154".into(), quality: vec!["Les positions sont relevées au GPS".into()], position: "Converted EPSG:4326 → EPSG:2154: within about 2 m".into(), routes_without_grid: vec!["EPSG:4326 EPSG:2154 2 ".into()], updated: "2022-08-24".into(), said: vec![
        originals::Said { property: "planted".into(), field: "dateplantation".into(), unit: String::new() },
        originals::Said { property: "roots".into(), field: "hauteurtotale_m".into(), unit: "m".into() },
        originals::Said { property: "guard".into(), field: "naturerevetement".into(), unit: String::new() },
    ], layer: "0".into(), project_area: r#"{"crs":"EPSG:28992","bbox":[0.1,0.2,100.3,100.4]}"#.into(), file_modified: None, left_out: left_out() };
    let store: Vec<String> = originals::path(&delivery);
    let store: Vec<&str> = store.iter().map(String::as_str).collect();
    journal::put_in(doc, &store, vec![originals::header(&header), originals::row(0, &rows).unwrap()]).unwrap();
    journal::put_in(doc, &["OPENINFRA", "DELIVERY"], vec![("LIST".into(), vec![ocs_plugin_api::host::XRecordEntry::string(1, delivery.to_string())])]).unwrap();
    Drawn { things, journal: journal::Journal { next: 2, reader_needed: 1, checkpoint: cp, changes: vec![import, edit] }, rows, delivery }
}

fn left_out() -> Vec<String> {
    vec!["-9999: Hauteur inconnue".into(), format!("3 arbres sans géométrie: {}", "Érable plane, ".repeat(40))]
}

pub(crate) fn save_and_read(doc: &CadDocument, version: DxfVersion, name: &str) -> CadDocument {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/things-dwg");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(format!("{name}-{version:?}.dwg"));
    let mut doc = doc.clone();
    doc.version = version;
    DwgWriter::write_to_file(&path, &doc).unwrap_or_else(|e| panic!("{version:?}: {e}"));
    let back: CadDocument = DwgReader::from_file(&path).unwrap().read().unwrap_or_else(|e| panic!("{version:?}: {e}")).into();
    assert_eq!(back.version, version);
    back
}

fn check(back: &CadDocument, drawn: &Drawn, version: DxfVersion) {
    let by_handle: HashMap<Handle, &EntityType> = back.entities().map(|e| (e.common().handle, e)).collect();
    for t in &drawn.things {
        for h in &t.handles {
            let e = by_handle.get(h).unwrap_or_else(|| panic!("{version:?}: entity {h:?} of {} lost", t.id));
            if let Some((view, tag)) = open_infra::identity::view_of(e) {
                assert_eq!((view, tag.as_str()), (t.id, "label"), "{version:?}");
                continue;
            }
            assert_eq!(open_infra::things::record::of(e), Some(Read::Thing(t.record.clone())), "{version:?}: record of {} lost", t.id);
            assert_eq!(open_infra::identity::part_of(e).map(|p| p.0), Some(t.id), "{version:?}");
        }
    }
    let records = journal::records_in(back, journal::PATH);
    assert_eq!(journal::read(&records).unwrap(), drawn.journal, "{version:?}");
    let store = originals::path(&drawn.delivery);
    let store: Vec<&str> = store.iter().map(String::as_str).collect();
    let rows = journal::records_in(back, &store);
    let row = rows.iter().find(|(n, _)| n == "R00000").unwrap_or_else(|| panic!("{version:?}: originals lost"));
    assert_eq!(originals::read_row(&row.1).unwrap(), drawn.rows, "{version:?}");
    let header = rows.iter().find(|(n, _)| n == "HEADER").and_then(|(_, e)| originals::read_header(e)).unwrap();
    assert_eq!((header.count, header.complete, header.attribution.as_str(), header.position.as_str()), (drawn.rows.len() as u32, true, "Métropole de Lyon", "Converted EPSG:4326 → EPSG:2154: within about 2 m"), "{version:?}");
    assert_eq!(header.quality, ["Les positions sont relevées au GPS"], "{version:?}: the supplier's quality statement is lost");
    assert_eq!(header.left_out, left_out(), "{version:?}: what was not taken over is lost");
    assert!(header.credit().ends_with(" 2022-08-24"), "{version:?}: the licence asks for the date of the data's last update: {}", header.credit());
    let said = originals::Sayings::new(open_infra::things::store::of(back)).of(&drawn.things[0].record);
    assert_eq!(said, BTreeMap::from([("planted".to_string(), "9999-12-31".to_string()), ("roots".to_string(), "6 m".to_string())]), "{version:?}: what the supplier wrote beside an unknown value is lost");
    let binds = HashMap::from([("tree@1".to_string(), Binding { property: "crown_diameter".into(), placeholder: 1.0, scale: 1.0 })]);
    let report = reconcile(back, &drawn.journal.checkpoint, &binds, &HashSet::from([drawn.delivery]));
    let findings: Vec<_> = report.things.iter().filter(|t| !t.findings.is_empty()).map(|t| (t.id, &t.findings)).collect();
    assert!(findings.is_empty(), "{version:?}: {findings:?}");
    assert_eq!(report.unchanged, drawn.things.len(), "{version:?}");
    let building = report.things.iter().find(|t| t.kind == "building@1").unwrap();
    let rings: Vec<_> = building.parts.iter().map(|p| p.ring).collect();
    assert_eq!(rings, vec![Some(shape::Ring::Outer), Some(shape::Ring::Hole(0)), Some(shape::Ring::Outer)], "{version:?}");
}

#[test]
fn things_survive_every_dwg_version() {
    let mut doc = CadDocument::new();
    let drawn = draw(&mut doc);
    for &version in VERSIONS {
        let back = save_and_read(&doc, version, "new");
        check(&back, &drawn, version);
        let again = save_and_read(&back, DxfVersion::AC1032, &format!("via-{version:?}"));
        check(&again, &drawn, version);
    }
}

#[test]
fn things_survive_in_an_autocad_drawing() {
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/dwg/autocad-2025-lines.dwg");
    let mut doc: CadDocument = DwgReader::from_file(&fixture).unwrap().read().unwrap().into();
    let lines_before = doc.entities().count();
    let drawn = draw(&mut doc);
    for &version in VERSIONS {
        let back = save_and_read(&doc, version, "autocad");
        assert_eq!(back.entities().count(), lines_before + drawn.things.iter().map(|t| t.handles.len()).sum::<usize>(), "{version:?}");
        check(&back, &drawn, version);
    }
}

const PACKED: &str = "tests/fixtures/dwg/things-packed-d4d62ce.dwg";

fn packed_things() -> Vec<(Uuid, Geometry, Record)> {
    let delivery = Uuid::from_u128(0xD1);
    let mut tree = every_kind_of_value(delivery);
    tree.relations = vec![("pit".into(), Target::Thing(Uuid::from_u128(3))), ("manhole".into(), Target::Source("src:S0037321".into()))];
    let mut pipe = plain("sewer_pipe@2", delivery, "P01012");
    pipe.rev = 3;
    pipe.set("diameter", Layer::Supplied, Value::Number(0.15));
    pipe.set("flow", Layer::Supplied, Value::Text("gravity".into()));
    pipe.set("invert_start", Layer::Supplied, Value::Elevation(Elevation::new(-1.25, Some(Datum::NAP))));
    pipe.set("invert_start", Layer::Corrected, Value::Elevation(Elevation::new(3.5, Some(Datum::Known(7839)))));
    pipe.set("invert_end", Layer::Supplied, Value::Elevation(Elevation::new(-1.5, None)));
    pipe.measured = BTreeMap::from([("diameter".to_string(), Some(0.01)), ("invert_start".to_string(), None)]);
    let mut building = plain("building@1", delivery, "700101");
    building.set("roof_height", Layer::Supplied, Value::Number(42.5));
    let courtyard = vec![vec![[0.0, 0.0], [40.0, 0.0], [40.0, 30.0], [0.0, 30.0], [0.0, 0.0]], vec![[10.0, 10.0], [20.0, 10.0], [20.0, 20.0], [10.0, 20.0], [10.0, 10.0]]];
    vec![
        (Uuid::from_u128(1), Geometry::Point([852128.17193845, 6514386.46496959, 0.0]), tree),
        (Uuid::from_u128(2), Geometry::Lines(vec![vec![[0.0, 50.0, 0.0], [5.0, 52.0, 0.0], [9.0, 51.0, 0.0], [14.0, 55.0, 0.0]]]), pipe),
        (Uuid::from_u128(3), Geometry::Areas(vec![courtyard, vec![vec![[100.0, 0.0], [110.0, 0.0], [110.0, 5.0], [100.0, 0.0]]]]), building),
    ]
}

fn packed_journal() -> Vec<Change> {
    let patch = |property: &str, layer, old, new| Patch { property: property.into(), layer, old, new };
    vec![
        Change { seq: 0, time: "2026-12-15T10:00:00+0100".into(), cause: Cause::Import(Uuid::from_u128(0xD1)), count: 3, things: Vec::new() },
        Change { seq: 1, time: "2026-12-15T10:05:00+0100".into(), cause: Cause::Edit, count: 1, things: vec![ThingChange { id: Uuid::from_u128(2), base_rev: 1, rev: 3, patch: vec![
            patch("flow", Layer::Supplied, Some(Value::Text("pressure".into())), Some(Value::Text("gravity".into()))),
            patch("invert_start", Layer::Corrected, None, Some(Value::Elevation(Elevation::new(3.5, Some(Datum::Known(7839)))))),
            patch("species", Layer::Supplied, Some(Value::Text("x".into())), Some(Value::Unknown(Reason::Absent))),
        ] }] },
    ]
}

#[test]
fn a_drawing_with_packed_records_keeps_every_thing_and_value() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(PACKED);
    let doc: CadDocument = DwgReader::from_file(&path).unwrap().read().unwrap().into();
    let journal = journal::read(&journal::records_in(&doc, journal::PATH)).unwrap();
    assert_eq!(journal.changes, packed_journal());
    let report = reconcile(&doc, &journal.checkpoint, &HashMap::new(), &HashSet::from([Uuid::from_u128(0xD1)]));
    assert_eq!((report.things.len(), report.unchanged), (3, 3), "{:?}", report.counts);
    let found: HashMap<Uuid, Record> = report.things.into_iter().map(|t| (t.id, t.record.unwrap())).collect();
    for (id, _, mut record) in packed_things() {
        record.fp = found[&id].fp;
        assert_eq!(found[&id], record);
        let read = Some(Read::Thing(record.clone()));
        let entity = doc.entities().find(|e| open_infra::things::record::of(e) == read).unwrap();
        let mut again = entity.clone();
        record.node(id, &kind_of(&record)).unwrap().onto(&mut again).unwrap();
        assert_eq!(open_infra::things::record::of(&again), Some(Read::Thing(with_the_class_of_its_kind(record))), "written again in the form of now");
        assert!(again.common().extended_data.get_record("OPENINFRA_THING").is_none(), "the packed record makes way");
    }
}

#[test]
fn things_leave_as_whole_objects_and_come_back_with_their_values() {
    use open_infra::geoexport;
    let mut doc = CadDocument::new();
    for app in [open_infra::identity::APP, open_infra::identity::VIEW_APP, open_infra::things::record::APP] {
        register(&mut doc, app);
    }
    let delivery = Uuid::new_v4();
    let tree = put(&mut doc, &Geometry::Point([20.0, 80.0, 0.0]), every_kind_of_value(delivery), Some(1.5), Some("Pirus calleryana"));
    let courtyard = vec![vec![[0.0, 0.0], [40.0, 0.0], [40.0, 30.0], [0.0, 30.0], [0.0, 0.0]], vec![[10.0, 10.0], [20.0, 10.0], [20.0, 20.0], [10.0, 20.0], [10.0, 10.0]]];
    let shed = vec![vec![[100.0, 0.0], [110.0, 0.0], [110.0, 5.0], [100.0, 0.0]]];
    let building = put(&mut doc, &Geometry::Areas(vec![courtyard, shed]), plain("building@1", delivery, "700101"), None, Some("B1"));
    let mut pipe = plain("sewer_pipe@2", delivery, "P7");
    pipe.set("diameter", Layer::Supplied, Value::Number(0.3));
    pipe.set("invert_start", Layer::Supplied, Value::Elevation(Elevation::new(-1.0, Some(Datum::NAP))));
    pipe.set("invert_start", Layer::Corrected, Value::Elevation(Elevation::new(-1.85, Some(Datum::NAP))));
    pipe.set("invert_end", Layer::Supplied, Value::Unknown(Reason::Sentinel));
    let pipe = put(&mut doc, &Geometry::Lines(vec![vec![[60.0, 60.0, 0.0], [90.0, 60.0, 0.0]]]), pipe, None, Some("300"));
    let mut site = open_infra::gis::site::Site::default();
    site.crs = "EPSG:28992".into();
    site.set_origin(104885.0, 425330.0).unwrap();
    site.absolute = false;
    let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/things-dwg");
    std::fs::create_dir_all(&folder).unwrap();
    let options = geoexport::Options { round_trip: true, whole_things: true, ..Default::default() };
    let report = geoexport::features_reporting(&doc, &site, 1.0, &options).unwrap();
    assert_eq!((report.features.len(), report.things.len()), (0, 3), "one object for each thing, its label included");
    let styles = geoexport::styles(&doc, &report.features, &report.things, 1.0);
    let (gpkg, json) = (folder.join("things.gpkg"), folder.join("things.geojson"));
    geoexport::geopackage(&report.features, &report.things, &site, &gpkg, &styles).unwrap();
    geoexport::geojson(&report.features, &report.things, &site, &styles, &mut std::fs::File::create(&json).unwrap()).unwrap();
    for file in [&gpkg, &json] {
        let name = file.display();
        let read = open_infra::gis::files::read(file, None).unwrap();
        let of = |id: Uuid| read.features.iter().find(|f| f.props["thing_id"] == id.to_string().as_str()).unwrap_or_else(|| panic!("{name}: {id}"));
        assert_eq!(read.features.len(), 3, "{name}");
        assert!(of(tree.id).points.len() == 1 && of(tree.id).lines.is_empty(), "{name}: a tree is a point, not its crown");
        assert_eq!(of(building.id).areas.len(), 2, "{name}: a building of two parts");
        let sewer = &of(pipe.id).props;
        assert_eq!(sewer["invert_start"], -1.85, "{name}: the entered depth");
        assert!(sewer.get("invert_end").is_none_or(|v| v.is_null()), "{name}: unknown stays empty");
        assert!(sewer["values_from"].as_str().unwrap().contains("invert_start=corrected"), "{name}: {}", sewer["values_from"]);
    }
}

#[test]
fn a_symbol_stands_at_its_level_in_ifc() {
    use open_infra::ifc;
    let mut doc = CadDocument::new();
    for app in [open_infra::identity::APP, open_infra::identity::VIEW_APP, open_infra::things::record::APP] {
        register(&mut doc, app);
    }
    let delivery = Uuid::new_v4();
    let symbols = [("gully@1", "grate_level", 12.34), ("manhole@4", "cover_level", 12.75), ("spot_height@1", "elevation", 11.5), ("hydrant@1", "", 0.0)];
    for (i, (kind, level, z)) in symbols.into_iter().enumerate() {
        let mut record = plain(kind, delivery, &format!("S{i}"));
        if !level.is_empty() {
            record.set(level, Layer::Supplied, Value::Elevation(Elevation::new(z, Some(Datum::NAP))));
        }
        put(&mut doc, &Geometry::Point([10.0 * i as f64, 5.0, 0.0]), record, Some(0.5), None);
    }
    let src = ifc::Source { doc: &doc, f: 1.0, site: None, name: "symbols.dwg".into(), drawing: open_infra::identity::drawing_of(&doc) };
    let mut report = ifc::Report::default();
    let out = String::from_utf8(ifc::export(&src, &ifc::Options { things: true, ..ifc::Options::default() }, Vec::new(), &mut report).unwrap()).unwrap();
    let lines: HashMap<&str, &str> = out.lines().filter_map(|l| l.split_once('=')).collect();
    let referred = |line: &str, at: usize| {
        let ids: Vec<String> = line.split('#').skip(1).map(|p| format!("#{}", p.chars().take_while(char::is_ascii_digit).collect::<String>())).collect();
        lines[ids[at].as_str()].to_string()
    };
    let level = |class: &str| {
        let product = lines.values().find(|l| l.starts_with(&format!("{class}("))).unwrap_or_else(|| panic!("no {class}"));
        let axes = referred(&referred(product, 0), 1);
        let point = referred(&axes, 0);
        point.trim_end_matches([')', ';']).rsplit(',').next().unwrap().parse::<f64>().unwrap()
    };
    let levels = ["IFCWASTETERMINAL", "IFCDISTRIBUTIONCHAMBERELEMENT", "IFCANNOTATION", "IFCFIRESUPPRESSIONTERMINAL"].map(level);
    assert_eq!(levels, symbols.map(|(_, _, z)| z));
    assert_eq!(report.without_body.values().sum::<usize>(), 2, "the manhole without depth and the hydrant without ground are told: {:?}", report.without_body);
}

#[test]
fn things_that_cannot_be_read_are_still_in_the_drawing() {
    let mut doc = CadDocument::new();
    let drawn = draw(&mut doc);
    for e in doc.entities_mut() {
        let data = &mut e.common_mut().extended_data;
        if let Some(mut record) = data.remove_record(open_infra::things::record::APP) {
            record.values = vec![XDataValue::String(r#"{"subject":{"attributes":{"openaec::infra::kind":9}}}"#.into())];
            data.add_record(record);
        }
    }
    let back = save_and_read(&doc, DxfVersion::AC1032, "unreadable");
    let report = reconcile(&back, &drawn.journal.checkpoint, &HashMap::new(), &HashSet::from([drawn.delivery]));
    assert_eq!(report.counts, BTreeMap::from([("broken".to_string(), drawn.things.len())]));
    assert_eq!((report.things.len(), report.asks), (drawn.things.len(), 0));
}
