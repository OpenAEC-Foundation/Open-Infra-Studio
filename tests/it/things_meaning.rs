use std::collections::BTreeMap;
use std::path::PathBuf;

use serde_json::{json, Value as Json};

use open_infra::datum::Datum;
use open_infra::sources::form::Form;
use open_infra::sources::meaning::{self, Geometry, Outcome, Thing};
use open_infra::things::record::{Elevation, Reason, Value};
use open_infra::things::kinds::Kinds;

fn read(name: &str) -> String {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/data/forms").join(name);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

fn delivered(form_id: &str, kinds: &Kinds) -> Outcome {
    let form = Form::parse(&read(&format!("{form_id}.json")), kinds).unwrap();
    let features = serde_json::from_str::<Json>(&read(&format!("samples/{form_id}.json"))).unwrap()["features"].as_array().unwrap().clone();
    let layer = form.layers[0].name.clone();
    let outcome = meaning::objects(&form, &layer, kinds, &features).unwrap();
    assert!(outcome.refused.is_empty(), "{form_id}: {:?}", outcome.refused);
    let failures = meaning::check(&form, kinds, form.check.as_ref().unwrap(), &BTreeMap::from([(layer, outcome.clone())]));
    assert!(failures.is_empty(), "{form_id}: {failures:#?}");
    outcome
}

fn one<'a>(outcome: &'a Outcome, id: &str) -> &'a Thing {
    outcome.things.iter().find(|t| t.identifier.as_deref() == Some(id)).unwrap_or_else(|| panic!("{id} missing: {outcome:?}"))
}

fn metres(value: &Value) -> f64 {
    match value {
        Value::Number(value) => *value,
        other => panic!("expected a number, found {other:?}"),
    }
}

#[test]
fn step_one_sources_give_values_known_from_outside() {
    let kinds = Kinds::shipped().unwrap();

    let trees = delivered("lyon-trees", &kinds);
    let tree = one(&trees, "209181");
    assert_eq!(tree.kind, "tree@7");
    assert!((metres(&tree.properties["height"]) - 6.0).abs() < 1e-9);
    assert!((metres(&tree.properties["crown_diameter"]) - 3.0).abs() < 1e-9);
    assert!(matches!(tree.parts.as_slice(), [p] if matches!(p.geometry, Geometry::Point(_))));
    assert!((metres(&tree.properties["trunk_circumference"]) - 0.42).abs() < 1e-9);
    assert_eq!(one(&trees, "103091").properties["trunk_circumference"], Value::Unknown(Reason::OutOfRange), "no standing tree has a circumference of 0");
    let thin = one(&trees, "547546");
    assert!((metres(&thin.properties["height"]) - 15.0).abs() < 1e-9);
    assert_eq!(thin.properties["trunk_circumference"], Value::Unknown(Reason::Conflict), "a circumference of 2 cm cannot carry a tree of 15 m");
    assert!((metres(&one(&trees, "123279").properties["trunk_circumference"]) - 0.05).abs() < 1e-9, "a tapering stem of 5 cm can stand 8 m, so it is drawn as given");
    assert_eq!(one(&trees, "106128").properties["trunk_circumference"], Value::Unknown(Reason::OutOfRange), "a tree planted in 2023 and 3 m high has no girth of 250 cm");
    assert!((metres(&one(&trees, "69028").properties["trunk_circumference"]) - 1.84).abs() < 1e-9, "a plane of 18 m keeps its girth, though its planting date says 2025");
    assert!((metres(&one(&trees, "74943").properties["trunk_circumference"]) - 0.25).abs() < 1e-9, "a tree planted in 2023 with a girth of 25 cm keeps it");

    let buildings = delivered("invented-buildings", &kinds);
    let building = kinds.get("building").unwrap();
    let tall = one(&buildings, "900101");
    assert!((metres(&tall.properties["roof_height"]) - 125.60).abs() < 0.005, "412.06 ft is 125.60 m");
    assert_eq!(tall.properties["ground_level"], Value::Elevation(Elevation::new(53.0 * 0.3048, Some(Datum::known(5703)))));
    let Value::Elevation(roof) = tall.value(building, "roof_level") else { panic!("roof level") };
    assert!((roof.in_datum(Datum::known(5703)).unwrap() - (53.0 + 412.06) * 0.3048).abs() < 1e-9);
    assert_eq!(roof.without_reference(), None);
    let flat = one(&buildings, "900303");
    assert_eq!(flat.properties["roof_height"], Value::Unknown(Reason::Sentinel));
    assert!(matches!(flat.value(building, "roof_level"), Value::Unknown(_)), "a roof of 0 never gives a roof level");
    let rings: Vec<_> = one(&buildings, "900202").parts.iter().map(|p| match &p.geometry {
        Geometry::Ring(points) => (points.len(), p.hole_of),
        other => panic!("{other:?}"),
    }).collect();
    assert_eq!(rings, vec![(11, None), (6, Some(0))], "a building with a courtyard is one outer ring and one hole");

    let sewers = delivered("christchurch-wastewater-pipes", &kinds);
    let plastic = one(&sewers, "66030");
    assert!(matches!(plastic.properties["invert_start"], Value::Elevation(e) if (e.in_datum(Datum::known(7839)).unwrap() - 3.258).abs() < 0.0005));
    assert!((metres(&plastic.properties["diameter"]) - 0.150).abs() < 1e-9);
    assert!(plastic.properties.get("inside_diameter").is_none_or(|v| matches!(v, Value::Unknown(_))), "the bore of a relined pipe is not the old pipe's");
    assert_eq!(plastic.properties["flow"], Value::Text("gravity".into()));
    assert_eq!(one(&sewers, "73098").properties["flow"], Value::Text("pressure".into()), "a rising main is not drawn as a gravity sewer");
    assert_eq!(one(&sewers, "67098").properties["system"], Value::Unknown(Reason::Unmapped), "an overflow may not carry wastewater");
    let chambers = delivered("christchurch-wastewater-manholes", &kinds);
    assert!((metres(&one(&chambers, "13396").properties["depth"]) - 1.399).abs() < 0.0005);
    assert_eq!(one(&chambers, "42911").properties["outline"], Value::Text("rectangular".into()), "a rectangular chamber is not drawn round");

    let pipes = delivered("invented-sewer-pipes", &kinds);
    let both = one(&pipes, "P01036");
    assert_eq!(both.properties["invert_start"], Value::Unknown(Reason::Sentinel));
    assert_eq!(both.properties["invert_end"], Value::Unknown(Reason::Sentinel));
    let upstream = one(&pipes, "P01025");
    assert_eq!(upstream.properties["invert_start"], Value::Unknown(Reason::Sentinel), "-99.900000000000006 is the sentinel -99.9");
    assert_eq!(upstream.properties["invert_end"], Value::Unknown(Reason::Unproven), "the form names no evidence for the inverts' unit or datum");
}

#[test]
fn values_at_a_line_end_wait_for_the_form_to_prove_where_the_line_starts() {
    let kinds = Kinds::shipped().unwrap();
    let text = read("invented-sewer-pipes.json");
    let features = serde_json::from_str::<Json>(&read("samples/invented-sewer-pipes.json")).unwrap()["features"].as_array().unwrap().clone();
    let place = |form: &Form| meaning::objects(form, &form.layers[0].name, &kinds, &features).unwrap();
    let mut unsaid: Json = serde_json::from_str(&text).unwrap();
    unsaid["meaning"].as_object_mut().unwrap().remove("start");
    unsaid["meaning"]["evidence"].as_object_mut().unwrap().remove("start");
    let waiting = place(&Form::parse(&unsaid.to_string(), &kinds).unwrap());
    assert!(waiting.unproven.iter().any(|u| u == "start"), "{:?}", waiting.unproven);

    let drawn = place(&Form::parse(&text, &kinds).unwrap());
    let pipe = one(&drawn, "P01025");
    assert!(!drawn.unproven.iter().any(|u| u == "start"), "{:?}", drawn.unproven);

    let mut said: Json = serde_json::from_str(&text).unwrap();
    said["meaning"]["start"] = Json::from("last_vertex");
    said["meaning"]["evidence"]["start"] = json!({"says": "Sewer Gravity Pipe", "at": "layer"});
    let turned = place(&Form::parse(&said.to_string(), &kinds).unwrap());
    let reversed = one(&turned, "P01025");
    let ends = |t: &Thing| match t.parts.as_slice() {
        [p] => match &p.geometry {
            Geometry::Line(v) => (v[0], v[v.len() - 1]),
            other => panic!("{other:?}"),
        },
        other => panic!("{other:?}"),
    };
    assert_eq!(ends(reversed), (ends(pipe).1, ends(pipe).0), "last_vertex makes the drawn end the start");
    assert!(!turned.unproven.iter().any(|u| u == "start"), "{:?}", turned.unproven);
}

#[test]
fn a_standard_egg_shaped_sewer_has_the_area_of_the_design_tables() {
    let kinds = Kinds::shipped().unwrap();
    let kind = kinds.get("sewer_pipe@3").unwrap();
    let supplied = |name: &str| match name {
        "pipe_shape" => Value::Text("egg".into()),
        "width" => Value::Number(0.6),
        "height" => Value::Number(0.9),
        _ => Value::Unknown(Reason::Absent),
    };
    let outline = kind.bore(&supplied).unwrap().outline();
    let area: f64 = outline.iter().zip(outline.iter().cycle().skip(1)).map(|(p, q)| (p[0] * q[1] - q[0] * p[1]) / 2.0).sum();
    let in_the_tables = 4.594 * 0.3 * 0.3;
    assert!((area / in_the_tables - 1.0).abs() < 0.005, "{area} m2, {in_the_tables} m2 in the tables");
}

#[test]
fn objects_at_one_place_are_one_object_only_when_the_supplier_told_exactly_the_same() {
    let kinds = Kinds::shipped().unwrap();
    let form = Form::parse(&read("lyon-trees.json"), &kinds).unwrap();
    let samples: Json = serde_json::from_str(&read("samples/lyon-trees.json")).unwrap();
    let told = |column: &str, value: Json| {
        let mut row = samples["features"][0].clone();
        row["id"] = Json::Null;
        row["properties"]["identifiant"] = Json::Null;
        row["properties"][column] = value;
        row
    };
    let tree = told("gid", 1.into());
    let read = |rows: &[Json]| {
        let outcome = meaning::objects(&form, &form.layers[0].name, &kinds, rows).unwrap();
        (outcome.things.len(), outcome.copies, outcome.apart_by_number)
    };
    assert_eq!(read(&[tree.clone(), tree.clone()]), (1, 1, 0), "a row sent twice is one object");
    assert_eq!(read(&[tree.clone(), told("localisation", "Trottoir".into())]), (2, 0, 0), "a column that is not drawn tells two objects apart");
    assert_eq!(read(&[tree, told("gid", 2.into())]), (2, 0, 1), "two numbers are two objects, and the report tells it");
}

#[test]
fn a_building_keeps_its_surfaces_when_the_supplier_does_not_say_what_the_levels_are_relative_to() {
    let kinds = Kinds::shipped().unwrap();
    let surfaces = |highest: Option<&str>, lowest: Option<&str>| {
        let mut form: Json = serde_json::from_str(&read("invented-buildings.json")).unwrap();
        let level = |from: &str, datum: Option<&str>| match datum {
            Some(datum) => json!({"from": from, "unit": "ft", "datum": datum}),
            None => json!({"from": from, "unit": "ft"}),
        };
        form["meaning"]["properties"] = json!({"highest_level": level("body.highest", highest), "lowest_level": level("body.lowest", lowest)});
        form["meaning"]["evidence"] = json!({});
        form["personal"] = json!(true);
        form.as_object_mut().unwrap().remove("check");
        let form = Form::parse(&form.to_string(), &kinds).unwrap();
        let mut row = serde_json::from_str::<Json>(&read("samples/invented-buildings.json")).unwrap()["features"][0].clone();
        row["properties"]["body.highest"] = json!(20.0);
        row["properties"]["body.lowest"] = json!(10.0);
        row["body"] = json!({"roof": [[[[0.0, 0.0, 20.0], [1.0, 0.0, 20.0], [1.0, 1.0, 10.0]]]]});
        let outcome = meaning::objects(&form, "0", &kinds, &[row]).unwrap();
        outcome.things[0].body.as_ref().map(|body| body.datum)
    };
    let navd88 = Some(Datum::known(5703));
    assert_eq!(surfaces(None, None), Some(None), "the surfaces are drawn and no datum is made up");
    assert_eq!(surfaces(None, Some("EPSG:5703")), Some(navd88));
    assert_eq!(surfaces(Some("EPSG:5703"), None), Some(navd88));
}

#[test]
fn a_marker_for_not_measured_never_becomes_a_level_unless_the_person_said_it_was_measured() {
    let kinds = Kinds::shipped().unwrap();
    let levels = |measured: &[f64]| {
        let mut source = json!({"from": "BOB", "unit": "m", "datum": "EPSG:5709"});
        if !measured.is_empty() {
            source["measured"] = json!(measured);
        }
        let form = json!({
            "form": 1, "id": "own-manholes", "revision": 1, "personal": true, "own_file": true,
            "name": {"en": "Own manholes"}, "provider": "Own file", "subject": "utilities", "attribution": "",
            "technique": "file", "url": "own-manholes.csv", "layers": [{"name": "own-manholes"}],
            "request_crs": "EPSG:28992", "axis_order": "auto", "limits": {}, "delivery": "objects",
            "meaning": {
                "kind": "manhole", "identifier": ["Putnummer"], "identity": "unknown", "complete": "unknown",
                "status": {"all": "existing"}, "properties": {"invert_level": source}
            }
        });
        let form = Form::parse(&form.to_string(), &kinds).unwrap_or_else(|e| panic!("{e:?}"));
        let features: Vec<Json> = [("P1", "-0.75"), ("P2", "0"), ("P3", "-9999")].iter().enumerate().map(|(row, (id, level))| json!({
            "type": "Feature", "properties": {"Putnummer": id, "BOB": level},
            "geometry": {"type": "Point", "coordinates": [104800.0 + 4.0 * row as f64, 424800.0]}
        })).collect();
        let outcome = meaning::objects(&form, "own-manholes", &kinds, &features).unwrap();
        (outcome, form, features)
    };
    let level_of = |thing: &Thing| match &thing.properties["invert_level"] {
        Value::Elevation(level) => level.in_datum(Datum::known(5709)),
        _ => None,
    };
    let nap = |outcome: &Outcome, id: &str| level_of(one(outcome, id));

    let (unsaid, form, features) = levels(&[]);
    assert_eq!([nap(&unsaid, "P1"), nap(&unsaid, "P2"), nap(&unsaid, "P3")], [Some(-0.75), Some(0.0), None]);
    let said = unsaid.left_unknown(&kinds).join(" ");
    assert!(said.contains("BOB") && said.contains("-9999"), "{said}");

    let drawn_again = |left_out: &[String]| level_of(&meaning::one_as_it_was_delivered(&form, "own-manholes", &kinds, &features[2], left_out).unwrap().unwrap());
    assert_eq!(drawn_again(&unsaid.left_out_in_full(&kinds)), None);
    assert_eq!(drawn_again(&[]), Some(-9999.0), "a level that was drawn is lost when the object is drawn again");

    let (confirmed, ..) = levels(&[-9999.0]);
    assert_eq!(nap(&confirmed, "P3"), Some(-9999.0));
    assert!(confirmed.left_unknown(&kinds).is_empty());
}
