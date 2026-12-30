use std::collections::{BTreeSet, HashSet};

use ocs_plugin_api::host::codec::entities::{Mesh, MeshFace};
use ocs_plugin_api::host::codec::{CadDocument, EntityType, Vector3};
use uuid::Uuid;

use open_infra::hoeveelheden;
use open_infra::datum::Datum;
use open_infra::localisation::Region;
use open_infra::things::journal::Checkpoint;
use open_infra::things::kinds::{without_revision, Kind, Kinds};
use open_infra::things::levels;
use open_infra::things::reconcile::{reconcile, Finding};
use open_infra::things::record::{Elevation, Layer, Origin, Record, Status, Target, Value};
use open_infra::things::shape::{self, Geometry};
use open_infra::things::views::{self, quantity, Looks};

const DATUM: Datum = Datum::Known(7839);

fn drawing() -> CadDocument {
    let mut doc = CadDocument::new();
    for app in [open_infra::identity::APP, open_infra::identity::VIEW_APP, open_infra::things::record::APP] {
        let mut a = ocs_plugin_api::host::codec::tables::AppId::new(app);
        a.handle = doc.allocate_handle();
        doc.app_ids.add(a).unwrap();
    }
    doc
}

fn ground(doc: &mut CadDocument, west: f64, east: f64, height: f64) {
    let mut mesh = Mesh::new();
    mesh.vertices = [[west, -10.0], [east, -10.0], [east, 10.0], [west, 10.0]].iter().map(|p| Vector3::new(p[0], p[1], height)).collect();
    mesh.faces = [[0, 1, 2], [0, 2, 3]].iter().map(|t| MeshFace::new(t.to_vec())).collect();
    let mut e = EntityType::Mesh(mesh.into());
    e.common_mut().layer = "B-XX-OG-TRIANGULATIE-G".into();
    e.common_mut().extended_data.add_record(open_infra::bridge::object_data([("oi.height.v1.datum", DATUM.to_string())].into_iter()));
    doc.add_entity(e).unwrap();
}

fn put(doc: &mut CadDocument, geometry: &Geometry, mut record: Record) -> Uuid {
    let id = Uuid::new_v4();
    let parts = shape::parts(geometry, "OIS-THINGS", matches!(geometry, Geometry::Point(_)).then_some(0.5));
    record.fp = shape::fingerprint(parts.iter().map(|p| &p.entity));
    let kinds = Kinds::shipped().unwrap();
    let kind = kinds.get(without_revision(&record.kind)).unwrap();
    let node = record.node(id, kind).unwrap();
    for p in parts {
        let mut e = p.entity;
        e.common_mut().extended_data.add_record(open_infra::identity::thing_part(id, p.part, p.ring, p.path));
        node.onto(&mut e).unwrap();
        doc.add_entity(e).unwrap();
    }
    id
}

fn supplied(kind: &str, source: &str, levels: &[(&str, f64)]) -> Record {
    let mut r = Record::new(kind);
    r.status = vec![(Layer::Supplied, Status::Existing)];
    r.origin = Some(Origin { form: "invented@1".into(), layer: "0".into(), delivery: Uuid::nil(), row: 0, content: 0, source: Some(source.into()), version: None, quality: None, more: Default::default() });
    for (name, metres) in levels {
        r.set(name, Layer::Supplied, Value::Elevation(Elevation::new(*metres, Some(DATUM))));
    }
    r
}

fn manhole(doc: &mut CadDocument, source: &str, x: f64, cover: f64, base: f64) -> Uuid {
    let mut r = supplied("manhole@99", source, &[("cover_level", cover), ("invert_level", base)]);
    r.set("depth", Layer::Supplied, Value::Number(((cover - base) * 1000.0).round().abs() / 1000.0));
    put(doc, &Geometry::Point([x, 0.0, 0.0]), r)
}

fn gravity(doc: &mut CadDocument, x: f64, start: f64, end: f64) -> Uuid {
    let mut r = supplied("sewer_pipe@2", "G", &[("invert_start", start), ("invert_end", end)]);
    r.set("flow", Layer::Supplied, Value::Text("gravity".into()));
    put(doc, &Geometry::Lines(vec![vec![[x, 50.0, 0.0], [x + 30.0, 50.0, 0.0]]]), r)
}

fn pipe(doc: &mut CadDocument, from: &str, x: f64, invert: f64) -> Uuid {
    let mut r = supplied("sewer_pipe@2", "P", &[("invert_start", invert), ("invert_end", invert - 0.1)]);
    r.relations = vec![("from".into(), Target::Source(from.into()))];
    put(doc, &Geometry::Lines(vec![vec![[x + 0.3, 0.0, 0.0], [x + 30.0, 0.0, 0.0]]]), r)
}

#[test]
fn levels_that_contradict_each_other_are_marked_and_a_marked_depth_is_not_counted() {
    let by_depth = include_str!("../../assets/kinds/manhole@1.json").replace("\"revision\": 1", "\"revision\": 99").replace(r#""by": ["status", "material"]"#, r#""by": ["depth"]"#);
    let kinds = Kinds::shipped().unwrap().with(vec![Kind::parse(&by_depth).unwrap()]).unwrap();
    let mut doc = drawing();
    ground(&mut doc, -20.0, 40.0, 14.42);
    ground(&mut doc, 80.0, 140.0, 10.1);
    let old_datum = manhole(&mut doc, "49037", 0.0, 23.891, 21.384);
    let sound = manhole(&mut doc, "8", 20.0, 14.4, 12.0);
    let under_pipe = manhole(&mut doc, "7", 100.0, 10.0, 9.0);
    let inside_out = manhole(&mut doc, "9", 200.0, 5.0, 6.0);
    let base_above_pipe = manhole(&mut doc, "5", 300.0, 23.891, 21.384);
    let high_pipe = pipe(&mut doc, "7", 100.0, 12.79);
    pipe(&mut doc, "5", 300.0, 12.73);
    manhole(&mut doc, "4", 400.0, 23.891, 21.384);
    pipe(&mut doc, "4", 400.0, 0.0);
    pipe(&mut doc, "4", 400.0, 21.3);
    let rising = gravity(&mut doc, 500.0, 3.20, 3.45);
    gravity(&mut doc, 700.0, 3.20, 3.205);
    pipe(&mut doc, "8", 600.0, 99.0);

    let mut report = reconcile(&doc, &Checkpoint::default(), &Default::default(), &HashSet::new());
    levels::mark(&mut report, &doc, &kinds, 1.0);
    let marked: BTreeSet<Uuid> = report.things.iter().filter(|t| t.findings.iter().any(|f| matches!(f, Finding::LevelsConflict { .. }))).map(|t| t.id).collect();
    assert_eq!(marked, BTreeSet::from([old_datum, under_pipe, inside_out, base_above_pipe, rising]), "{:#?}", report.things);
    assert_eq!(report.counts["levels_conflict"], 5);

    let brought = levels::brought_by(&doc, &kinds, 1.0, &HashSet::from([high_pipe]));
    assert_eq!(brought.iter().map(|m| m.thing).collect::<Vec<_>>(), [under_pipe], "a pipe placed later marks the manhole that was there already");
    let all = levels::brought_by(&doc, &kinds, 1.0, &HashSet::from([old_datum, sound, under_pipe, inside_out, base_above_pipe]));
    let says = levels::says(&all);
    assert!(says.starts_with("4 ") && ["49037", "23.891", "14.420", "12.790", "12.730"].iter().all(|w| says.replace(',', ".").contains(w)), "{says}");

    let marked: HashSet<Uuid> = marked.into_iter().collect();
    let looks = Looks::new(Region::International, 500.0, 1.0);
    let rows = quantity::rows(&views::things(&doc), &kinds, &["manhole".to_string()], &looks, &marked);
    let by_depth: Vec<(f64, bool)> = rows.iter().map(|r| (r.amount, r.unknown == ["depth"])).collect();
    assert_eq!(by_depth, [(1.0, false), (1.0, false), (4.0, true)], "{rows:#?}");
}

#[test]
fn an_outline_shared_by_several_objects_adds_its_area_once() {
    let square = |x: f64, y: f64, side: f64| vec![[x, y], [x + side, y], [x + side, y + side], [x, y + side]];
    let flat = square(0.0, 0.0, 10.0);
    let from_another_corner = [&flat[2..], &flat[..2]].concat();
    let the_other_way: Vec<[f64; 2]> = flat.iter().rev().copied().collect();
    let around = |hole: Vec<[f64; 2]>| vec![square(40.0, 0.0, 10.0), hole];
    let parcels = [vec![flat.clone()], vec![from_another_corner], vec![the_other_way], vec![square(20.0, 0.0, 5.0)], around(square(41.0, 1.0, 2.0)), around(square(46.0, 6.0, 2.0))];
    let mut doc = drawing();
    for (i, rings) in parcels.iter().enumerate() {
        put(&mut doc, &Geometry::Areas(vec![rings.clone()]), supplied("parcel@1", &format!("{i}"), &[]));
    }
    for (kind, surface) in [("footway@1", "asphalt"), ("footway@2", "concrete")] {
        let mut r = supplied(kind, surface, &[]);
        r.set("surface", Layer::Supplied, Value::Text(surface.into()));
        put(&mut doc, &Geometry::Areas(vec![vec![flat.clone()]]), r);
    }

    let listed = hoeveelheden::compute(&doc, 1.0, None);
    let of = |kind: &str| listed.rows.iter().find(|r| r.kind == kind).map(|r| (r.count, r.area));
    assert_eq!((of("parcel"), of("footway")), (Some((6, 317.0)), Some((2, 100.0))));
    let note = listed.notes().unwrap();
    assert_eq!(listed.on_another, 3);

    let looks = Looks::new(Region::International, 500.0, 1.0);
    let rows = quantity::rows(&views::things(&doc), &Kinds::shipped().unwrap(), &[], &looks, &HashSet::new());
    let mut amounts: Vec<(&str, quantity::Rule, f64)> = rows.iter().map(|r| (r.kind.as_str(), r.rule, r.amount)).collect();
    amounts.sort_by_key(|(kind, ..)| *kind);
    assert_eq!(amounts, [("footway@2", quantity::Rule::Area, 100.0), ("footway@2", quantity::Rule::Area, 100.0), ("parcel@1", quantity::Rule::Count, 6.0), ("parcel@1", quantity::Rule::Area, 317.0)]);
    let table = quantity::table(Uuid::nil(), &rows, &looks, [0.0, 0.0], &[]);
    let said: Vec<&str> = table.entities.iter().filter_map(|(_, e)| if let EntityType::Text(t) = e { Some(t.value.as_str()) } else { None }).collect();
    let footway = rows.iter().find(|r| r.kind == "footway@2").unwrap();
    assert_eq!(said.iter().filter(|s| **s == footway.amount_text(&looks)).count(), 3, "{said:?}");
    assert!(said.contains(&note.as_str()) && table.report["notes"] == note, "{said:?}");
}

#[test]
fn revisions_of_a_kind_share_a_total_unless_they_split_by_other_properties() {
    let mut doc = drawing();
    let mut line = |kind: &str, y: f64, length: f64, term: Option<(&str, &str)>| {
        let mut r = supplied(kind, kind, &[]);
        if let Some((property, value)) = term {
            r.set(property, Layer::Supplied, Value::Text(value.into()));
        }
        put(&mut doc, &Geometry::Lines(vec![vec![[0.0, y, 0.0], [length, y, 0.0]]]), r);
    };
    line("kerb@2", 0.0, 10.0, Some(("kerb_type", "raised")));
    line("kerb@1", 1.0, 20.0, Some(("kerb_type", "raised")));
    line("kerb@1", 2.0, 5.0, Some(("kerb_type", "lowered")));
    line("sewer_pipe@2", 3.0, 30.0, None);
    line("sewer_pipe@3", 4.0, 40.0, None);
    line("fence@1", 5.0, 50.0, None);

    let looks = Looks::new(Region::International, 500.0, 1.0);
    let rows = quantity::rows(&views::things(&doc), &Kinds::shipped().unwrap(), &[], &looks, &HashSet::new());
    let mut amounts: Vec<(&str, f64)> = rows.iter().map(|r| (r.kind.as_str(), r.amount)).collect();
    amounts.sort_by_key(|(kind, _)| *kind);
    assert_eq!(amounts, [("fence@1", 50.0), ("kerb@2", 30.0), ("kerb@2", 5.0), ("sewer_pipe@2", 30.0), ("sewer_pipe@3", 40.0)], "{rows:#?}");
}
